//! 음성 감지 게이트. 샘플 단위로 음량을 추적해 "말하는 중"인지 판단한다.

use crate::voice::VoiceDetector;

/// 화면과 설정에서 쓰는 최저 음량. 완전한 무음은 -∞ dB라서 바닥값이 필요하다.
pub const FLOOR_DB: f32 = -100.0;

/// 열린 뒤에는 기준보다 이만큼 더 작아져야 "조용하다"고 본다.
/// 기준 근처에서 키가 떨리듯 반복 입력되는 것을 막는다.
const HYSTERESIS_DB: f32 = 6.0;

/// 음량을 평균 내는 구간. 짧을수록 빨리 반응하지만 음량이 심하게 출렁인다.
const WINDOW_SEC: f32 = 0.005;

/// 이 아래는 책상 울림이나 전원 험이라서 음량 계산에서 뺀다.
const HIGH_PASS_HZ: f32 = 100.0;

/// 목소리일 확률이 이만큼 높아야 연다. 실제 키보드·마우스 녹음 80개 중 77개를 완전히 걸러낸 값이다.
const VOICE_OPEN: f32 = 0.9;

/// 열린 뒤에는 확률이 이보다 낮을 때만 말이 멈췄다고 본다.
const VOICE_KEEP: f32 = 0.5;

#[derive(Clone, Copy, Debug)]
pub struct GateParams {
    pub threshold_db: f32,
    /// 이 시간 이상 이어진 소리만 말소리로 본다. 0이면 즉시 반응한다.
    pub attack_ms: u32,
    /// 조용해진 뒤에도 키를 누르고 있을 시간.
    pub hold_ms: u32,
    /// 소리가 커도 사람 목소리가 아니면 무시한다.
    pub voice_only: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChunkResult {
    pub peak_db: f32,
    /// 이번 묶음에서 게이트가 열렸다면, 소리가 처음 기준을 넘은 지점이
    /// 묶음 끝에서 몇 샘플 전인지.
    pub opened_ago: Option<usize>,
}

pub struct Gate {
    sample_rate: f32,
    high_pass: HighPass,
    power: MovingAverage,
    voice: VoiceDetector,
    open: bool,
    loud_samples: usize,
    quiet_samples: usize,
}

impl Gate {
    pub fn new(sample_rate: u32) -> Self {
        let sample_rate = sample_rate as f32;
        Self {
            sample_rate,
            high_pass: HighPass::new(sample_rate),
            power: MovingAverage::new((WINDOW_SEC * sample_rate) as usize),
            voice: VoiceDetector::new(sample_rate),
            open: false,
            loud_samples: 0,
            quiet_samples: 0,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn process(&mut self, samples: &[f32], params: &GateParams) -> ChunkResult {
        let open_at = db_to_power(params.threshold_db);
        let close_at = db_to_power(params.threshold_db - HYSTERESIS_DB);
        let attack = self.ms_to_samples(params.attack_ms);
        let hold = self.ms_to_samples(params.hold_ms);

        if !params.voice_only {
            self.voice.forget();
        }

        let mut peak = 0.0f32;
        let mut opened_ago = None;
        for (i, &sample) in samples.iter().enumerate() {
            let x = self.high_pass.next(sample);
            let power = self.power.next(x * x);
            peak = peak.max(power);
            if params.voice_only {
                self.voice.push(sample);
            }
            let voice_at_least =
                |level: f32| !params.voice_only || self.voice.probability() >= level;

            if self.open {
                if power < close_at || !voice_at_least(VOICE_KEEP) {
                    self.quiet_samples += 1;
                    if self.quiet_samples > hold {
                        self.open = false;
                        self.loud_samples = 0;
                    }
                } else {
                    self.quiet_samples = 0;
                }
            } else {
                if self.loud_samples > 0 && power < close_at {
                    self.loud_samples = 0;
                } else if self.loud_samples > 0 || power >= open_at {
                    self.loud_samples += 1;
                }
                if self.loud_samples > attack && voice_at_least(VOICE_OPEN) {
                    self.open = true;
                    self.quiet_samples = 0;
                    opened_ago = Some(samples.len() - i - 1 + self.loud_samples - 1);
                }
            }
        }
        // 장치가 NaN/무한대를 한 번이라도 보내면 필터가 영영 오염되므로 초기화한다.
        if !self.high_pass.s1.is_finite() || !self.high_pass.s2.is_finite() {
            self.high_pass = HighPass::new(self.sample_rate);
            self.power = MovingAverage::new(self.power.window.len());
        }
        ChunkResult {
            peak_db: power_to_db(peak),
            opened_ago,
        }
    }

    fn ms_to_samples(&self, ms: u32) -> usize {
        (ms as f32 * self.sample_rate / 1000.0) as usize
    }
}

fn db_to_power(db: f32) -> f32 {
    10f32.powf(db / 10.0)
}

fn power_to_db(power: f32) -> f32 {
    (10.0 * power.log10()).clamp(FLOOR_DB, 0.0)
}

/// 최근 구간의 평균.
struct MovingAverage {
    window: Vec<f32>,
    next: usize,
    sum: f32,
}

impl MovingAverage {
    fn new(len: usize) -> Self {
        Self {
            window: vec![0.0; len.max(1)],
            next: 0,
            sum: 0.0,
        }
    }

    fn next(&mut self, value: f32) -> f32 {
        self.sum += value - self.window[self.next];
        self.window[self.next] = value;
        self.next += 1;
        if self.next == self.window.len() {
            self.next = 0;
            // 더하고 빼면서 쌓인 반올림 오차를 한 바퀴마다 없앤다.
            self.sum = self.window.iter().sum();
        }
        self.sum.max(0.0) / self.window.len() as f32
    }
}

/// 2차 버터워스 고역 통과 필터.
struct HighPass {
    b0: f32,
    b1: f32,
    a1: f32,
    a2: f32,
    s1: f32,
    s2: f32,
}

impl HighPass {
    fn new(sample_rate: f32) -> Self {
        let w = std::f32::consts::TAU * HIGH_PASS_HZ / sample_rate;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / std::f32::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        Self {
            b0: (1.0 + cos) / 2.0 / a0,
            b1: -(1.0 + cos) / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
            s1: 0.0,
            s2: 0.0,
        }
    }

    fn next(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.s1;
        self.s1 = self.b1 * x - self.a1 * y + self.s2;
        self.s2 = self.b0 * x - self.a2 * y;
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;
    const PARAMS: GateParams = GateParams {
        threshold_db: -40.0,
        attack_ms: 0,
        hold_ms: 300,
        voice_only: false,
    };
    const VOICE_ONLY: GateParams = GateParams {
        voice_only: true,
        ..PARAMS
    };

    /// 성대 울림에 "아" 모음의 울림을 입힌 소리. 실제 말처럼 높낮이가 조금씩 변한다.
    fn vowel(rate: u32, ms: usize) -> Vec<f32> {
        let mut phase = 0.0f32;
        (0..rate as usize * ms / 1000)
            .map(|i| {
                let t = i as f32 / rate as f32;
                let pitch = 130.0 + 15.0 * (std::f32::consts::TAU * 3.0 * t).sin();
                phase = (phase + pitch / rate as f32).fract();
                (1..25)
                    .map(|n| {
                        let hz = n as f32 * pitch;
                        let formant =
                            |center: f32, width: f32| 1.0 / (1.0 + ((hz - center) / width).powi(2));
                        let amp = formant(750.0, 100.0)
                            + 0.6 * formant(1200.0, 120.0)
                            + 0.2 * formant(2600.0, 200.0)
                            + 0.1 / n as f32;
                        0.1 * amp * (std::f32::consts::TAU * n as f32 * phase).sin()
                    })
                    .sum()
            })
            .collect()
    }

    /// 120ms마다 한 번씩 나는, 빠르게 사그라드는 타건음.
    fn typing(rate: u32, ms: usize) -> Vec<f32> {
        let mut seed = 1u32;
        (0..rate as usize * ms / 1000)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 16) as f32 / 32_768.0 - 1.0;
                let since_hit = (i % (rate as usize * 120 / 1000)) as f32 / rate as f32;
                0.5 * noise * (-since_hit / 0.012).exp()
            })
            .collect()
    }

