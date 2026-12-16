use sideeye_core::ShieldReason;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayStatus {
    Watching,
    Shielded,
    Intruder,
    Paused,
    NoCamera,
}

impl TrayStatus {
    pub fn from_state(enabled: bool, camera_unavailable: bool, reason: ShieldReason) -> Self {
        if !enabled {
            Self::Paused
        } else if camera_unavailable {
            Self::NoCamera
        } else {
            match reason {
                ShieldReason::None => Self::Watching,
                ShieldReason::Intruder => Self::Intruder,
                ShieldReason::LookingAway | ShieldReason::Absent => Self::Shielded,
            }
        }
    }

    pub fn tooltip(self) -> &'static str {
        match self {
            Self::Watching => "SideEye — Watching",
            Self::Shielded => "SideEye — Shield Active",
            Self::Intruder => "SideEye — Side Eye Detected",
            Self::Paused => "SideEye — Paused",
            Self::NoCamera => "SideEye — Camera Unavailable",
        }
    }
}

pub enum TrayAction {
    TogglePopover,
    ToggleEnabled,
    ToggleAuthorizedFaces(bool),
    Recenter,
    Quit,
}

pub struct TrayController {
    tray: TrayIcon,
    current_status: TrayStatus,
    item_toggle: MenuItem,
    item_recenter: MenuItem,
    item_auth: CheckMenuItem,
    id_toggle: MenuId,
    id_recenter: MenuId,
    id_auth: MenuId,
    id_quit: MenuId,
}

impl TrayController {
    pub fn new(
        initial: TrayStatus,
        initial_auth_only: bool,
        pause_hotkey: &str,
        recenter_hotkey: &str,
        unlock_hotkey: &str,
    ) -> Result<Self, String> {
        let menu = Menu::new();
        let item_toggle = MenuItem::new(format!("Pause / Resume ({pause_hotkey})"), true, None);
        let item_recenter = MenuItem::new(format!("Recenter ({recenter_hotkey})"), true, None);
        let item_auth = CheckMenuItem::new(
            format!("Authorized Faces Only ({unlock_hotkey} off)"),
            true,
            initial_auth_only,
            None,
        );
        let item_quit = MenuItem::new("Quit SideEye", true, None);

        let id_toggle = item_toggle.id().clone();
        let id_recenter = item_recenter.id().clone();
        let id_auth = item_auth.id().clone();
        let id_quit = item_quit.id().clone();

        let _ = menu.append(&item_toggle);
        let _ = menu.append(&item_recenter);
        let _ = menu.append(&item_auth);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_quit);

        let icon = build_tray_icon(initial)?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_icon(icon)
            .with_tooltip(initial.tooltip())
            .build()
            .map_err(|e| format!("TrayIconBuilder failed: {e}"))?;
        tray.set_show_menu_on_left_click(false);

        Ok(Self {
            tray,
            current_status: initial,
            item_toggle,
            item_recenter,
            item_auth,
            id_toggle,
            id_recenter,
            id_auth,
            id_quit,
        })
    }

    pub fn set_hotkey_labels(&self, pause_hotkey: &str, recenter_hotkey: &str, unlock_hotkey: &str) {
        self.item_toggle
            .set_text(format!("Pause / Resume ({pause_hotkey})"));
        self.item_recenter
            .set_text(format!("Recenter ({recenter_hotkey})"));
        self.item_auth
            .set_text(format!("Authorized Faces Only ({unlock_hotkey} off)"));
    }

    pub fn set_authorized_faces_checked(&self, checked: bool) {
        self.item_auth.set_checked(checked);
    }

    pub fn set_status(&mut self, status: TrayStatus) {
        if self.current_status == status {
            return;
        }
        self.current_status = status;
        if let Ok(icon) = build_tray_icon(status) {
            let _ = self.tray.set_icon(Some(icon));
        }
        let _ = self.tray.set_tooltip(Some(status.tooltip()));
    }

    pub fn poll_actions(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                actions.push(TrayAction::TogglePopover);
            }
        }
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == self.id_toggle {
                actions.push(TrayAction::ToggleEnabled);
            } else if event.id == self.id_recenter {
                actions.push(TrayAction::Recenter);
            } else if event.id == self.id_auth {
                actions.push(TrayAction::ToggleAuthorizedFaces(self.item_auth.is_checked()));
            } else if event.id == self.id_quit {
                actions.push(TrayAction::Quit);
            }
        }
        actions
    }
}

