//! 설정 화면.

use crate::calibrate::{recommend, Recommendation};
use crate::config::Config;
use crate::engine::{Engine, MicStatus};
use crate::gate::FLOOR_DB;
use crate::keys::{self, Key};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId,
    Layout, Rect, RichText, Sense, Stroke, TextStyle, Ui,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const METER_MIN_DB: f32 = -80.0;
const METER_FALL_DB_PER_SEC: f32 = 60.0;
const CALIBRATION_STEP: Duration = Duration::from_secs(4);
/// 단계가 바뀐 직후의 소리(버튼 클릭, 말을 꺼내기 전 공백)는 버린다.
const CALIBRATION_SKIP: Duration = Duration::from_millis(700);
const TEST_DELAY: Duration = Duration::from_secs(3);

const TALKING: Color32 = Color32::from_rgb(74, 200, 120);
const LISTENING: Color32 = Color32::from_rgb(90, 160, 240);
const WARNING: Color32 = Color32::from_rgb(240, 180, 70);
const IDLE: Color32 = Color32::from_rgb(130, 135, 145);
const METER_TRACK: Color32 = Color32::from_rgb(45, 48, 55);

pub struct App {
    engine: Engine,
    config: Config,
    saved: Config,
    config_path: PathBuf,
    save_error: Option<String>,
    level_db: f32,
    /// 키 지정 중일 때만 `Some`. 시작할 때 이미 눌려 있던 키는 무시한다.
    capturing: Option<Vec<Key>>,
    calibration: Calibration,
    test_at: Option<Instant>,
    needs_permission: bool,
}

enum Calibration {
    Idle,
    Noise {
        since: Instant,
        noise: Vec<f32>,
    },
    Voice {
        since: Instant,
        noise: Vec<f32>,
        voice: Vec<f32>,
    },
    Done(Recommendation),
    Failed,
}

impl App {
    pub fn new(ctx: &egui::Context, config_path: PathBuf) -> Self {
        set_style(ctx);
        let config = Config::load(&config_path);
        Self {
            engine: Engine::start(&config),
            saved: config.clone(),
            config,
            config_path,
            save_error: None,
            level_db: FLOOR_DB,
            capturing: None,
            calibration: Calibration::Idle,
            test_at: None,
            needs_permission: keys::needs_permission(),
        }
    }

    fn is_measuring(&self) -> bool {
        matches!(
            self.calibration,
            Calibration::Noise { .. } | Calibration::Voice { .. }
        )
    }

    fn update_level(&mut self, dt: f32) {
        let peak = self.engine.take_peak_db();
        let fallen = self.level_db - METER_FALL_DB_PER_SEC * dt;
        self.level_db = peak.unwrap_or(FLOOR_DB).max(fallen).max(FLOOR_DB);
        if let Some(peak) = peak {
            self.update_calibration(peak);
        }
    }

    fn update_calibration(&mut self, peak: f32) {
        match &mut self.calibration {
            Calibration::Noise { since, noise } => {
                if since.elapsed() > CALIBRATION_SKIP {
                    noise.push(peak);
                }
                if since.elapsed() > CALIBRATION_STEP {
                    self.calibration = Calibration::Voice {
                        since: Instant::now(),
                        noise: std::mem::take(noise),
                        voice: Vec::new(),
                    };
                }
            }
            Calibration::Voice {
                since,
                noise,
                voice,
            } => {
                if since.elapsed() > CALIBRATION_SKIP {
                    voice.push(peak);
                }
                if since.elapsed() > CALIBRATION_STEP {
                    self.calibration = match recommend(noise, voice, self.config.voice_only) {
                        Some(result) => {
                            self.config.threshold_db = result.threshold_db.clamp(METER_MIN_DB, 0.0);
                            Calibration::Done(result)
                        }
                        None => Calibration::Failed,
                    };
                }
            }
            _ => {}
        }
    }

    fn update_capture(&mut self) {
        let Some(ignored) = &mut self.capturing else {
            return;
        };
        let pressed = keys::pressed_keys();
        ignored.retain(|key| pressed.contains(key));
        if let Some(&key) = pressed.iter().find(|key| !ignored.contains(key)) {
            self.capturing = None;
            if key != keys::CANCEL_KEY {
                self.config.key = Some(key);
            }
        }
    }

