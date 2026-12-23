//! 마이크 → 음성 감지 → 키 입력을 잇는 실시간 처리부.
//!
//! 스레드 세 개로 나뉘며, 화면이 멈추거나 최소화돼도 영향을 받지 않는다.
//! - 오디오 콜백: 소리가 도착할 때마다 게이트를 돌리고 결과만 넘긴다.
//! - 키 스레드: 키를 누르고 뗀다. 소리가 끊기면 스스로 키를 떼서 눌린 채로 남지 않게 한다.
//! - 장치 스레드: 마이크를 열고, 연결이 끊기면 다시 연결한다.

use crate::config::Config;
use crate::gate::{Gate, GateParams, FLOOR_DB};
use crate::keys::{self, Key};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// 키를 누르고 있는데 이 시간 동안 소리가 들어오지 않으면 키를 뗀다.
const STALL_LIMIT: Duration = Duration::from_millis(500);
const RECONNECT_INTERVAL: Duration = Duration::from_secs(1);
const TEST_PRESS_DURATION: Duration = Duration::from_millis(200);

#[derive(Clone, Debug, PartialEq)]
pub enum MicStatus {
    Connecting,
    Listening(String),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mic {
    pub id: String,
    pub name: String,
}

struct Shared {
    enabled: AtomicBool,
    threshold_centi_db: AtomicI32,
    attack_ms: AtomicU32,
    hold_ms: AtomicU32,
    voice_only: AtomicBool,

    /// 키 지정이나 켜짐 상태와 상관없이, 말소리가 들린다고 판단했는지.
    gate_open: AtomicBool,
    peak_centi_db: AtomicI32,
    key_down: AtomicBool,
    /// 0이면 아직 잰 적이 없다는 뜻.
    latency_us: AtomicU32,
    started: Instant,
    last_audio_ms: AtomicU64,

    mic_status: Mutex<MicStatus>,
    mics: Mutex<Vec<Mic>>,
    key_error: Mutex<Option<String>>,
}

impl Shared {
    fn apply(&self, config: &Config) {
        self.enabled.store(config.enabled, Relaxed);
        self.threshold_centi_db
            .store(to_centi(config.threshold_db), Relaxed);
        self.attack_ms.store(config.attack_ms, Relaxed);
        self.hold_ms.store(config.hold_ms, Relaxed);
        self.voice_only.store(config.voice_only, Relaxed);
    }

