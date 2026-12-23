use super::{Key, MouseButton};
use std::mem::size_of;
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcessToken, ProcessPowerThrottling,
    SetProcessInformation, SetThreadPriority, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    THREAD_PRIORITY_TIME_CRITICAL,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{SW_SHOWNORMAL, XBUTTON1, XBUTTON2};

pub const CANCEL_KEY: Key = Key::Keyboard(0x01);
pub const PERMISSION_HINT: &str =
    "게임이 관리자 권한으로 실행 중이면 Windows가 키 입력을 막습니다. 게임에서 반응이 없을 때 사용하세요.";
pub const PERMISSION_BUTTON: &str = "관리자 권한으로 다시 시작";

pub fn press(key: Key) -> Result<(), String> {
    send(key, true)
}

pub fn release(key: Key) -> Result<(), String> {
    send(key, false)
}

fn send(key: Key, down: bool) -> Result<(), String> {
    let input = match key {
        // 게임은 대부분 가상 키가 아니라 스캔코드를 읽으므로 스캔코드로 보낸다.
        Key::Keyboard(code) => {
            let mut flags = KEYEVENTF_SCANCODE;
            if code >> 8 == 0xE0 {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            if !down {
                flags |= KEYEVENTF_KEYUP;
            }
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wScan: code & 0xFF,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            }
        }
        Key::Mouse(button) => {
            let (down_flag, up_flag, data) = match button {
                MouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
                MouseButton::Back => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON1),
                MouseButton::Forward => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON2),
            };
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        mouseData: data.into(),
                        dwFlags: if down { down_flag } else { up_flag },
                        ..Default::default()
                    },
                },
            }
        }
    };
    match unsafe { SendInput(&[input], size_of::<INPUT>() as i32) } {
        1 => Ok(()),
        _ => Err(format!(
            "키 입력이 거부되었습니다: {}",
            windows::core::Error::from_thread().message()
        )),
    }
}

/// 지금 눌려 있는 모든 키. 키 지정 화면에서 쓴다.
pub fn pressed_keys() -> Vec<Key> {
    // 0x01, 0x02는 마우스 왼쪽·오른쪽 버튼이다.
    (0x03..=0xFE)
        .filter(|&vk| unsafe { GetAsyncKeyState(vk) } < 0)
        .filter_map(|vk| key_from_vk(vk as u16))
        .collect()
}

fn key_from_vk(vk: u16) -> Option<Key> {
    let key = match VIRTUAL_KEY(vk) {
        VK_MBUTTON => Key::Mouse(MouseButton::Middle),
        VK_XBUTTON1 => Key::Mouse(MouseButton::Back),
        VK_XBUTTON2 => Key::Mouse(MouseButton::Forward),
        // 좌우 구분이 없는 값. VK_LSHIFT 같은 값이 함께 잡히므로 버린다.
        VK_SHIFT | VK_CONTROL | VK_MENU => return None,
        VK_SNAPSHOT => Key::Keyboard(0xE037),
        _ => {
            let code = unsafe { MapVirtualKeyW(vk.into(), MAPVK_VK_TO_VSC_EX) } as u16;
            // 화살표와 Insert 등은 숫자패드와 스캔코드가 같고 확장 표시만 다른데,
            // MapVirtualKey는 숫자패드 쪽 값을 돌려준다.
            let navigation = matches!(
                VIRTUAL_KEY(vk),
                VK_PRIOR
                    | VK_NEXT
                    | VK_END
                    | VK_HOME
                    | VK_LEFT
                    | VK_UP
                    | VK_RIGHT
                    | VK_DOWN
                    | VK_INSERT
                    | VK_DELETE
            );
            match code >> 8 {
                _ if code == 0 => return None,
                0 if navigation => Key::Keyboard(0xE000 | code),
                0 | 0xE0 => Key::Keyboard(code),
                // Pause는 여러 바이트짜리 키라서 한 번의 입력으로 흉내 낼 수 없다.
                _ => return None,
            }
        }
    };
    Some(key)
}

/// 실제 키보드에는 없지만 Windows가 인식하는 F13~F24.
pub fn virtual_keys() -> Vec<Key> {
    (0x64..=0x6E).chain([0x76]).map(Key::Keyboard).collect()
}

pub fn key_name(code: u16) -> Option<String> {
    // 자판 드라이버에 이름이 없는 키들이다.
    match code {
        0x64..=0x6E => return Some(format!("F{}", code - 0x64 + 13)),
        0x76 => return Some("F24".to_owned()),
        _ => {}
    }
    let extended = i32::from(code >> 8 == 0xE0);
    let lparam = i32::from(code & 0xFF) << 16 | extended << 24;
    let mut buffer = [0u16; 64];
    let len = unsafe { GetKeyNameTextW(lparam, &mut buffer) };
    let name = String::from_utf16_lossy(buffer.get(..usize::try_from(len).ok()?)?);
    (!name.trim().is_empty()).then_some(name)
}

/// 게임이 CPU를 모두 쓰는 중에도 키 입력이 밀리지 않게 한다.
pub fn boost_current_thread() {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    }
}

/// Windows 11은 뒤에 가려진 창의 프로세스를 느리게 돌리므로 대상에서 빠진다.
/// 이 기능이 없는 구버전에서는 실패해도 문제없다.
pub fn prepare_process() {
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    unsafe {
        let _ = SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
    }
}

/// 관리자 권한이 아니면 `true`.
pub fn needs_permission() -> bool {
    let mut token = HANDLE::default();
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0;
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return true;
        }
        let result = GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        );
        let _ = CloseHandle(token);
        result.is_err() || elevation.TokenIsElevated == 0
    }
}

/// 관리자 권한으로 새로 실행한다. 새 프로세스가 떴다면 `true`이고, 지금 창은 닫아야 한다.
pub fn request_permission() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let exe = HSTRING::from(exe.as_os_str());
    let result = unsafe { ShellExecuteW(None, w!("runas"), &exe, None, None, SW_SHOWNORMAL) };
    // 32 이하면 실패다. 사용자가 권한 창에서 "아니요"를 누른 경우도 여기에 든다.
    result.0 as usize > 32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_keys_are_extended() {
        assert_eq!(key_from_vk(VK_INSERT.0), Some(Key::Keyboard(0xE052)));
        assert_eq!(key_from_vk(VK_LEFT.0), Some(Key::Keyboard(0xE04B)));
        assert_eq!(key_from_vk(VK_NUMPAD0.0), Some(Key::Keyboard(0x52)));
    }

    #[test]
    fn unusable_keys_are_skipped() {
        assert_eq!(key_from_vk(VK_SHIFT.0), None);
        assert_eq!(key_from_vk(VK_PAUSE.0), None);
        assert_eq!(key_from_vk(VK_LSHIFT.0), Some(Key::Keyboard(0x2A)));
    }

    #[test]
    fn virtual_keys_have_names() {
        let names: Vec<_> = virtual_keys().into_iter().map(Key::label).collect();
        let expected: Vec<_> = (13..=24).map(|n| format!("F{n}")).collect();
        assert_eq!(names, expected);
    }

    /// 실제로 F24를 눌렀다 뗀다. F24를 쓰는 프로그램은 거의 없어서 안전하다.
    #[test]
    fn press_and_release_reach_the_system() {
        let _guard = crate::F24_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let f24 = Key::Keyboard(0x76);
        press(f24).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let while_down = pressed_keys();
        release(f24).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(while_down.contains(&f24), "{while_down:?}");
        assert!(!pressed_keys().contains(&f24));
    }
}