    /// 바뀐 설정을 엔진과 파일에 반영한다.
    fn sync(&mut self, ctx: &egui::Context) {
        if self.config.key != self.saved.key {
            self.engine.assign_key(self.config.key);
        }
        if self.config.device != self.saved.device {
            self.engine.open_mic(self.config.device.clone());
        }
        // 측정이나 키 지정 중에는 엉뚱한 키가 눌리지 않게 잠시 멈춘다.
        let paused = self.is_measuring() || self.capturing.is_some();
        self.engine.apply(&Config {
            enabled: self.config.enabled && !paused,
            ..self.config.clone()
        });
        let key_or_mic_changed =
            self.config.key != self.saved.key || self.config.device != self.saved.device;
        let dragging = ctx.input(|i| i.pointer.any_down());
        if self.config != self.saved && (key_or_mic_changed || !dragging) {
            self.save_error = self
                .config
                .save(&self.config_path)
                .err()
                .map(|e| format!("설정을 저장하지 못했습니다: {e}"));
            self.saved = self.config.clone();
        }
    }

    fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.update_level(ctx.input(|i| i.stable_dt).min(0.5));
        self.update_capture();

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                self.header(ui);
                ui.separator();
                self.mic_section(ui);
                ui.add_space(12.0);
                self.sensitivity_section(ui);
                ui.add_space(12.0);
                self.key_section(ui);
                ui.add_space(12.0);
                self.timing_section(ui);
                self.permission_section(ui);
            });
        });
        self.sync(&ctx);

        // 게임 중에는 GPU를 뺏지 않도록 화면을 천천히 그린다. 감지 속도와는 무관하다.
        let busy = self.is_measuring() || self.capturing.is_some();
        let interval = if busy || ctx.input(|i| i.focused) {
            16
        } else {
            250
        };
        ctx.request_repaint_after(Duration::from_millis(interval));
    }

    fn status(&self) -> (Color32, String) {
        match (self.engine.mic_status(), self.config.key) {
            (MicStatus::Failed(_), _) => (WARNING, "마이크를 사용할 수 없음".into()),
            (MicStatus::Connecting, _) => (IDLE, "마이크 연결 중…".into()),
            _ if self.is_measuring() => (LISTENING, "감도 측정 중".into()),
            (_, None) => (WARNING, "누를 키를 지정해 주세요".into()),
            _ if self.engine.is_key_down() => (TALKING, "말하는 중".into()),
            _ if !self.config.enabled => (IDLE, "꺼짐".into()),
            _ => (LISTENING, "듣는 중".into()),
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        let (color, text) = self.status();
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(18.0, 30.0), Sense::hover());
            ui.painter().circle_filled(rect.center(), 7.0, color);
            ui.label(RichText::new(text).heading().color(color));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if self.config.enabled {
                    "끄기"
                } else {
                    "켜기"
                };
                if ui
                    .add(egui::Button::new(label).min_size(vec2(72.0, 30.0)))
                    .clicked()
                {
                    self.config.enabled = !self.config.enabled;
                }
            });
        });
        if let MicStatus::Failed(reason) = self.engine.mic_status() {
            ui.colored_label(WARNING, reason);
        }
        for error in [self.engine.key_error(), self.save_error.clone()]
            .into_iter()
            .flatten()
        {
            ui.colored_label(WARNING, error);
        }
    }

    fn mic_section(&mut self, ui: &mut Ui) {
        ui.strong("마이크");
        let mics = self.engine.mics();
        let default_label = match (&self.config.device, self.engine.mic_status()) {
            (None, MicStatus::Listening(name)) => format!("시스템 기본값 · {name}"),
            _ => "시스템 기본값".to_owned(),
        };
        let selected = match &self.config.device {
            None => default_label.clone(),
            Some(id) => mics
                .iter()
                .find(|mic| mic.id == *id)
                .map_or_else(|| "연결되지 않은 마이크".to_owned(), |mic| mic.name.clone()),
        };
        let combo = egui::ComboBox::from_id_salt("mic")
            .selected_text(selected)
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.config.device, None, default_label);
                for mic in mics {
                    ui.selectable_value(&mut self.config.device, Some(mic.id), mic.name);
                }
            });
        if combo.response.clicked() {
            self.engine.refresh_mics();
        }
    }

    fn sensitivity_section(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.strong("감도");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(format!("기준 {:.0} dB", self.config.threshold_db));
            });
        });
        let ignored = self.config.voice_only && !self.engine.hears_speech();
        meter(ui, self.level_db, &mut self.config.threshold_db, ignored);
        ui.small("기준선을 끌어서 옮기세요. 목소리가 이 선을 넘으면 키를 누릅니다.");
        ui.checkbox(&mut self.config.voice_only, "사람 목소리에만 반응")
            .on_hover_text("키보드나 마우스 소리를 걸러냅니다. 반응이 수십 ms 늦어질 수 있습니다.");
        ui.add_space(4.0);

        let progress =
            |since: &Instant| since.elapsed().as_secs_f32() / CALIBRATION_STEP.as_secs_f32();
        match &self.calibration {
            Calibration::Noise { since, .. } => {
                ui.label("① 말하지 말고 평소처럼 키보드와 마우스를 쓰세요.");
                ui.add(egui::ProgressBar::new(progress(since)).fill(IDLE));
            }
            Calibration::Voice { since, .. } => {
                ui.label("② 게임에서 브리핑하듯이 계속 말하세요.");
                ui.add(egui::ProgressBar::new(progress(since)).fill(TALKING));
            }
            _ => {
                let ready = matches!(self.engine.mic_status(), MicStatus::Listening(_));
                let button = egui::Button::new("내 환경에 맞게 자동 설정 (8초)");
                if ui.add_enabled(ready, button).clicked() {
                    self.calibration = Calibration::Noise {
                        since: Instant::now(),
                        noise: Vec::new(),
                    };
                }
            }
        }
        match &self.calibration {
            Calibration::Done(r) => {
                ui.small(format!(
                    "소음 {:.0} dB, 목소리 {:.0} dB → 기준을 {:.0} dB로 맞췄습니다.",
                    r.noise_db, r.voice_db, r.threshold_db
                ));
                if r.noisy {
                    ui.colored_label(
                        WARNING,
                        "소음과 목소리의 차이가 작아 오작동할 수 있습니다. 마이크를 입에 더 가까이 두고 다시 측정해 보세요.",
                    );
                }
            }
            Calibration::Failed => {
                ui.colored_label(
                    WARNING,
                    "목소리가 소음과 구분되지 않았습니다. 다시 시도해 주세요.",
                );
            }
            _ => {}
        }
    }

    fn key_section(&mut self, ui: &mut Ui) {
        ui.strong("눌러 줄 키");
        if self.capturing.is_some() {
            ui.colored_label(LISTENING, "게임의 눌러서 말하기 키를 누르세요. (Esc: 취소)");
            return;
        }
        ui.horizontal(|ui| {
            let name = self
                .config
                .key
                .map_or_else(|| "없음".to_owned(), Key::label);
            ui.label(RichText::new(name).size(18.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("키 지정").clicked() {
                    self.capturing = Some(keys::pressed_keys());
                }
                ui.menu_button("키보드에 없는 키", |ui| {
                    for key in keys::virtual_keys() {
                        if ui.button(key.label()).clicked() {
                            self.config.key = Some(key);
                        }
                    }
                });
            });
        });
        let remaining = self
            .test_at
            .map(|at| at.saturating_duration_since(Instant::now()))
            .filter(|left| !left.is_zero());
        ui.horizontal(|ui| {
            let label = match remaining {
                Some(left) => format!("{}초 뒤 누릅니다…", left.as_secs() + 1),
                None => "3초 뒤 한 번 눌러 보기".to_owned(),
            };
            let enabled = self.config.key.is_some() && remaining.is_none();
            let hint = "게임 설정에 키를 등록하거나, 게임이 키를 받는지 확인할 때 쓰세요.";
            if ui
                .add_enabled(enabled, egui::Button::new(label))
                .on_hover_text(hint)
                .clicked()
            {
                self.test_at = Some(Instant::now() + TEST_DELAY);
                self.engine.test_press_after(TEST_DELAY);
            }
        });
    }

    fn timing_section(&mut self, ui: &mut Ui) {
        ui.strong("타이밍");
        egui::Grid::new("timing")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("말이 끝난 뒤 유지");
                ui.add(
                    egui::Slider::new(&mut self.config.hold_ms, 50..=1500)
                        .step_by(50.0)
                        .suffix(" ms"),
                )
                .on_hover_text("말끝이 잘리면 늘리세요.");
                ui.end_row();
                ui.label("짧은 소음 무시");
                ui.add(
                    egui::Slider::new(&mut self.config.attack_ms, 0..=100)
                        .step_by(5.0)
                        .suffix(" ms"),
                )
                .on_hover_text(
                    "키보드 소리에 자꾸 반응하면 늘리세요. 늘린 만큼 반응이 늦어집니다.",
                );
                ui.end_row();
                ui.label("최근 반응 시간");
                match self.engine.last_latency() {
                    Some(latency) => ui.label(format!("{:.1} ms", latency.as_secs_f64() * 1000.0)),
                    None => ui.weak("아직 없음"),
                }
                .on_hover_text("소리가 기준을 넘은 순간부터 키 입력까지 걸린 시간입니다.");
                ui.end_row();
            });
    }

    fn permission_section(&mut self, ui: &mut Ui) {
        if !self.needs_permission {
            return;
        }
        ui.separator();
        ui.small(keys::PERMISSION_HINT);
        if ui.button(keys::PERMISSION_BUTTON).clicked() && keys::request_permission() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

/// `ignored`면 기준을 넘어도 말소리로 표시하지 않는다.
fn meter(ui: &mut Ui, level_db: f32, threshold_db: &mut f32, ignored: bool) {
    let size = vec2(ui.available_width(), 44.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let bar = Rect::from_min_max(
        rect.min + vec2(0.0, 4.0),
        pos2(rect.max.x, rect.min.y + 24.0),
    );
    let to_x = |db: f32| egui::remap_clamp(db, METER_MIN_DB..=0.0, bar.x_range());

    if let Some(pointer) = response.interact_pointer_pos() {
        *threshold_db = egui::remap_clamp(pointer.x, bar.x_range(), METER_MIN_DB..=0.0).round();
    }
    response.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);

    let painter = ui.painter();
    painter.rect_filled(bar, 4.0, METER_TRACK);
    let filled = Rect::from_min_max(bar.min, pos2(to_x(level_db), bar.max.y));
    let color = if level_db >= *threshold_db && !ignored {
        TALKING
    } else {
        IDLE
    };
    painter.rect_filled(filled, 4.0, color);

    let font = FontId::proportional(11.0);
    for db in [-80, -60, -40, -20, 0] {
        let align = match db {
            -80 => Align2::LEFT_TOP,
            0 => Align2::RIGHT_TOP,
            _ => Align2::CENTER_TOP,
        };
        let at = pos2(to_x(db as f32), bar.max.y + 4.0);
        painter.text(at, align, db.to_string(), font.clone(), IDLE);
    }

    let x = to_x(*threshold_db);
    let line = [pos2(x, bar.min.y - 4.0), pos2(x, bar.max.y + 4.0)];
    painter.line_segment(line, Stroke::new(3.0, Color32::WHITE));
}

fn set_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        for (kind, size) in [
            (TextStyle::Small, 12.5),
            (TextStyle::Body, 15.0),
            (TextStyle::Button, 15.0),
            (TextStyle::Heading, 21.0),
        ] {
            style.text_styles.insert(kind, FontId::proportional(size));
        }
        style.spacing.item_spacing = vec2(8.0, 7.0);
        style.spacing.button_padding = vec2(10.0, 5.0);
        style.spacing.slider_width = 170.0;
    });

    // egui 기본 글꼴에는 한글이 없어서 운영체제 글꼴을 빌려 쓴다.
    let path = if cfg!(windows) {
        "C:/Windows/Fonts/malgun.ttf"
    } else {
        "/System/Library/Fonts/AppleSDGothicNeo.ttc"
    };
    if let Ok(bytes) = std::fs::read(path) {
        let mut fonts = FontDefinitions::default();
        fonts
            .font_data
            .insert("korean".into(), Arc::new(FontData::from_owned(bytes)));
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, "korean".into());
        }
        ctx.set_fonts(fonts);
    }
}