    #[test]
    fn voice_only_ignores_typing() {
        for rate in [16_000, 44_100, 48_000, 96_000] {
            let audio = typing(rate, 3000);
            assert!(!run(&mut Gate::new(rate), &audio, &PARAMS).is_empty());
            assert!(
                run(&mut Gate::new(rate), &audio, &VOICE_ONLY).is_empty(),
                "{rate}Hz"
            );
        }
    }

    #[test]
    fn voice_only_opens_for_voice_at_any_sample_rate() {
        for rate in [16_000, 44_100, 48_000, 96_000] {
            let mut gate = Gate::new(rate);
            gate.process(&vec![0.0; rate as usize / 2], &VOICE_ONLY);
            gate.process(&vowel(rate, 300), &VOICE_ONLY);
            assert!(gate.is_open(), "{rate}Hz");
        }
    }

    #[test]
    fn voice_only_closes_even_if_typing_continues() {
        let mut gate = Gate::new(SR);
        gate.process(&vowel(SR, 500), &VOICE_ONLY);
        assert!(gate.is_open());
        gate.process(&typing(SR, 1000), &VOICE_ONLY);
        assert!(!gate.is_open());
    }

    #[test]
    fn voice_only_recovers_from_invalid_samples() {
        let mut gate = Gate::new(SR);
        gate.process(&[f32::NAN, f32::INFINITY], &VOICE_ONLY);
        gate.process(&vowel(SR, 500), &VOICE_ONLY);
        assert!(gate.is_open());
    }

