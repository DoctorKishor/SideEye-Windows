use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sideeye_core::{HeadPose, ShieldConfig};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE_NAME: &str = "SideEye";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SavedCenter {
    pub yaw: f64,
    pub pitch: f64,
}

impl From<HeadPose> for SavedCenter {
    fn from(value: HeadPose) -> Self {
        Self {
            yaw: value.yaw,
            pitch: value.pitch,
        }
    }
}

impl From<SavedCenter> for HeadPose {
    fn from(value: SavedCenter) -> Self {
        Self::new(value.yaw, value.pitch)
    }
}

/// User-facing settings, persisted in `%LOCALAPPDATA%\SideEye\config.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    pub look_away_enabled: bool,
    pub absent_enabled: bool,
    pub intruder_enabled: bool,
    /// Blur sweeps in from the side opposite a head turn instead of fading the whole screen.
    pub directional_blur: bool,
    /// Degrees of free head movement.
    pub comfort_zone: f64,
    /// Degrees past the comfort zone over which the blur fades in.
    pub fade_distance: f64,
    /// Blur radius in pixels/points at full shield.
    pub blur_strength: f64,
    /// Shield every active display instead of only the primary monitor.
    pub multi_monitor: bool,
    /// Launch SideEye automatically on Windows sign-in.
    pub start_with_windows: bool,
    /// Manual recenter pose saved across launches.
    pub saved_center: Option<SavedCenter>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            look_away_enabled: true,
            absent_enabled: true,
            intruder_enabled: true,
            directional_blur: true,
            comfort_zone: 15.0,
            fade_distance: 35.0,
            blur_strength: 48.0,
            multi_monitor: true,
            start_with_windows: false,
            saved_center: None,
        }
    }
}

impl Settings {
    pub fn config_path() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("SideEye").join("config.json")
    }

    pub fn load() -> Self {
        let mut s = Self::load_from_path(&Self::config_path());
        s.start_with_windows = is_autostart_enabled();
        s
    }

    pub fn save(&self) {
        self.save_to_path(&Self::config_path());
    }

    pub fn load_from_path(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save_to_path(&self, path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }

    pub fn engine_config(&self) -> ShieldConfig {
        let mut cfg = ShieldConfig::default();
        cfg.look_away_enabled = self.look_away_enabled;
        cfg.absent_enabled = self.absent_enabled;
        cfg.intruder_enabled = self.intruder_enabled;
        cfg.directional_enabled = self.directional_blur;
        cfg.comfort_zone = self.comfort_zone;
        cfg.full_angle = self.comfort_zone + self.fade_distance;
        cfg
    }

    pub fn saved_head_pose(&self) -> Option<HeadPose> {
        self.saved_center.clone().map(Into::into)
    }

    pub fn set_saved_head_pose(&mut self, pose: Option<HeadPose>) {
        self.saved_center = pose.map(Into::into);
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_autostart_enabled() -> bool {
    let subkey = to_wide(RUN_SUBKEY);
    let value_name = to_wide(RUN_VALUE_NAME);
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_QUERY_VALUE,
            &mut key,
        )
        .is_err()
        {
            return false;
        }
        let mut val_type = 0u32;
        let mut size = 0u32;
        let exists = RegQueryValueExW(
            key,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut val_type as *mut u32 as *mut _),
            None,
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(key);
        exists
    }
}

pub fn sync_autostart(enabled: bool) -> bool {
    let subkey = to_wide(RUN_SUBKEY);
    let value_name = to_wide(RUN_VALUE_NAME);
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_SET_VALUE,
            &mut key,
        )
        .is_err()
        {
            return false;
        }
        let ok = if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let quoted = format!("\"{}\"", exe.display());
                let wide = to_wide(&quoted);
                let bytes = std::slice::from_raw_parts(
                    wide.as_ptr() as *const u8,
                    wide.len() * std::mem::size_of::<u16>(),
                );
                RegSetValueExW(
                    key,
                    PCWSTR(value_name.as_ptr()),
                    Some(0),
                    REG_SZ,
                    Some(bytes),
                )
                .is_ok()
            } else {
                false
            }
        } else {
            let _ = RegDeleteValueW(key, PCWSTR(value_name.as_ptr()));
            true
        };
        let _ = RegCloseKey(key);
        let _ = PWSTR::null();
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_defaults_match_reference() {
        let s = Settings::default();
        assert!(s.enabled);
        assert!(s.look_away_enabled);
        assert!(s.absent_enabled);
        assert!(s.intruder_enabled);
        assert!(s.directional_blur);
        assert_eq!(s.comfort_zone, 15.0);
        assert_eq!(s.fade_distance, 35.0);
        assert_eq!(s.blur_strength, 48.0);
        assert!(s.multi_monitor);
        assert!(!s.start_with_windows);
        assert!(s.saved_center.is_none());
        assert_eq!(s.engine_config().full_angle, 50.0);
    }

    #[test]
    fn settings_json_round_trip_preserves_saved_center() {
        let dir = std::env::temp_dir().join(format!(
            "sideeye_settings_test_{}",
            std::process::id()
        ));
        let path = dir.join("config.json");
        let _ = fs::remove_dir_all(&dir);

        let mut s = Settings::default();
        s.comfort_zone = 20.0;
        s.fade_distance = 25.0;
        s.blur_strength = 64.0;
        s.multi_monitor = false;
        s.set_saved_head_pose(Some(HeadPose::new(-4.5, 2.25)));
        s.save_to_path(&path);

        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded, s);
        assert_eq!(loaded.saved_head_pose(), Some(HeadPose::new(-4.5, 2.25)));
        assert_eq!(loaded.engine_config().full_angle, 45.0);

        let _ = fs::remove_dir_all(&dir);
    }
}
