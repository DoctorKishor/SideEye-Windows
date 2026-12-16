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

fn build_tray_icon(status: TrayStatus) -> Result<Icon, String> {
    const SIZE: usize = 32;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];

    let (fg, accent, slashed) = match status {
        TrayStatus::Watching => ([245u8, 245, 247], [52u8, 199, 89], false),
        TrayStatus::Shielded => ([255u8, 204, 0], [255u8, 149, 0], false),
        TrayStatus::Intruder => ([255u8, 69, 58], [255u8, 59, 48], false),
        TrayStatus::Paused => ([150u8, 150, 158], [120u8, 120, 128], true),
        TrayStatus::NoCamera => ([255u8, 149, 0], [180u8, 100, 30], true),
    };

    for y in 0..SIZE {
        for x in 0..SIZE {
            let fx = (x as f32 + 0.5) / SIZE as f32 * 2.0 - 1.0;
            let fy = (y as f32 + 0.5) / SIZE as f32 * 2.0 - 1.0;

            let upper = ((fx * fx + (fy + 0.55) * (fy + 0.55)).sqrt() - 1.02).abs();
            let lower = ((fx * fx + (fy - 0.55) * (fy - 0.55)).sqrt() - 1.02).abs();
            let inside_eye = (fx * fx + (fy + 0.55) * (fy + 0.55)).sqrt() < 1.02
                && (fx * fx + (fy - 0.55) * (fy - 0.55)).sqrt() < 1.02;

            let mut alpha = 0.0f32;
            let mut color = fg;

            if fx.abs() < 0.86 {
                let d_outline = upper.min(lower);
                if inside_eye || d_outline < 0.10 {
                    let outline_a = (1.0 - (d_outline / 0.11).clamp(0.0, 1.0)).powf(0.8);
                    alpha = alpha.max(outline_a);
                }
            }

            let r_pupil = (fx * fx + fy * fy).sqrt();
            if inside_eye && r_pupil < 0.34 {
                let p_a = ((0.34 - r_pupil) / 0.08).clamp(0.0, 1.0);
                if p_a > alpha {
                    alpha = p_a;
                }
                color = if r_pupil < 0.16 { accent } else { fg };
            }

            if slashed {
                let d_slash = ((fx + fy) * std::f32::consts::FRAC_1_SQRT_2).abs();
                if (fx * fx + fy * fy).sqrt() < 0.92 && d_slash < 0.095 {
                    let s_a = ((0.095 - d_slash) / 0.04).clamp(0.0, 1.0);
                    if s_a > alpha {
                        alpha = s_a;
                        color = fg;
                    }
                }
            }

            if alpha > 0.01 {
                let idx = (y * SIZE + x) * 4;
                rgba[idx] = color[0];
                rgba[idx + 1] = color[1];
                rgba[idx + 2] = color[2];
                rgba[idx + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    Icon::from_rgba(rgba, SIZE as u32, SIZE as u32)
        .map_err(|e| format!("Icon::from_rgba failed: {e}"))
}
