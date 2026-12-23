//! 키를 누르고, 떼고, 읽는 일. 운영체제마다 다른 코드는 모두 이 모듈 아래에 있다.

use serde::{Deserialize, Serialize};

/// 눌러 줄 버튼. 코드 값의 의미는 운영체제마다 다르다.
/// (Windows: 스캔코드, 확장키는 상위 바이트가 0xE0 / macOS: CGKeyCode)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    Keyboard(u16),
    Mouse(MouseButton),
}

/// 왼쪽·오른쪽 버튼은 일부러 뺐다. 대신 눌러 주면 PC를 쓸 수 없게 된다.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Middle,
    Back,
    Forward,
}

impl MouseButton {
    fn label(self) -> &'static str {
        match self {
            Self::Middle => "마우스 가운데 버튼",
            Self::Back => "마우스 뒤로 버튼",
            Self::Forward => "마우스 앞으로 버튼",
        }
    }
}

impl Key {
    pub fn label(self) -> String {
        match self {
            Self::Keyboard(code) => {
                platform::key_name(code).unwrap_or_else(|| format!("키 0x{code:02X}"))
            }
            Self::Mouse(button) => button.label().to_owned(),
        }
    }
}

#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;

#[cfg(not(any(windows, target_os = "macos")))]
compile_error!("Windows와 macOS만 지원합니다. src/keys에 이 운영체제용 구현을 추가하세요.");

pub use platform::{
    boost_current_thread, needs_permission, prepare_process, press, pressed_keys, release,
    request_permission, virtual_keys, CANCEL_KEY, PERMISSION_BUTTON, PERMISSION_HINT,
};
