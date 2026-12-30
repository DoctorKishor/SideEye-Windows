use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sideeye_core::{HeadPose, ShieldConfig};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeMode {
    Light,
    Dark,
    #[default]
    System,
}

/// Reads Windows Personalization `AppsUseLightTheme` (`0` = Dark, non-zero/missing = Light).
pub fn system_uses_light_theme() -> bool {
    const PERSONALIZE_SUBKEY: &str =
        "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
    let subkey = to_wide(PERSONALIZE_SUBKEY);
    let value_name = to_wide("AppsUseLightTheme");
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
            return true;
        }
        let mut data: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        let res = RegQueryValueExW(
            key,
            PCWSTR(value_name.as_ptr()),
            None,
            None,
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut size),
        );
        let _ = RegCloseKey(key);
        if res.is_ok() {
            data != 0
        } else {
            true
        }
    }
}

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE_NAME: &str = "SideEye";

pub const MOD_FLAG_ALT: u32 = 0x1;
pub const MOD_FLAG_CTRL: u32 = 0x2;
pub const MOD_FLAG_SHIFT: u32 = 0x4;
pub const MOD_FLAG_WIN: u32 = 0x8;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HotkeyBinding {
    pub modifiers: u32,
    pub vk: u32,
    pub label: String,
}

impl HotkeyBinding {
    pub fn from_combo(modifiers: u32, vk: u32) -> Self {
        Self {
            modifiers,
            vk,
            label: format_hotkey_label(modifiers, vk),
        }
    }

    pub fn default_recenter() -> Self {
        Self::from_combo(MOD_FLAG_CTRL | MOD_FLAG_ALT, b'C' as u32)
    }

    pub fn default_pause() -> Self {
        Self::from_combo(MOD_FLAG_CTRL | MOD_FLAG_ALT, b'S' as u32)
    }

    pub fn default_unlock() -> Self {
        Self::from_combo(MOD_FLAG_CTRL | MOD_FLAG_ALT, b'U' as u32)
    }
}

pub fn format_hotkey_label(modifiers: u32, vk: u32) -> String {
    let mut parts: Vec<String> = Vec::new();
    if (modifiers & MOD_FLAG_CTRL) != 0 {
        parts.push("Ctrl".to_string());
    }
    if (modifiers & MOD_FLAG_ALT) != 0 {
        parts.push("Alt".to_string());
    }
    if (modifiers & MOD_FLAG_SHIFT) != 0 {
        parts.push("Shift".to_string());
    }
    if (modifiers & MOD_FLAG_WIN) != 0 {
        parts.push("Win".to_string());
    }
    parts.push(vk_key_label(vk));
    parts.join("+")
}

pub fn vk_key_label(vk: u32) -> String {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => ((vk as u8) as char).to_string(),
        0x70..=0x7B => format!("F{}", vk - 0x6F),
        0x20 => "Space".to_string(),
        0x0D => "Enter".to_string(),
        0x09 => "Tab".to_string(),
        0x08 => "Backspace".to_string(),
        0x2D => "Insert".to_string(),
        0x2E => "Delete".to_string(),
        0x24 => "Home".to_string(),
        0x23 => "End".to_string(),
        0x21 => "PgUp".to_string(),
        0x22 => "PgDn".to_string(),
        0x25 => "Left".to_string(),
        0x26 => "Up".to_string(),
        0x27 => "Right".to_string(),
        0x28 => "Down".to_string(),
        0xBA => ";".to_string(),
        0xBB => "=".to_string(),
        0xBC => ",".to_string(),
        0xBD => "-".to_string(),
        0xBE => ".".to_string(),
        0xBF => "/".to_string(),
        0xC0 => "`".to_string(),
        0xDB => "[".to_string(),
        0xDC => "\\".to_string(),
        0xDD => "]".to_string(),
        0xDE => "'".to_string(),
        _ => format!("Key(0x{vk:02X})"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerProfile {
    AcRealtime,
    BatterySaver,
}

pub fn detect_power_profile() -> PowerProfile {
    let mut status = SYSTEM_POWER_STATUS::default();
    unsafe {
        if GetSystemPowerStatus(&mut status).is_ok() && status.ACLineStatus == 0 {
            return PowerProfile::BatterySaver;
        }
    }
    PowerProfile::AcRealtime
}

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
    /// Keep SideEye settings window unblurred and excluded from blur capture while open.
    pub keep_window_clear: bool,
    /// Automatically switch to lower CPU/camera cadences when running unplugged on battery.
    pub auto_battery_saver: bool,
    /// Hide to the system tray instead of exiting when clicking the window's Close (`X`) button.
    pub keep_in_tray_on_close: bool,
    /// App appearance theme (`Light`, `Dark`, or follow Windows `System`).
    pub theme_mode: ThemeMode,
    /// Silently check GitHub Releases for newer versions when SideEye opens.
    pub auto_check_updates: bool,
    /// Only allow faces matching an enrolled profile in `authorized_faces.json`.
    pub authorized_faces_only: bool,
    /// Cosine similarity threshold (`0.30..=0.65`) for authorized face matching.
    pub face_similarity_threshold: f32,
    /// Smallest extra face area fraction that counts as an intruder (`0.005..=0.050`).
    pub intruder_min_area: f64,
    /// Maximum |yaw| / |pitch| degrees for a secondary face to count as looking (`15.0..=65.0`).
    pub intruder_max_gaze_deg: f64,
    /// Continuous presence required before confirming an intruder (`0.1..=2.5` seconds).
    pub intruder_confirm_secs: f64,
    /// Custom global hotkeys.
    pub hotkey_recenter: HotkeyBinding,
    pub hotkey_pause: HotkeyBinding,
    pub hotkey_unlock: HotkeyBinding,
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
            keep_window_clear: true,
            auto_battery_saver: true,
            keep_in_tray_on_close: true,
            theme_mode: ThemeMode::System,
            auto_check_updates: true,
            authorized_faces_only: false,
            face_similarity_threshold: 0.36,
            intruder_min_area: 0.018,
            intruder_max_gaze_deg: 32.0,
            intruder_confirm_secs: 0.8,
            hotkey_recenter: HotkeyBinding::default_recenter(),
            hotkey_pause: HotkeyBinding::default_pause(),
            hotkey_unlock: HotkeyBinding::default_unlock(),
            saved_center: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EnrolledFace {
    pub id: u64,
    pub label: String,
    pub embedding: Vec<f32>,
    #[serde(default)]
    pub extra_embeddings: Vec<Vec<f32>>,
}

pub fn authorized_faces_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("SideEye").join("authorized_faces.json")
}

pub fn load_enrolled_faces() -> Vec<EnrolledFace> {
    load_enrolled_from_path(&authorized_faces_path())
}

pub fn save_enrolled_faces(faces: &[EnrolledFace]) {
    save_enrolled_to_path(&authorized_faces_path(), faces);
}

pub fn load_enrolled_from_path(path: &Path) -> Vec<EnrolledFace> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut faces: Vec<EnrolledFace> = serde_json::from_str(&raw).unwrap_or_default();
    faces.retain(|f| !f.embedding.is_empty());
    faces
}

