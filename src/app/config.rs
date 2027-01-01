use crate::capture::{CaptureDelay, CaptureFormat, CaptureMediaMode, CaptureMode, ThemeMode};
use crate::record::default_recordings_dir;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Virtual key + Win32 modifier mask defaults: Alt+Shift+S (0x0001 | 0x0004, 'S' = 0x53).
pub const DEFAULT_HOTKEY_MODS: u32 = 0x0001 | 0x0004;
pub const DEFAULT_HOTKEY_VK: u32 = 0x53;
/// Kernel `RegisterHotKey` default labels (100% reliable even with elevated windows focused).
pub const KERNEL_SNIP_LABEL: &str = "Ctrl+Alt+S";
pub const KERNEL_FULLSCREEN_LABEL: &str = "Ctrl+Alt+F";
/// Primary global chord labels handled by the low-level keyboard hook.
pub const CHORD_SNIP_LABEL: &str = "Win+Alt";
pub const CHORD_FULLSCREEN_LABEL: &str = "Win+Alt+Space";

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AppConfig {
    pub hotkey_modifiers: u32,
    pub hotkey_vk: u32,
    pub default_mode: CaptureMode,
    pub default_media_mode: CaptureMediaMode,
    pub default_delay: CaptureDelay,
    pub theme: ThemeMode,
    pub auto_copy: bool,
    pub auto_save: bool,
    #[serde(default = "default_true")]
    pub open_editor_after_capture: bool,
    pub save_dir: PathBuf,
    #[serde(default = "default_recordings_dir")]
    pub recordings_dir: PathBuf,
    #[serde(default)]
    pub default_format: CaptureFormat,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            hotkey_modifiers: DEFAULT_HOTKEY_MODS,
            hotkey_vk: DEFAULT_HOTKEY_VK,
            default_mode: CaptureMode::Rectangle,
            default_media_mode: CaptureMediaMode::Camera,
            default_delay: CaptureDelay::Zero,
            theme: ThemeMode::System,
            auto_copy: true,
            auto_save: true,
            open_editor_after_capture: true,
            save_dir: default_screenshots_dir(),
            recordings_dir: default_recordings_dir(),
            default_format: CaptureFormat::Png,
        }
    }
}

pub fn default_config_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("RustSnip").join("config.json")
}

pub fn default_screenshots_dir() -> PathBuf {
    let base = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Pictures").join("Screenshots")
}

impl AppConfig {
    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str::<Self>(&raw).unwrap_or_default()
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(path, json)
    }

    pub fn load() -> Self {
        Self::load_from(&default_config_path())
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&default_config_path())
    }

    pub fn hotkey_label(&self) -> String {
        let mut parts = Vec::new();
        if (self.hotkey_modifiers & 0x0002) != 0 {
            parts.push("Ctrl".to_string());
        }
        if (self.hotkey_modifiers & 0x0001) != 0 {
            parts.push("Alt".to_string());
        }
        if (self.hotkey_modifiers & 0x0004) != 0 {
            parts.push("Shift".to_string());
        }
        if (self.hotkey_modifiers & 0x0008) != 0 {
            parts.push("Win".to_string());
        }
        let key = if (b'A'..=b'Z').contains(&(self.hotkey_vk as u8))
            || (b'0'..=b'9').contains(&(self.hotkey_vk as u8))
        {
            (self.hotkey_vk as u8 as char).to_string()
        } else {
            format!("VK_{:02X}", self.hotkey_vk)
        };
        parts.push(key);
        parts.join("+")
    }

    /// Exact shortcut summary shared by Settings and tray tooltips.
    pub fn chord_summary() -> String {
        format!(
            "Snip: {} or {} · Fullscreen: {} or {}",
            KERNEL_SNIP_LABEL,
            CHORD_SNIP_LABEL,
            KERNEL_FULLSCREEN_LABEL,
            CHORD_FULLSCREEN_LABEL
        )
    }

    /// Tray tooltip showing primary kernel and chord shortcuts (fits Win32 127-char limit).
    pub fn tray_tooltip(&self) -> String {
        format!(
            "RustSnip: Snip {} or {} · Full {} or {}",
            KERNEL_SNIP_LABEL,
            CHORD_SNIP_LABEL,
            KERNEL_FULLSCREEN_LABEL,
            CHORD_FULLSCREEN_LABEL
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trips_and_defaults_to_alt_shift_s() {
        let tmp = std::env::temp_dir().join(format!(
            "rustsnip_cfg_test_{}.json",
            std::process::id()
        ));
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.hotkey_label(), "Alt+Shift+S");
        assert!(cfg.auto_copy);

        cfg.default_mode = CaptureMode::Window;
        cfg.default_delay = CaptureDelay::Three;
        cfg.theme = ThemeMode::Dark;
        cfg.save_to(&tmp).expect("save config");

        let loaded = AppConfig::load_from(&tmp);
        assert_eq!(loaded, cfg);

        // Legacy JSON missing open_editor_after_capture & recordings_dir defaults safely.
        std::fs::write(&tmp, r#"{"auto_copy":false,"auto_save":true}"#).expect("write legacy");
        let legacy = AppConfig::load_from(&tmp);
        assert!(!legacy.auto_copy);
        assert!(legacy.open_editor_after_capture);
        assert_eq!(legacy.recordings_dir, default_recordings_dir());
        assert_eq!(legacy.default_format, CaptureFormat::Png);

        // Corrupt JSON gracefully falls back to defaults.
        std::fs::write(&tmp, "{not valid json").expect("write corrupt");
        assert_eq!(AppConfig::load_from(&tmp), AppConfig::default());

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn config_round_trips_editor_toggles_and_chord_labels() {
        let tmp = std::env::temp_dir().join(format!(
            "rustsnip_cfg_chord_test_{}.json",
            std::process::id()
        ));
        let mut cfg = AppConfig::default();
        assert!(cfg.auto_copy);
        assert!(cfg.open_editor_after_capture);
        assert_eq!(
            AppConfig::chord_summary(),
            "Snip: Ctrl+Alt+S or Win+Alt · Fullscreen: Ctrl+Alt+F or Win+Alt+Space"
        );
        let tip = cfg.tray_tooltip();
        assert!(tip.contains("Ctrl+Alt+S"));
        assert!(tip.contains("Win+Alt"));
        assert!(tip.contains("Ctrl+Alt+F"));
        assert!(tip.contains("Win+Alt+Space"));
        assert!(!tip.contains('\u{2014}'));
        assert!(tip.encode_utf16().count() < 128);

        cfg.auto_copy = false;
        cfg.open_editor_after_capture = false;
        cfg.save_to(&tmp).expect("save config");
        let loaded = AppConfig::load_from(&tmp);
        assert!(!loaded.auto_copy);
        assert!(!loaded.open_editor_after_capture);
        assert_eq!(loaded, cfg);

        let _ = std::fs::remove_file(&tmp);
    }
}
