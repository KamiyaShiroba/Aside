//! Host settings (`settings.json` in the data folder). Owned by aside-daemon; the settings app
//! changes them through the daemon's pipe (`daemon_api`). Missing fields take their defaults,
//! so older files keep loading.

use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// A global shortcut. `key` is a DOM `KeyboardEvent.code` ("KeyA", "F5", "Digit1"...), which the
/// settings UI records directly; the daemon maps it to a virtual-key code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hotkey {
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub win: bool,
    pub key: String,
}

impl Hotkey {
    /// "Ctrl+Alt+Shift+A"
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        for (on, name) in [(self.ctrl, "Ctrl"), (self.alt, "Alt"), (self.shift, "Shift"), (self.win, "Win")] {
            if on {
                parts.push(name.into());
            }
        }
        let k = &self.key;
        let key = k.strip_prefix("Key").or_else(|| k.strip_prefix("Digit")).unwrap_or(k);
        parts.push(key.to_string());
        parts.join("+")
    }

    /// Windows virtual-key code for `key`, if supported.
    pub fn vk(&self) -> Option<u32> {
        let k = self.key.as_str();
        if let Some(c) = k.strip_prefix("Key").filter(|c| c.len() == 1) {
            let c = c.as_bytes()[0];
            return c.is_ascii_uppercase().then_some(c as u32);
        }
        if let Some(c) = k.strip_prefix("Digit").filter(|c| c.len() == 1) {
            let c = c.as_bytes()[0];
            return c.is_ascii_digit().then_some(c as u32);
        }
        if let Some(n) = k.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
            return (1..=24).contains(&n).then_some(0x70 + n - 1);
        }
        Some(match k {
            "Space" => 0x20,
            "Insert" => 0x2D,
            "Delete" => 0x2E,
            "Home" => 0x24,
            "End" => 0x23,
            "PageUp" => 0x21,
            "PageDown" => 0x22,
            "ArrowLeft" => 0x25,
            "ArrowUp" => 0x26,
            "ArrowRight" => 0x27,
            "ArrowDown" => 0x28,
            "Backquote" => 0xC0,
            "Minus" => 0xBD,
            "Equal" => 0xBB,
            "BracketLeft" => 0xDB,
            "BracketRight" => 0xDD,
            "Backslash" => 0xDC,
            "Semicolon" => 0xBA,
            "Quote" => 0xDE,
            "Comma" => 0xBC,
            "Period" => 0xBE,
            "Slash" => 0xBF,
            _ => return None,
        })
    }

    /// A global shortcut needs at least one modifier other than Shift.
    pub fn is_valid(&self) -> bool {
        (self.ctrl || self.alt || self.win) && self.vk().is_some()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PenCursorSetting {
    #[default]
    System,
    WindowsPen,
    Hidden,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PenInputSetting {
    #[default]
    WindowsInk,
    Wintab,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// UI language tag ("zh-CN", "en"); `None` = follow Windows.
    pub language: Option<String>,
    /// Keep the mouse off the virtual display while no tablet is connected.
    pub mouse_guard: bool,
    /// "Bring back windows" shortcut; `None` = disabled.
    pub recall_hotkey: Option<Hotkey>,
    /// Relative (trackpad) pointer speed multiplier.
    pub trackpad_speed: f32,
    pub pen_cursor: PenCursorSetting,
    pub pen_input: PenInputSetting,
    /// Launch Aside automatically when signing in to Windows (`HKCU\...\Run`, `--silent`).
    pub auto_start: bool,
    /// When starting Aside manually, stay in the tray without opening the settings window.
    pub silent_start: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: None,
            mouse_guard: true,
            recall_hotkey: Some(Hotkey { ctrl: true, alt: true, shift: true, win: false, key: "KeyA".into() }),
            trackpad_speed: 1.0,
            pen_cursor: PenCursorSetting::System,
            pen_input: PenInputSetting::WindowsInk,
            auto_start: false,
            silent_start: false,
        }
    }
}

impl Settings {
    pub const TRACKPAD_SPEED_MIN: f32 = 0.25;
    pub const TRACKPAD_SPEED_MAX: f32 = 4.0;

    /// Clamps values coming from a file or the settings app.
    pub fn sanitized(mut self) -> Self {
        if !self.trackpad_speed.is_finite() {
            self.trackpad_speed = 1.0;
        }
        self.trackpad_speed = self.trackpad_speed.clamp(Self::TRACKPAD_SPEED_MIN, Self::TRACKPAD_SPEED_MAX);
        if self.recall_hotkey.as_ref().is_some_and(|h| !h.is_valid()) {
            self.recall_hotkey = None;
        }
        if self.language.as_deref().is_some_and(|l| l.is_empty() || l == "auto") {
            self.language = None;
        }
        self
    }
}

pub struct SettingsStore {
    path: PathBuf,
    current: Mutex<Settings>,
}

impl SettingsStore {
    pub fn load(path: PathBuf) -> Self {
        let current = match std::fs::read_to_string(&path) {
            Ok(s) => serde_json::from_str::<Settings>(&s).unwrap_or_else(|e| {
                tracing::warn!("{}: {e}; using defaults", path.display());
                Settings::default()
            }),
            Err(_) => Settings::default(),
        };
        Self { path, current: Mutex::new(current.sanitized()) }
    }

    pub fn get(&self) -> Settings {
        self.current.lock().unwrap().clone()
    }

    /// Stores and returns the sanitized settings.
    pub fn set(&self, s: Settings) -> Result<Settings> {
        let s = s.sanitized();
        let mut cur = self.current.lock().unwrap();
        std::fs::write(&self.path, serde_json::to_string_pretty(&s)?)?;
        *cur = s.clone();
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_partial_files_and_clamping() {
        let s: Settings = serde_json::from_str(r#"{"trackpadSpeed": 9}"#).unwrap();
        assert!(s.mouse_guard, "missing field takes its default");
        assert_eq!(s.sanitized().trackpad_speed, 4.0);
        let d = Settings::default();
        assert_eq!(d.recall_hotkey.as_ref().unwrap().label(), "Ctrl+Alt+Shift+A");
        assert_eq!(d.recall_hotkey.as_ref().unwrap().vk(), Some(b'A' as u32));
        let json = serde_json::to_string(&d).unwrap();
        assert!(json.contains(r#""penCursor":"system""#) && json.contains(r#""recallHotkey""#), "{json}");
    }

    #[test]
    fn hotkeys() {
        let h = |key: &str, ctrl, shift| Hotkey { ctrl, alt: false, shift, win: false, key: key.into() };
        assert_eq!(h("F5", true, false).vk(), Some(0x74));
        assert_eq!(h("Digit3", true, false).label(), "Ctrl+3");
        assert!(!h("KeyA", false, true).is_valid(), "Shift alone is not enough");
        assert!(!h("NumpadEnter", true, false).is_valid(), "unsupported key");
    }
}
