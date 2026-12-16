use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
};

pub const HOTKEY_PAUSE_ID: i32 = 1;
pub const HOTKEY_RECENTER_ID: i32 = 2;
pub const HOTKEY_UNLOCK_ID: i32 = 3;

/// Global hotkeys via Win32 `RegisterHotKey`:
/// - `Ctrl+Alt+S`: toggle pause/enable
/// - `Ctrl+Alt+C`: recenter head pose
/// - `Ctrl+Alt+U`: emergency unlock (disables `authorized_faces_only` & clears intruder hold)
pub struct HotKeys {
    hwnd: HWND,
    registered: Vec<i32>,
}

impl HotKeys {
    pub fn register_defaults(hwnd: HWND) -> Self {
        let mut keys = Self {
            hwnd,
            registered: Vec::new(),
        };
        let mods: HOT_KEY_MODIFIERS = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
        unsafe {
            if RegisterHotKey(Some(hwnd), HOTKEY_PAUSE_ID, mods, b'S' as u32).is_ok() {
                keys.registered.push(HOTKEY_PAUSE_ID);
            }
            if RegisterHotKey(Some(hwnd), HOTKEY_RECENTER_ID, mods, b'C' as u32).is_ok() {
                keys.registered.push(HOTKEY_RECENTER_ID);
            }
            if RegisterHotKey(Some(hwnd), HOTKEY_UNLOCK_ID, mods, b'U' as u32).is_ok() {
                keys.registered.push(HOTKEY_UNLOCK_ID);
            }
        }
        keys
    }
}

impl Drop for HotKeys {
    fn drop(&mut self) {
        unsafe {
            for &id in &self.registered {
                let _ = UnregisterHotKey(Some(self.hwnd), id);
            }
        }
    }
}