const BRAND_64_RGBA: &[u8] = include_bytes!("../../assets/brand_64.rgba");

fn blend_rgba(dst: &mut [u8], sr: u8, sg: u8, sb: u8, sa: f32) {
    let sa = sa.clamp(0.0, 1.0);
    let da = dst[3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-4 {
        return;
    }
    let inv = 1.0 - sa;
    dst[0] = ((sr as f32 * sa + dst[0] as f32 * da * inv) / out_a)
        .round()
        .clamp(0.0, 255.0) as u8;
    dst[1] = ((sg as f32 * sa + dst[1] as f32 * da * inv) / out_a)
        .round()
        .clamp(0.0, 255.0) as u8;
    dst[2] = ((sb as f32 * sa + dst[2] as f32 * da * inv) / out_a)
        .round()
        .clamp(0.0, 255.0) as u8;
    dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

fn build_tray_icon(status: TrayStatus) -> Result<Icon, String> {
    const SRC_SIZE: usize = 64;
    const SIZE: usize = 32;
    debug_assert_eq!(BRAND_64_RGBA.len(), SRC_SIZE * SRC_SIZE * 4);
    let mut rgba = vec![0u8; SIZE * SIZE * 4];

    let (opacity, dot_color) = match status {
        TrayStatus::Watching => (1.0f32, [52u8, 211, 128]),
        TrayStatus::Shielded => (1.0f32, [255u8, 190, 0]),
        TrayStatus::Intruder => (1.0f32, [255u8, 69, 58]),
        TrayStatus::Paused => (0.55f32, [142u8, 142, 150]),
        TrayStatus::NoCamera => (0.70f32, [255u8, 149, 0]),
    };

    // 2x2 area average from the 64x64 brand icon for crisp 32x32 taskbar tray rendering.
    for y in 0..SIZE {
        for x in 0..SIZE {
            let mut sum_r = 0.0f32;
            let mut sum_g = 0.0f32;
            let mut sum_b = 0.0f32;
            let mut sum_a = 0.0f32;
            for sy in 0..2 {
                for sx in 0..2 {
                    let sidx = ((y * 2 + sy) * SRC_SIZE + (x * 2 + sx)) * 4;
                    let a = BRAND_64_RGBA[sidx + 3] as f32 / 255.0;
                    sum_r += BRAND_64_RGBA[sidx] as f32 * a;
                    sum_g += BRAND_64_RGBA[sidx + 1] as f32 * a;
                    sum_b += BRAND_64_RGBA[sidx + 2] as f32 * a;
                    sum_a += a;
                }
            }
            let dst_idx = (y * SIZE + x) * 4;
            let avg_a = (sum_a * 0.25) * opacity;
            if sum_a > 0.01 {
                rgba[dst_idx] = (sum_r / sum_a).round().clamp(0.0, 255.0) as u8;
                rgba[dst_idx + 1] = (sum_g / sum_a).round().clamp(0.0, 255.0) as u8;
                rgba[dst_idx + 2] = (sum_b / sum_a).round().clamp(0.0, 255.0) as u8;
                rgba[dst_idx + 3] = (avg_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    // Crisp status badge dot in bottom-right corner.
    let cx = 25.5f32;
    let cy = 25.5f32;
    for y in 18..SIZE {
        for x in 18..SIZE {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let d = (dx * dx + dy * dy).sqrt();
            let dst_idx = (y * SIZE + x) * 4;
            if d < 5.6 {
                let border_a = (5.6 - d).clamp(0.0, 1.0);
                blend_rgba(&mut rgba[dst_idx..dst_idx + 4], 22, 22, 25, border_a);
            }
            if d < 4.2 {
                let dot_a = (4.2 - d).clamp(0.0, 1.0);
                blend_rgba(
                    &mut rgba[dst_idx..dst_idx + 4],
                    dot_color[0],
                    dot_color[1],
                    dot_color[2],
                    dot_a,
                );
            }
        }
    }

    Icon::from_rgba(rgba, SIZE as u32, SIZE as u32)
        .map_err(|e| format!("Icon::from_rgba failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_tray_icons_for_all_statuses() {
        assert_eq!(BRAND_64_RGBA.len(), 64 * 64 * 4);
        for status in [
            TrayStatus::Watching,
            TrayStatus::Shielded,
            TrayStatus::Intruder,
            TrayStatus::Paused,
            TrayStatus::NoCamera,
        ] {
            assert!(build_tray_icon(status).is_ok());
        }
    }
}