    fn tone(hz: f32, db: f32, ms: usize) -> Vec<f32> {
        let amp = 10f32.powf(db / 20.0) * std::f32::consts::SQRT_2;
        (0..SR as usize * ms / 1000)
            .map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / SR as f32).sin())
            .collect()
    }

    /// 실제 장치처럼 10ms씩 넣고, 게이트 상태가 바뀐 시각(ms)을 모은다.
    fn run(gate: &mut Gate, audio: &[f32], params: &GateParams) -> Vec<(usize, bool)> {
        let mut changes = Vec::new();
        for (i, chunk) in audio.chunks(480).enumerate() {
            let before = gate.is_open();
            gate.process(chunk, params);
            if gate.is_open() != before {
                changes.push(((i + 1) * 10, gate.is_open()));
            }
        }
        changes
    }

    #[test]
    fn measures_level_in_db() {
        let mut gate = Gate::new(SR);
        gate.process(&tone(1000.0, -20.0, 200), &PARAMS);
        let peak = gate.process(&tone(1000.0, -20.0, 10), &PARAMS).peak_db;
        assert!((peak + 20.0).abs() < 1.0, "{peak}");
    }

    #[test]
    fn silence_reports_floor() {
        let r = Gate::new(SR).process(&[0.0; 480], &PARAMS);
        assert_eq!(r.peak_db, FLOOR_DB);
        assert_eq!(r.opened_ago, None);
    }

    #[test]
    fn opens_within_the_first_10ms_chunk() {
        // 기준보다 6dB만 큰 목소리도 첫 묶음 안에서 열려야 한다.
        for hz in [120.0, 200.0, 500.0, 3000.0] {
            let mut gate = Gate::new(SR);
            let r = gate.process(&tone(hz, -34.0, 10), &PARAMS);
            assert!(r.opened_ago.is_some(), "{hz}Hz");
        }
    }

    #[test]
    fn ignores_sound_below_threshold() {
        assert!(run(&mut Gate::new(SR), &tone(500.0, -45.0, 1000), &PARAMS).is_empty());
    }

    #[test]
    fn ignores_low_frequency_rumble() {
        // 25Hz 울림은 기준보다 10dB 커도 무시된다.
        assert!(run(&mut Gate::new(SR), &tone(25.0, -30.0, 1000), &PARAMS).is_empty());
    }

    #[test]
    fn holds_through_short_pauses_then_closes() {
        let mut audio = tone(300.0, -20.0, 200);
        audio.extend(vec![0.0; SR as usize / 5]); // 200ms 쉼 (< 300ms)
        audio.extend(tone(300.0, -20.0, 200));
        audio.extend(vec![0.0; SR as usize]);
        let changes = run(&mut Gate::new(SR), &audio, &PARAMS);
        assert_eq!(changes.len(), 2, "{changes:?}");
        assert_eq!(changes[0], (10, true));
        let closed_at = changes[1].0;
        assert!((900..=940).contains(&closed_at), "{closed_at}");
    }

    #[test]
    fn hysteresis_prevents_flapping() {
        // 기준(-40)과 해제선(-46) 사이로 내려가도 닫히지 않는다.
        let mut audio = tone(300.0, -38.0, 100);
        audio.extend(tone(300.0, -43.0, 2000));
        assert_eq!(run(&mut Gate::new(SR), &audio, &PARAMS), [(10, true)]);
    }

    #[test]
    fn attack_rejects_clicks_but_not_speech() {
        let params = GateParams {
            attack_ms: 30,
            ..PARAMS
        };
        let mut click = tone(2000.0, -20.0, 5);
        click.extend(vec![0.0; SR as usize / 2]);
        assert!(run(&mut Gate::new(SR), &click, &params).is_empty());
        assert_eq!(
            run(&mut Gate::new(SR), &tone(300.0, -20.0, 200), &params),
            [(40, true)]
        );
    }

    #[test]
    fn stays_accurate_after_loud_sound() {
        // 큰 소리의 반올림 오차가 남아 무음을 소리로 착각하면 안 된다.
        let mut gate = Gate::new(SR);
        gate.process(&tone(1000.0, -1.0, 5000), &PARAMS);
        gate.process(&[0.0; 4800], &PARAMS);
        assert_eq!(gate.process(&[0.0; 480], &PARAMS).peak_db, FLOOR_DB);
    }

    #[test]
    fn opened_ago_points_at_the_first_loud_sample() {
        let mut chunk = vec![0.0; 240];
        chunk.extend(tone(1000.0, -10.0, 5));
        let ago = Gate::new(SR).process(&chunk, &PARAMS).opened_ago.unwrap();
        assert!((200..=240).contains(&ago), "{ago}");
    }

    #[test]
    fn recovers_from_invalid_samples() {
        let mut gate = Gate::new(SR);
        gate.process(&[f32::NAN, f32::INFINITY], &PARAMS);
        assert_eq!(
            run(&mut gate, &tone(300.0, -20.0, 100), &PARAMS),
            [(10, true)]
        );
    }
}
