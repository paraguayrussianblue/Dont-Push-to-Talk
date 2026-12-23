//! 사용자 설정과 저장.

use crate::keys::Key;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::{env, fs, io};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    /// `None`이면 시스템 기본 마이크.
    pub device: Option<String>,
    pub key: Option<Key>,
    pub threshold_db: f32,
    pub attack_ms: u32,
    pub hold_ms: u32,
    /// 키보드 소리처럼 사람 목소리가 아닌 소리를 무시한다.
    pub voice_only: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            device: None,
            key: None,
            threshold_db: -40.0,
            attack_ms: 0,
            hold_ms: 300,
            voice_only: true,
        }
    }
}

impl Config {
    /// 파일이 없거나 읽을 수 없으면 기본값을 쓴다.
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(path, serde_json::to_string_pretty(self)?)
    }
}

pub fn default_path() -> PathBuf {
    let base = if cfg!(windows) {
        env::var_os("APPDATA").map(PathBuf::from)
    } else {
        env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    };
    base.unwrap_or_default()
        .join("dont-push-to-talk/config.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::MouseButton;

    fn temp_file(name: &str) -> PathBuf {
        env::temp_dir().join(format!("dptt-{}-{name}/config.json", std::process::id()))
    }

    #[test]
    fn round_trip() {
        let path = temp_file("round-trip");
        for key in [
            None,
            Some(Key::Keyboard(0xE038)),
            Some(Key::Mouse(MouseButton::Back)),
        ] {
            let config = Config {
                key,
                threshold_db: -52.0,
                ..Config::default()
            };
            config.save(&path).unwrap();
            assert_eq!(Config::load(&path), config);
        }
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn missing_or_broken_file_falls_back_to_defaults() {
        let path = temp_file("broken");
        assert_eq!(Config::load(&path), Config::default());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{ 깨진 파일").unwrap();
        assert_eq!(Config::load(&path), Config::default());
        fs::write(&path, r#"{ "hold_ms": 700 }"#).unwrap();
        assert_eq!(
            Config::load(&path),
            Config {
                hold_ms: 700,
                ..Config::default()
            }
        );
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