pub fn save_enrolled_to_path(path: &Path, faces: &[EnrolledFace]) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(faces) {
        let _ = fs::write(path, json);
    }
}

pub fn next_face_id(faces: &[EnrolledFace]) -> u64 {
    faces.iter().map(|f| f.id).max().unwrap_or(0) + 1
}

pub fn next_face_label(faces: &[EnrolledFace]) -> String {
    let mut idx = 1usize;
    loop {
        let candidate = format!("Face {idx}");
        if !faces.iter().any(|f| f.label == candidate) {
            return candidate;
        }
        idx += 1;
    }
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    a.iter().zip(b.iter()).map(|(&x, &y)| x * y).sum()
}

pub fn best_face_match<'a>(
    embedding: &[f32],
    profiles: &'a [EnrolledFace],
) -> Option<(&'a EnrolledFace, f32)> {
    profiles
        .iter()
        .map(|p| {
            let mut best = cosine_similarity(embedding, &p.embedding);
            for extra in &p.extra_embeddings {
                best = best.max(cosine_similarity(embedding, extra));
            }
            (p, best)
        })
        .max_by(|(_, sa), (_, sb)| sa.total_cmp(sb))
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
        let mut s: Self = serde_json::from_str(&raw).unwrap_or_default();
        s.intruder_min_area = s.intruder_min_area.clamp(0.005, 0.050);
        s.intruder_max_gaze_deg = s.intruder_max_gaze_deg.clamp(15.0, 65.0);
        s.intruder_confirm_secs = s.intruder_confirm_secs.clamp(0.1, 2.5);
        s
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
        self.engine_config_for_power(PowerProfile::AcRealtime)
    }

    pub fn engine_config_for_power(&self, power: PowerProfile) -> ShieldConfig {
        let mut cfg = ShieldConfig::default();
        cfg.look_away_enabled = self.look_away_enabled;
        cfg.absent_enabled = self.absent_enabled;
        cfg.intruder_enabled = self.intruder_enabled;
        cfg.intruder_min_area = self.intruder_min_area;
        cfg.intruder_max_gaze_deg = self.intruder_max_gaze_deg;
        cfg.intruder_confirm = self.intruder_confirm_secs;
        cfg.directional_enabled = self.directional_blur;
        cfg.comfort_zone = self.comfort_zone;
        cfg.full_angle = self.comfort_zone + self.fade_distance;
        match power {
            PowerProfile::AcRealtime => {
                cfg.smoothing_min_cutoff = 2.6;
                cfg.smoothing_beta = 0.20;
            }
            PowerProfile::BatterySaver => {
                cfg.smoothing_min_cutoff = 1.8;
                cfg.smoothing_beta = 0.08;
            }
        }
        cfg
    }

    pub fn saved_head_pose(&self) -> Option<HeadPose> {
        self.saved_center.clone().map(Into::into)
    }

    pub fn set_saved_head_pose(&mut self, pose: Option<HeadPose>) {
        self.saved_center = pose.map(Into::into);
    }

    /// Returns true when camera capture should remain active: either a detection trigger
    /// is enabled or the settings window is visible for live camera preview.
    pub fn needs_camera(&self, popover_visible: bool) -> bool {
        self.enabled
            && (popover_visible
                || self.look_away_enabled
                || self.absent_enabled
                || self.intruder_enabled
                || self.authorized_faces_only)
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
        assert!(s.keep_in_tray_on_close);
        assert_eq!(s.theme_mode, ThemeMode::System);
        let mut dark = s.clone();
        dark.theme_mode = ThemeMode::Dark;
        let json = serde_json::to_string(&dark).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.theme_mode, ThemeMode::Dark);
        assert!(!s.authorized_faces_only);
        assert_eq!(s.face_similarity_threshold, 0.36);
        assert_eq!(s.intruder_min_area, 0.018);
        assert_eq!(s.intruder_max_gaze_deg, 32.0);
        assert_eq!(s.intruder_confirm_secs, 0.8);
        assert!(!s.start_with_windows);
        assert!(s.auto_check_updates);
        assert_eq!(s.hotkey_recenter.label, "Ctrl+Alt+C");
        assert_eq!(s.hotkey_pause.label, "Ctrl+Alt+S");
        assert_eq!(s.hotkey_unlock.label, "Ctrl+Alt+U");
        assert!(s.saved_center.is_none());
        let cfg = s.engine_config();
        assert_eq!(cfg.full_angle, 50.0);
        assert_eq!(cfg.intruder_min_area, 0.018);
        assert_eq!(cfg.intruder_max_gaze_deg, 32.0);
        assert_eq!(cfg.intruder_confirm, 0.8);
    }

    #[test]
    fn enrolled_faces_round_trip_and_best_match() {
        let dir = std::env::temp_dir().join(format!(
            "sideeye_enrolled_test_{}",
            std::process::id()
        ));
        let path = dir.join("authorized_faces.json");
        let _ = fs::remove_dir_all(&dir);

        let profiles = vec![
            EnrolledFace {
                id: 1,
                label: "Face 1".to_string(),
                embedding: vec![1.0, 0.0, 0.0],
                extra_embeddings: vec![vec![0.0, 0.0, 1.0]],
            },
            EnrolledFace {
                id: 2,
                label: "Face 2".to_string(),
                embedding: vec![0.0, 1.0, 0.0],
                extra_embeddings: vec![],
            },
        ];
        save_enrolled_to_path(&path, &profiles);
        let loaded = load_enrolled_from_path(&path);
        assert_eq!(loaded, profiles);
        assert_eq!(next_face_id(&loaded), 3);
        assert_eq!(next_face_label(&loaded), "Face 3");

        let query = vec![0.1, 0.99, 0.0];
        let (matched, score) = best_face_match(&query, &loaded).unwrap();
        assert_eq!(matched.label, "Face 2");
        assert!(score > 0.98);

        // Multi-angle match hits `extra_embeddings` even when front centroid is perpendicular.
        let side_query = vec![0.05, 0.0, 0.998];
        let (side_matched, side_score) = best_face_match(&side_query, &loaded).unwrap();
        assert_eq!(side_matched.label, "Face 1");
        assert!(side_score > 0.98);

        // Legacy JSON without `extra_embeddings` deserializes cleanly.
        let legacy_json = r#"[{"id":7,"label":"Legacy","embedding":[1.0,0.0,0.0]}]"#;
        fs::write(&path, legacy_json).unwrap();
        let legacy_loaded = load_enrolled_from_path(&path);
        assert_eq!(legacy_loaded.len(), 1);
        assert!(legacy_loaded[0].extra_embeddings.is_empty());
        assert!(Settings::default().keep_window_clear);

        let _ = fs::remove_dir_all(&dir);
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

    #[test]
    fn needs_camera_stops_when_all_triggers_off_and_popover_closed() {
        let mut s = Settings::default();
        s.look_away_enabled = false;
        s.absent_enabled = false;
        s.intruder_enabled = false;
        s.authorized_faces_only = false;
        assert!(!s.needs_camera(false));
        assert!(s.needs_camera(true));

        s.enabled = false;
        assert!(!s.needs_camera(true));
    }

    #[test]
    fn battery_saver_and_ac_realtime_tune_engine_configs() {
        let s = Settings::default();
        assert!(s.auto_battery_saver);

        let ac = s.engine_config_for_power(PowerProfile::AcRealtime);
        assert_eq!(ac.smoothing_min_cutoff, 2.6);
        assert_eq!(ac.smoothing_beta, 0.20);

        let bat = s.engine_config_for_power(PowerProfile::BatterySaver);
        assert_eq!(bat.smoothing_min_cutoff, 1.8);
        assert_eq!(bat.smoothing_beta, 0.08);
    }
}
