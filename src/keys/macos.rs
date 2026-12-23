use super::{Key, MouseButton};
use core_graphics::event::{CGEvent, CGEventTapLocation, CGEventType, CGMouseButton, EventField};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use std::process::Command;

pub const CANCEL_KEY: Key = Key::Keyboard(53);
pub const PERMISSION_HINT: &str =
    "키를 대신 누르려면 시스템 설정 → 개인정보 보호 및 보안 → 손쉬운 사용에서 이 앱을 허용해야 합니다.";
pub const PERMISSION_BUTTON: &str = "손쉬운 사용 설정 열기";

const HID_SYSTEM_STATE: i32 = 1;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
}

pub fn press(key: Key) -> Result<(), String> {
    send(key, true)
}

pub fn release(key: Key) -> Result<(), String> {
    send(key, false)
}

fn send(key: Key, down: bool) -> Result<(), String> {
    if needs_permission() {
        return Err(PERMISSION_HINT.to_owned());
    }
    build_event(key, down)
        .map(|event| event.post(CGEventTapLocation::HID))
        .map_err(|()| "키 입력 이벤트를 만들지 못했습니다.".to_owned())
}

fn build_event(key: Key, down: bool) -> Result<CGEvent, ()> {
    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState)?;
    match key {
        Key::Keyboard(code) => CGEvent::new_keyboard_event(source, code, down),
        Key::Mouse(button) => {
            let kind = if down {
                CGEventType::OtherMouseDown
            } else {
                CGEventType::OtherMouseUp
            };
            let cursor = CGEvent::new(source.clone())?.location();
            let event = CGEvent::new_mouse_event(source, kind, cursor, CGMouseButton::Center)?;
            event.set_integer_value_field(
                EventField::MOUSE_EVENT_BUTTON_NUMBER,
                button_number(button).into(),
            );
            Ok(event)
        }
    }
}

fn button_number(button: MouseButton) -> u32 {
    match button {
        MouseButton::Middle => 2,
        MouseButton::Back => 3,
        MouseButton::Forward => 4,
    }
}

pub fn pressed_keys() -> Vec<Key> {
    let keyboard = (0..128)
        .filter(|&code| unsafe { CGEventSourceKeyState(HID_SYSTEM_STATE, code) })
        .map(Key::Keyboard);
    let mouse = [MouseButton::Middle, MouseButton::Back, MouseButton::Forward]
        .into_iter()
        .filter(|&b| unsafe { CGEventSourceButtonState(HID_SYSTEM_STATE, button_number(b)) })
        .map(Key::Mouse);
    keyboard.chain(mouse).collect()
}

/// F13~F20. 맥 확장 키보드에는 F19까지만 있다.
pub fn virtual_keys() -> Vec<Key> {
    [105, 107, 113, 106, 64, 79, 80, 90]
        .map(Key::Keyboard)
        .to_vec()
}

#[rustfmt::skip]
pub fn key_name(code: u16) -> Option<String> {
    // 자판 배열과 무관한 물리 키 위치의 US 이름이다.
    let name = match code {
        0 => "A", 1 => "S", 2 => "D", 3 => "F", 4 => "H", 5 => "G", 6 => "Z", 7 => "X",
        8 => "C", 9 => "V", 11 => "B", 12 => "Q", 13 => "W", 14 => "E", 15 => "R", 16 => "Y",
        17 => "T", 18 => "1", 19 => "2", 20 => "3", 21 => "4", 22 => "6", 23 => "5", 24 => "=",
        25 => "9", 26 => "7", 27 => "-", 28 => "8", 29 => "0", 30 => "]", 31 => "O", 32 => "U",
        33 => "[", 34 => "I", 35 => "P", 36 => "Return", 37 => "L", 38 => "J", 39 => "'",
        40 => "K", 41 => ";", 42 => "\\", 43 => ",", 44 => "/", 45 => "N", 46 => "M", 47 => ".",
        48 => "Tab", 49 => "Space", 50 => "`", 51 => "Delete", 54 => "오른쪽 Command",
        55 => "Command", 56 => "Shift", 57 => "Caps Lock", 58 => "Option", 59 => "Control",
        60 => "오른쪽 Shift", 61 => "오른쪽 Option", 62 => "오른쪽 Control", 64 => "F17",
        79 => "F18", 80 => "F19", 90 => "F20", 96 => "F5", 97 => "F6", 98 => "F7", 99 => "F3",
        100 => "F8", 101 => "F9", 103 => "F11", 105 => "F13", 106 => "F16", 107 => "F14",
        109 => "F10", 111 => "F12", 113 => "F15", 114 => "Help", 115 => "Home",
        116 => "Page Up", 117 => "Forward Delete", 118 => "F4", 119 => "End", 120 => "F2",
        121 => "Page Down", 122 => "F1", 123 => "←", 124 => "→", 125 => "↓", 126 => "↑",
        _ => return None,
    };
    Some(name.to_owned())
}

pub fn boost_current_thread() {
    extern "C" {
        fn pthread_set_qos_class_self_np(class: u32, relative_priority: i32) -> i32;
    }
    const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
    unsafe {
        pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

pub fn prepare_process() {}

pub fn needs_permission() -> bool {
    !unsafe { AXIsProcessTrusted() }
}

/// 설정 화면만 열어 준다. 허용하면 바로 적용되므로 다시 시작할 필요가 없다.
pub fn request_permission() -> bool {
    let _ = Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        .spawn();
    false
}