/// 창 없이 화면 코드에 클릭을 넣어 본다.
#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use eframe::egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Shape};

    const F24: Key = Key::Keyboard(0x76);

    struct Screen {
        ctx: egui::Context,
        app: App,
        dir: PathBuf,
        texts: Vec<(String, Rect)>,
        time: f64,
    }

    impl Screen {
        fn open(name: &str, config: &Config) -> Self {
            let dir = std::env::temp_dir().join(format!("dptt-{}-{name}", std::process::id()));
            let path = dir.join("config.json");
            config.save(&path).unwrap();
            let ctx = egui::Context::default();
            let app = App::new(&ctx, path);
            let mut screen = Self {
                ctx,
                app,
                dir,
                texts: Vec::new(),
                time: 0.0,
            };
            screen.frame(vec![]);
            screen
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.time += 0.05;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(460.0, 640.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut output = self.ctx.run_ui(input, |ui| self.app.show(ui));
            output.textures_delta.clear();
            self.texts = output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    Shape::Text(text) => {
                        Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
                    }
                    _ => None,
                })
                .collect();
        }

        fn sees(&self, wanted: &str) -> bool {
            self.texts.iter().any(|(text, _)| text.contains(wanted))
        }

        fn click_at(&mut self, pos: Pos2) {
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::default(),
            };
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![button(true)]);
            self.frame(vec![button(false)]);
            self.frame(vec![]);
        }

        fn click(&mut self, label: &str) {
            let found = self.texts.iter().find(|(text, _)| text == label);
            let pos = found
                .unwrap_or_else(|| panic!("{label} 없음: {:?}", self.texts))
                .1
                .center();
            self.click_at(pos);
        }

        fn saved(&self) -> Config {
            Config::load(&self.dir.join("config.json"))
        }
    }

    impl Drop for Screen {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// 실제 마이크 소리가 결과에 끼어들지 않게 없는 장치를 쓴다.
    fn without_mic() -> Config {
        Config {
            device: Some("wasapi:없는 장치".into()),
            ..Config::default()
        }
    }

    #[test]
    fn toggle_is_applied_and_saved() {
        let mut screen = Screen::open("toggle", &without_mic());
        screen.click("끄기");
        assert!(!screen.saved().enabled);
        screen.click("켜기");
        assert!(screen.saved().enabled);
    }

    #[test]
    fn voice_filter_is_on_by_default_and_can_be_turned_off() {
        let mut screen = Screen::open("voice-only", &without_mic());
        assert!(screen.saved().voice_only);
        screen.click("사람 목소리에만 반응");
        assert!(!screen.saved().voice_only);
    }

    #[test]
    fn threshold_follows_the_meter() {
        let mut screen = Screen::open("meter", &without_mic());
        let label = |screen: &Screen, text: &str| {
            screen
                .texts
                .iter()
                .find(|(t, _)| t == text)
                .unwrap()
                .1
                .center()
        };
        // 눈금 숫자 바로 위가 그 값에 해당하는 막대 위치다.
        let at_20 = label(&screen, "-20") - vec2(0.0, 16.0);
        screen.click_at(at_20);
        assert!(
            (screen.saved().threshold_db + 20.0).abs() <= 1.0,
            "{:?}",
            screen.saved()
        );
        assert!(
            screen.sees("기준 -20 dB") || screen.sees("기준 -19 dB") || screen.sees("기준 -21 dB")
        );
    }

    #[test]
    fn captures_a_pressed_key() {
        let _guard = crate::F24_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut screen = Screen::open("capture", &without_mic());
        screen.click("키 지정");
        assert!(screen.sees("Esc: 취소"));
        keys::press(F24).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        screen.frame(vec![]);
        keys::release(F24).unwrap();
        screen.frame(vec![]);
        assert_eq!(screen.saved().key, Some(F24));
        assert!(screen.sees("F24"));
    }

    #[test]
    fn picks_a_key_that_is_not_on_the_keyboard() {
        let mut screen = Screen::open("menu", &without_mic());
        screen.click("키보드에 없는 키");
        screen.click("F13");
        assert_eq!(screen.saved().key, Some(Key::Keyboard(0x64)));
        assert!(!screen.sees("F14"), "고르면 메뉴가 닫혀야 한다");
    }

    #[test]
    fn test_press_waits_then_taps_the_key() {
        let _guard = crate::F24_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut screen = Screen::open(
            "test-press",
            &Config {
                key: Some(F24),
                ..without_mic()
            },
        );
        let started = Instant::now();
        screen.click("3초 뒤 한 번 눌러 보기");
        assert!(screen.sees("초 뒤 누릅니다"));
        let is_down = || keys::pressed_keys().contains(&F24);
        while !is_down() {
            assert!(started.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(started.elapsed() >= Duration::from_millis(2900));
        std::thread::sleep(Duration::from_millis(400));
        assert!(!is_down());
    }

    #[test]
    fn calibration_sets_the_threshold() {
        let mut screen = Screen::open("calibration", &without_mic());
        let long_ago = Instant::now() - CALIBRATION_STEP;
        screen.app.calibration = Calibration::Noise {
            since: long_ago,
            noise: vec![-65.0; 90],
        };
        screen.app.update_calibration(-65.0);
        screen.frame(vec![]);
        assert!(screen.sees("② "));
        let Calibration::Voice { since, voice, .. } = &mut screen.app.calibration else {
            panic!("목소리 단계로 넘어가야 한다");
        };
        *since = long_ago;
        voice.extend([-30.0; 90]);
        screen.app.update_calibration(-30.0);
        screen.frame(vec![]);
        assert!(screen.sees("기준을 -53 dB로 맞췄습니다"));
        assert_eq!(screen.saved().threshold_db, -53.0);
    }
}
