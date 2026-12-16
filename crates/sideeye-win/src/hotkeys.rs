use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT,
};

use crate::settings::HotkeyBinding;

pub const HOTKEY_PAUSE_ID: i32 = 1;
pub const HOTKEY_RECENTER_ID: i32 = 2;
pub const HOTKEY_UNLOCK_ID: i32 = 3;

/// Global hotkeys via Win32 `RegisterHotKey` with configurable bindings.
pub struct HotKeys {
    hwnd: HWND,
    registered: Vec<i32>,
}

impl HotKeys {
    pub fn register(
        hwnd: HWND,
        pause: &HotkeyBinding,
        recenter: &HotkeyBinding,
        unlock: &HotkeyBinding,
    ) -> Self {
        let mut keys = Self {
            hwnd,
            registered: Vec::new(),
        };
        keys.reregister(pause, recenter, unlock);
        keys
    }

    pub fn unregister_all(&mut self) {
        unsafe {
            for id in self.registered.drain(..) {
                let _ = UnregisterHotKey(Some(self.hwnd), id);
            }
        }
    }

    pub fn reregister(
        &mut self,
        pause: &HotkeyBinding,
        recenter: &HotkeyBinding,
        unlock: &HotkeyBinding,
    ) {
        self.unregister_all();
        let bindings = [
            (HOTKEY_PAUSE_ID, pause),
            (HOTKEY_RECENTER_ID, recenter),
            (HOTKEY_UNLOCK_ID, unlock),
        ];
        unsafe {
            for (id, binding) in bindings {
                let mods = HOT_KEY_MODIFIERS(binding.modifiers) | MOD_NOREPEAT;
                if RegisterHotKey(Some(self.hwnd), id, mods, binding.vk).is_ok() {
                    self.registered.push(id);
                }
            }
        }
    }
}

impl Drop for HotKeys {
    fn drop(&mut self) {
        self.unregister_all();
    }
}