    fn gate_params(&self) -> GateParams {
        GateParams {
            threshold_db: self.threshold_centi_db.load(Relaxed) as f32 / 100.0,
            attack_ms: self.attack_ms.load(Relaxed),
            hold_ms: self.hold_ms.load(Relaxed),
            voice_only: self.voice_only.load(Relaxed),
        }
    }

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn audio_stalled(&self) -> bool {
        let silence = self
            .now_ms()
            .saturating_sub(self.last_audio_ms.load(Relaxed));
        silence > STALL_LIMIT.as_millis() as u64
    }
}

fn to_centi(db: f32) -> i32 {
    (db * 100.0).round() as i32
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

enum KeyMsg {
    /// 소리가 기준을 넘은 시각을 함께 보내 반응 시간을 잰다.
    Down {
        heard_at: Instant,
    },
    Up,
    Assign(Option<Key>),
    TestPress,
    Quit,
}

enum MicMsg {
    Open(Option<String>),
    /// 이미 닫은 스트림이 늦게 보낸 오류를 걸러내려고 세대 번호를 붙인다.
    Lost {
        generation: u64,
        reason: String,
    },
    RefreshList,
    Quit,
}

pub struct Engine {
    shared: Arc<Shared>,
    key_tx: Sender<KeyMsg>,
    mic_tx: Sender<MicMsg>,
    key_thread: Option<JoinHandle<()>>,
    mic_thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(config: &Config) -> Self {
        let shared = Arc::new(Shared {
            enabled: AtomicBool::new(false),
            threshold_centi_db: AtomicI32::new(0),
            attack_ms: AtomicU32::new(0),
            hold_ms: AtomicU32::new(0),
            voice_only: AtomicBool::new(false),
            gate_open: AtomicBool::new(false),
            peak_centi_db: AtomicI32::new(to_centi(FLOOR_DB)),
            key_down: AtomicBool::new(false),
            latency_us: AtomicU32::new(0),
            started: Instant::now(),
            last_audio_ms: AtomicU64::new(0),
            mic_status: Mutex::new(MicStatus::Connecting),
            mics: Mutex::new(Vec::new()),
            key_error: Mutex::new(None),
        });
        shared.apply(config);

        let (key_tx, key_rx) = mpsc::channel();
        let (mic_tx, mic_rx) = mpsc::channel();
        let key_thread = thread::spawn({
            let (shared, key) = (shared.clone(), config.key);
            move || run_keys(&key_rx, &shared, key)
        });
        let mic_thread = thread::spawn({
            let (shared, key_tx, mic_tx) = (shared.clone(), key_tx.clone(), mic_tx.clone());
            move || run_mic(&mic_rx, &shared, &key_tx, &mic_tx)
        });
        let engine = Self {
            shared,
            key_tx,
            mic_tx,
            key_thread: Some(key_thread),
            mic_thread: Some(mic_thread),
        };
        engine.refresh_mics();
        engine.open_mic(config.device.clone());
        engine
    }

    /// 감도, 유지 시간, 켜짐 상태를 반영한다. 다음 소리 묶음부터 적용된다.
    pub fn apply(&self, config: &Config) {
        self.shared.apply(config);
    }

    pub fn open_mic(&self, id: Option<String>) {
        let _ = self.mic_tx.send(MicMsg::Open(id));
    }

    pub fn refresh_mics(&self) {
        let _ = self.mic_tx.send(MicMsg::RefreshList);
    }

    pub fn assign_key(&self, key: Option<Key>) {
        let _ = self.key_tx.send(KeyMsg::Assign(key));
    }

    /// `delay` 뒤에 지정한 키를 한 번 눌렀다 뗀다. 그사이 게임 창으로 옮겨 갈 수 있다.
    pub fn test_press_after(&self, delay: Duration) {
        let key_tx = self.key_tx.clone();
        thread::spawn(move || {
            thread::sleep(delay);
            let _ = key_tx.send(KeyMsg::TestPress);
        });
    }

    /// 지난번에 읽은 뒤로 가장 컸던 음량. 새로 들어온 소리가 없으면 `None`.
    pub fn take_peak_db(&self) -> Option<f32> {
        let peak = self.shared.peak_centi_db.swap(i32::MIN, Relaxed);
        (peak != i32::MIN).then_some(peak as f32 / 100.0)
    }

    pub fn hears_speech(&self) -> bool {
        self.shared.gate_open.load(Relaxed)
    }

    pub fn is_key_down(&self) -> bool {
        self.shared.key_down.load(Relaxed)
    }

    /// 가장 최근에 소리가 기준을 넘은 순간부터 키 입력까지 걸린 시간.
    pub fn last_latency(&self) -> Option<Duration> {
        match self.shared.latency_us.load(Relaxed) {
            0 => None,
            us => Some(Duration::from_micros(us.into())),
        }
    }

    pub fn mic_status(&self) -> MicStatus {
        lock(&self.shared.mic_status).clone()
    }

    pub fn mics(&self) -> Vec<Mic> {
        lock(&self.shared.mics).clone()
    }

    pub fn key_error(&self) -> Option<String> {
        lock(&self.shared.key_error).clone()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // 마이크를 먼저 닫아야 종료 도중에 키가 다시 눌리지 않는다.
        let _ = self.mic_tx.send(MicMsg::Quit);
        if let Some(thread) = self.mic_thread.take() {
            let _ = thread.join();
        }
        let _ = self.key_tx.send(KeyMsg::Quit);
        if let Some(thread) = self.key_thread.take() {
            let _ = thread.join();
        }
    }
}

fn run_keys(rx: &Receiver<KeyMsg>, shared: &Shared, mut key: Option<Key>) {
    keys::boost_current_thread();
    let mut held = HeldKey { key: None, shared };
    loop {
        let msg = if held.key.is_some() {
            match rx.recv_timeout(STALL_LIMIT / 5) {
                Ok(msg) => msg,
                Err(RecvTimeoutError::Timeout) => {
                    if shared.audio_stalled() {
                        held.release();
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(msg) => msg,
                Err(_) => break,
            }
        };
        match msg {
            KeyMsg::Down { heard_at } => {
                if let Some(key) = key {
                    if held.press(key) {
                        let us = heard_at.elapsed().as_micros().clamp(1, u32::MAX.into());
                        shared.latency_us.store(us as u32, Relaxed);
                    }
                }
            }
            KeyMsg::Up => held.release(),
            KeyMsg::Assign(new_key) => {
                held.release();
                key = new_key;
            }
            KeyMsg::TestPress => {
                if let (None, Some(key)) = (held.key, key) {
                    held.press(key);
                    thread::sleep(TEST_PRESS_DURATION);
                    held.release();
                }
            }
            KeyMsg::Quit => break,
        }
    }
}

/// 눌러 둔 키. 스레드가 어떤 이유로 끝나든 `Drop`에서 반드시 뗀다.
struct HeldKey<'a> {
    key: Option<Key>,
    shared: &'a Shared,
}

impl HeldKey<'_> {
    /// 새로 눌렀으면 `true`.
    fn press(&mut self, key: Key) -> bool {
        if self.key.is_some() {
            return false;
        }
        let result = keys::press(key);
        let pressed = result.is_ok();
        if pressed {
            self.key = Some(key);
            self.shared.key_down.store(true, Relaxed);
        }
        *lock(&self.shared.key_error) = result.err();
        pressed
    }

    fn release(&mut self) {
        if let Some(key) = self.key.take() {
            if let Err(error) = keys::release(key) {
                *lock(&self.shared.key_error) = Some(error);
            }
            self.shared.key_down.store(false, Relaxed);
        }
    }
}

impl Drop for HeldKey<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

fn run_mic(
    rx: &Receiver<MicMsg>,
    shared: &Arc<Shared>,
    key_tx: &Sender<KeyMsg>,
    mic_tx: &Sender<MicMsg>,
) {
    let mut wanted: Option<Option<String>> = None;
    let mut stream: Option<cpal::Stream> = None;
    let mut generation = 0;
    loop {
        let msg = if stream.is_none() && wanted.is_some() {
            match rx.recv_timeout(RECONNECT_INTERVAL) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match rx.recv() {
                Ok(msg) => Some(msg),
                Err(_) => return,
            }
        };
        match msg {
            Some(MicMsg::Quit) => return,
            Some(MicMsg::RefreshList) => {
                *lock(&shared.mics) = list_mics();
                continue;
            }
            Some(MicMsg::Lost {
                generation: lost, ..
            }) if lost != generation => continue,
            Some(MicMsg::Lost { reason, .. }) => {
                *lock(&shared.mic_status) = MicStatus::Failed(reason);
            }
            Some(MicMsg::Open(id)) => {
                *lock(&shared.mic_status) = MicStatus::Connecting;
                wanted = Some(id);
            }
            None => {}
        }

        // 새로 열기 전에 이전 스트림을 닫는다. 그 스트림이 눌러 둔 키도 뗀다.
        stream = None;
        let _ = key_tx.send(KeyMsg::Up);
        generation += 1;
        let Some(id) = &wanted else { continue };
        let status = match open_mic(id.as_deref(), generation, shared, key_tx, mic_tx) {
            Ok((opened, name)) => {
                stream = Some(opened);
                MicStatus::Listening(name)
            }
            Err(reason) => MicStatus::Failed(reason),
        };
        *lock(&shared.mic_status) = status;
    }
}

fn list_mics() -> Vec<Mic> {
    let Ok(devices) = cpal::default_host().input_devices() else {
        return Vec::new();
    };
    devices
        .filter_map(|device| {
            Some(Mic {
                id: device.id().ok()?.to_string(),
                name: device.description().ok()?.name().to_owned(),
            })
        })
        .collect()
}

fn open_mic(
    id: Option<&str>,
    generation: u64,
    shared: &Arc<Shared>,
    key_tx: &Sender<KeyMsg>,
    mic_tx: &Sender<MicMsg>,
) -> Result<(cpal::Stream, String), String> {
    let host = cpal::default_host();
    let device = match id {
        None => host
            .default_input_device()
            .ok_or("연결된 마이크가 없습니다.")?,
        Some(id) => id
            .parse()
            .ok()
            .and_then(|id| host.device_by_id(&id))
            .ok_or("선택한 마이크를 찾을 수 없습니다. 다시 연결되면 자동으로 이어집니다.")?,
    };
    let name = device
        .description()
        .map_or_else(|_| "마이크".to_owned(), |d| d.name().to_owned());
    // 게임도 같은 마이크를 써야 하므로 공유 모드로만 연다. cpal은 항상 공유 모드를 쓴다.
    // 출력 장치를 넘기면 그 장치가 재생하는 소리를 듣는다. 지연 측정 테스트에서 쓴다.
    let config = device
        .default_input_config()
        .or_else(|_| device.default_output_config())
        .map_err(describe)?;
    let on_error = {
        let mic_tx = mic_tx.clone();
        move |error: cpal::Error| {
            let harmless = matches!(
                error.kind(),
                ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged
            );
            if !harmless {
                let reason = describe(error);
                let _ = mic_tx.send(MicMsg::Lost { generation, reason });
            }
        }
    };
    let listener = Listener {
        gate: Gate::new(config.sample_rate()),
        sample_rate: config.sample_rate(),
        channels: config.channels().into(),
        mono: Vec::with_capacity(config.sample_rate() as usize / 10),
        pressed: false,
        shared: shared.clone(),
        key_tx: key_tx.clone(),
    };
    let format = config.sample_format();
    let config = config.config();
    let stream = match format {
        SampleFormat::F32 => build::<f32>(&device, config, listener, on_error),
        SampleFormat::I16 => build::<i16>(&device, config, listener, on_error),
        SampleFormat::I24 => build::<cpal::I24>(&device, config, listener, on_error),
        SampleFormat::I32 => build::<i32>(&device, config, listener, on_error),
        other => return Err(format!("지원하지 않는 마이크 형식입니다: {other}")),
    }
    .map_err(describe)?;
    stream.play().map_err(describe)?;
    Ok((stream, name))
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut listener: Listener,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device.build_input_stream(
        config,
        move |data: &[T], info: &cpal::InputCallbackInfo| listener.hear(data, info),
        on_error,
        None,
    )
}

fn describe(error: cpal::Error) -> String {
    match error.kind() {
        ErrorKind::PermissionDenied => {
            "마이크 권한이 없습니다. 시스템 설정의 개인정보 → 마이크에서 허용해 주세요.".to_owned()
        }
        ErrorKind::DeviceNotAvailable => "마이크 연결이 끊겼습니다.".to_owned(),
        ErrorKind::DeviceBusy => "다른 프로그램이 마이크를 독점하고 있습니다.".to_owned(),
        _ => format!("마이크를 열 수 없습니다: {error}"),
    }
}

/// 오디오 콜백의 상태. `hear`는 실시간 스레드에서 돌기 때문에 기다리는 일을 하면 안 된다.
struct Listener {
    gate: Gate,
    sample_rate: u32,
    channels: usize,
    mono: Vec<f32>,
    pressed: bool,
    shared: Arc<Shared>,
    key_tx: Sender<KeyMsg>,
}

impl Listener {
    fn hear<T: SizedSample>(&mut self, data: &[T], info: &cpal::InputCallbackInfo)
    where
        f32: FromSample<T>,
    {
        let called_at = Instant::now();
        self.mono.clear();
        self.mono
            .extend(data.chunks_exact(self.channels).map(|frame| {
                frame.iter().map(|&s| f32::from_sample_(s)).sum::<f32>() / self.channels as f32
            }));

        let result = self.gate.process(&self.mono, &self.shared.gate_params());
        self.shared
            .peak_centi_db
            .fetch_max(to_centi(result.peak_db), Relaxed);
        self.shared
            .last_audio_ms
            .store(self.shared.now_ms(), Relaxed);

        self.shared.gate_open.store(self.gate.is_open(), Relaxed);

        let should_press = self.gate.is_open() && self.shared.enabled.load(Relaxed);
        if should_press == self.pressed {
            return;
        }
        self.pressed = should_press;
        let msg = if should_press {
            let timestamp = info.timestamp();
            let since_first_sample = timestamp
                .callback
                .saturating_duration_since(timestamp.capture);
            let since_last_sample =
                since_first_sample.saturating_sub(self.duration_of(self.mono.len()));
            let ago = since_last_sample + self.duration_of(result.opened_ago.unwrap_or(0));
            KeyMsg::Down {
                heard_at: called_at.checked_sub(ago).unwrap_or(called_at),
            }
        } else {
            KeyMsg::Up
        };
        let _ = self.key_tx.send(msg);
    }

    fn duration_of(&self, samples: usize) -> Duration {
        Duration::from_secs_f64(samples as f64 / f64::from(self.sample_rate))
    }
}

/// 실제 장치를 쓰는 테스트라서 평소에는 건너뛴다. 실행 방법은 README에 있다.
#[cfg(all(test, windows))]
mod hardware_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    const F24: Key = Key::Keyboard(0x76);
    const ALWAYS_OPEN_DB: f32 = -200.0;
    const NEVER_OPEN_DB: f32 = 20.0;

    fn config(threshold_db: f32) -> Config {
        Config {
            key: Some(F24),
            hold_ms: 50,
            threshold_db,
            // 음량 기준만으로 키를 누르고 떼는 테스트다.
            voice_only: false,
            ..Config::default()
        }
    }

    fn is_f24_down() -> bool {
        keys::pressed_keys().contains(&F24)
    }

    fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
        let started = Instant::now();
        while !condition() {
            assert!(
                started.elapsed() < Duration::from_secs(3),
                "시간 초과: {what}"
            );
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn report(name: &str, mut ms: Vec<f64>) {
        ms.sort_by(f64::total_cmp);
        let at = |p: f64| ms[((ms.len() - 1) as f64 * p).round() as usize];
        println!(
            "{name}: {}회, 최소 {:.1} / 중앙값 {:.1} / 95% {:.1} / 최대 {:.1} ms",
            ms.len(),
            at(0.0),
            at(0.5),
            at(0.95),
            at(1.0)
        );
    }

    /// 소리 묶음의 첫 샘플에서 기준을 넘는 최악의 경우를 실제 마이크로 잰다.
    #[test]
    #[ignore = "마이크가 필요함"]
    fn worst_case_latency_with_real_mic() {
        let _guard = crate::F24_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let engine = Engine::start(&config(NEVER_OPEN_DB));
        wait_until("마이크 연결", || {
            matches!(engine.mic_status(), MicStatus::Listening(_))
        });
        println!("{:?}", engine.mic_status());
        let mut ms = Vec::new();
        for _ in 0..50 {
            engine.apply(&config(ALWAYS_OPEN_DB));
            wait_until("키 누름", is_f24_down);
            thread::sleep(Duration::from_millis(5));
            ms.push(engine.last_latency().unwrap().as_secs_f64() * 1000.0);
            engine.apply(&config(NEVER_OPEN_DB));
            wait_until("키 뗌", || !is_f24_down());
        }
        report("최악 지연(실제 마이크)", ms);
    }

    #[test]
    #[ignore = "마이크가 필요함"]
    fn never_leaves_the_key_stuck() {
        let _guard = crate::F24_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let start = || {
            let engine = Engine::start(&config(ALWAYS_OPEN_DB));
            wait_until("키 누름", is_f24_down);
            engine
        };

        drop(start());
        assert!(!is_f24_down(), "종료");

        let engine = start();
        engine.apply(&Config {
            enabled: false,
            ..config(ALWAYS_OPEN_DB)
        });
        wait_until("끄면 뗌", || !is_f24_down());

        let engine = start();
        engine.assign_key(None);
        wait_until("키를 바꾸면 뗌", || !is_f24_down());

        let engine = start();
        engine.open_mic(Some("wasapi:없는 장치".into()));
        wait_until("마이크가 사라지면 뗌", || !is_f24_down());
        assert!(matches!(engine.mic_status(), MicStatus::Failed(_)));
        engine.open_mic(None);
        wait_until("다시 연결되면 누름", is_f24_down);
        drop(engine);
        assert!(!is_f24_down());
    }

    /// 소리가 멈췄는데 아무 알림도 오지 않는 경우. 마이크 없이 키 스레드만 돌린다.
    #[test]
    fn releases_when_audio_stalls() {
        let _guard = crate::F24_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let engine = Engine::start(&Config {
            device: Some("wasapi:없는 장치".into()),
            ..config(0.0)
        });
        wait_until("연결 실패", || {
            matches!(engine.mic_status(), MicStatus::Failed(_))
        });
        engine
            .shared
            .last_audio_ms
            .store(engine.shared.now_ms(), Relaxed);
        engine
            .key_tx
            .send(KeyMsg::Down {
                heard_at: Instant::now(),
            })
            .unwrap();
        wait_until("키 누름", is_f24_down);
        wait_until("소리가 끊기면 뗌", || !is_f24_down());
    }

    /// 출력 장치에 소리를 재생하고 그 소리를 되받아 키가 눌릴 때까지를 잰다.
    /// DPTT_LOOPBACK에 이름 일부를 넣으면 그 출력 장치를 쓴다.
    #[test]
    #[ignore = "출력 장치가 필요하고 소리가 날 수 있음"]
    fn loopback_latency() {
        let _guard = crate::F24_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let host = cpal::default_host();
        let output = match std::env::var("DPTT_LOOPBACK") {
            Ok(wanted) => host
                .output_devices()
                .unwrap()
                .find(|d| d.description().unwrap().name().contains(&wanted))
                .expect("DPTT_LOOPBACK 장치를 찾을 수 없음"),
            Err(_) => host.default_output_device().unwrap(),
        };
        println!("{}", output.description().unwrap().name());
        let format = output.default_output_config().unwrap();
        let (rate, channels) = (format.sample_rate() as usize, format.channels() as usize);

        let remaining = Arc::new(AtomicUsize::new(0));
        let written_at = Arc::new(Mutex::new(Instant::now()));
        let stream = output
            .build_output_stream(
                format.config(),
                {
                    let (remaining, written_at) = (remaining.clone(), written_at.clone());
                    move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                        let left = remaining.load(Relaxed);
                        if left == rate / 10 {
                            *lock(&written_at) = Instant::now();
                        }
                        let frames = data.len() / channels;
                        for (i, frame) in data.chunks_mut(channels).enumerate() {
                            let t = i as f32 * 1000.0 / rate as f32;
                            frame.fill(if i < left {
                                0.1 * (std::f32::consts::TAU * t).sin()
                            } else {
                                0.0
                            });
                        }
                        remaining.store(left.saturating_sub(frames), Relaxed);
                    }
                },
                |e| panic!("{e}"),
                None,
            )
            .unwrap();
        stream.play().unwrap();

        let id = output.id().unwrap().to_string();
        let engine = Engine::start(&Config {
            device: Some(id),
            ..config(-40.0)
        });
        wait_until("루프백 연결", || {
            matches!(engine.mic_status(), MicStatus::Listening(_))
        });
        thread::sleep(Duration::from_millis(300));

        let (mut detect, mut total) = (Vec::new(), Vec::new());
        for i in 0..40 {
            remaining.store(rate / 10, Relaxed);
            let started = Instant::now();
            while !is_f24_down() {
                assert!(
                    started.elapsed() < Duration::from_secs(2),
                    "소리를 감지하지 못함"
                );
                std::hint::spin_loop();
            }
            total.push(lock(&written_at).elapsed().as_secs_f64() * 1000.0);
            thread::sleep(Duration::from_millis(5));
            detect.push(engine.last_latency().unwrap().as_secs_f64() * 1000.0);
            wait_until("키 뗌", || !is_f24_down());
            thread::sleep(Duration::from_millis(100 + i * 7 % 20));
        }
        report("기준 초과 → 키 입력", detect);
        report("재생 버퍼에 쓰기 → 키 입력 확인", total);
    }
}
