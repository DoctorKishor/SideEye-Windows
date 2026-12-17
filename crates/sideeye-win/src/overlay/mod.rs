pub mod duplicator;
pub mod renderer;

use std::time::Instant;

use sideeye_core::{DesktopRect, MonitorSpan, ShieldReason, ShieldState, SweepDirection};
use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
const MONITORINFOF_PRIMARY: u32 = 1;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, IsWindowVisible, RegisterClassW,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNA, WDA_EXCLUDEFROMCAPTURE, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use duplicator::MonitorDuplicator;
use renderer::OverlayRenderer;

#[derive(Debug, Clone, Copy)]
struct MonitorInfo {
    hmonitor: HMONITOR,
    rect: RECT,
    is_primary: bool,
    dpi_scale: f32,
}

struct MonitorSurface {
    hwnd: HWND,
    rect: RECT,
    duplicator: MonitorDuplicator,
    renderer: OverlayRenderer,
    visible: bool,
}

impl Drop for MonitorSurface {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

pub struct ShieldOverlayController {
    pub max_radius: f64,
    pub multi_monitor: bool,
    state: ShieldState,
    surfaces: Vec<MonitorSurface>,
    desktop_union: DesktopRect,
    primary_rect: DesktopRect,
    monitor_span: MonitorSpan,
    excluded_window: Option<HWND>,
    last_tick: Instant,
    class_registered: bool,
}

impl ShieldOverlayController {
    pub fn new(max_radius: f64, multi_monitor: bool) -> Self {
        Self {
            max_radius,
            multi_monitor,
            state: ShieldState::new(),
            surfaces: Vec::new(),
            desktop_union: DesktopRect::new(0.0, 0.0, 0.0, 0.0),
            primary_rect: DesktopRect::new(0.0, 0.0, 0.0, 0.0),
            monitor_span: MonitorSpan::default(),
            excluded_window: None,
            last_tick: Instant::now(),
            class_registered: false,
        }
    }

    pub fn excluded_window(&self) -> Option<HWND> {
        self.excluded_window
    }

    pub fn set_excluded_window(&mut self, hwnd: Option<HWND>) {
        if self.excluded_window != hwnd {
            self.excluded_window = hwnd;
            if !self.is_clear() {
                self.apply();
            }
        }
    }

    pub fn monitor_span(&self) -> MonitorSpan {
        self.monitor_span
    }

    pub fn hiddenness(&self) -> f64 {
        self.state.hiddenness()
    }

    pub fn target_hiddenness(&self) -> f64 {
        self.state.target_hiddenness()
    }

    pub fn is_animating(&self) -> bool {
        self.state.is_animating()
    }

    pub fn is_clear(&self) -> bool {
        self.state.target_hiddenness() <= 0.0
            && !self.state.is_animating()
            && self.state.hiddenness() < 0.004
    }

    pub fn set_multi_monitor(&mut self, enabled: bool) {
        if self.multi_monitor != enabled {
            self.multi_monitor = enabled;
            self.rebuild_monitors();
        }
    }

    pub fn set_target(
        &mut self,
        level: f64,
        reason: ShieldReason,
        sweep_toward: Option<SweepDirection>,
    ) {
        let was_animating = self.state.is_animating();
        self.state.set_target(level, reason, sweep_toward);
        if !was_animating && self.state.is_animating() {
            self.last_tick = Instant::now();
        }
        self.apply();
    }

    pub fn clear(&mut self) {
        self.state.clear();
        self.apply();
    }

    pub fn tick(&mut self) {
        if self.is_clear() {
            return;
        }
        if self.state.is_animating() {
            let now = Instant::now();
            let dt = (now - self.last_tick).as_secs_f64().min(0.1);
            self.last_tick = now;
            self.state.tick(dt);
        }
        self.apply();
    }

    pub fn rebuild_monitors(&mut self) {
        self.surfaces.clear();
        let monitors = enumerate_monitors(self.multi_monitor);
        let raw_rects: Vec<(RECT, bool)> = monitors
            .iter()
            .map(|m| (m.rect, m.is_primary))
            .collect();
        let (union, primary_rect, span) = compute_desktop_layout(&raw_rects);
        self.desktop_union = union;
        self.primary_rect = primary_rect;
        self.monitor_span = span;

        if !self.class_registered {
            register_overlay_class();
            self.class_registered = true;
        }
        for (idx, mon) in monitors.into_iter().enumerate() {
            let shows_badge = mon.is_primary || idx == 0;
            if let Ok(surface) = create_monitor_surface(mon, shows_badge) {
                self.surfaces.push(surface);
            }
        }
        if self.state.hiddenness() > 0.0 {
            self.apply();
        }
    }

    fn apply(&mut self) {
        if self.is_clear() {
            for s in &mut self.surfaces {
                if s.visible {
                    unsafe {
                        let _ = ShowWindow(s.hwnd, SW_HIDE);
                    }
                    s.duplicator.release_duplication();
                    s.visible = false;
                }
            }
            return;
        }

        if self.surfaces.is_empty() {
            self.rebuild_monitors();
        }

        let sweeping = self.state.is_sweeping();
        let pw = self.primary_rect.width();
        let ph = self.primary_rect.height();
        let excluded_visible = self
            .excluded_window
            .is_some_and(|h| unsafe { IsWindowVisible(h).as_bool() });
        let insert_after = resolve_overlay_insert_after(self.excluded_window, excluded_visible);
        if excluded_visible {
            if let Some(ex_hwnd) = self.excluded_window {
                unsafe {
                    let _ = SetWindowPos(
                        ex_hwnd,
                        Some(HWND_TOPMOST),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
            }
        }

        for s in &mut self.surfaces {
            let mon_rect = DesktopRect::new(
                s.rect.left as f64,
                s.rect.top as f64,
                s.rect.right as f64,
                s.rect.bottom as f64,
            );
            let mon_w = mon_rect.width().max(1.0);
            let mon_h = mon_rect.height().max(1.0);

            let (mask_geom, max_m, center_m) = if sweeping {
                let geom = self.state.front_mask_geometry_for_monitor(
                    self.desktop_union,
                    mon_rect,
                    pw,
                    ph,
                );
                let (_min_m, max_m, center_m) =
                    self.state.monitor_mask_range(geom, mon_w, mon_h);
                (geom, max_m, center_m)
            } else {
                let geom = self.state.front_mask_geometry(mon_w, mon_h);
                (geom, self.state.hiddenness(), self.state.hiddenness())
            };

            if sweeping && max_m * self.state.strength() < 0.004 {
                if s.visible {
                    unsafe {
                        let _ = ShowWindow(s.hwnd, SW_HIDE);
                    }
                    s.duplicator.release_duplication();
                    s.visible = false;
                }
                continue;
            }

            if !s.visible {
                unsafe {
                    let _ = ShowWindow(s.hwnd, SW_SHOWNA);
                    let _ = SetWindowPos(
                        s.hwnd,
                        Some(insert_after),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
                s.visible = true;
            } else if excluded_visible {
                unsafe {
                    let _ = SetWindowPos(
                        s.hwnd,
                        Some(insert_after),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
            }
            s.duplicator.acquire_latest();
            let badge_hidden = if sweeping {
                center_m
            } else {
                self.state.hiddenness()
            };
            let force_badge = sweeping && center_m >= 0.80;
            s.renderer.render_with_mask(
                s.duplicator.desktop_srv(),
                &self.state,
                self.max_radius,
                mask_geom,
                badge_hidden,
                force_badge,
            );
        }
    }
}

pub(crate) fn resolve_overlay_insert_after(
    excluded: Option<HWND>,
    excluded_visible: bool,
) -> HWND {
    if excluded_visible {
        if let Some(h) = excluded {
            return h;
        }
    }
    HWND_TOPMOST
}

pub(crate) fn compute_desktop_layout(rects: &[(RECT, bool)]) -> (DesktopRect, DesktopRect, MonitorSpan) {
    let Some(&(first_rect, _)) = rects.first() else {
        return (
            DesktopRect::new(0.0, 0.0, 0.0, 0.0),
            DesktopRect::new(0.0, 0.0, 0.0, 0.0),
            MonitorSpan::default(),
        );
    };
    let mut min_l = first_rect.left;
    let mut min_t = first_rect.top;
    let mut max_r = first_rect.right;
    let mut max_b = first_rect.bottom;
    let mut prim = first_rect;
    for &(r, is_primary) in rects {
        min_l = min_l.min(r.left);
        min_t = min_t.min(r.top);
        max_r = max_r.max(r.right);
        max_b = max_b.max(r.bottom);
        if is_primary {
            prim = r;
        }
    }
    let union = DesktopRect::new(min_l as f64, min_t as f64, max_r as f64, max_b as f64);
    let prim_rect = DesktopRect::new(
        prim.left as f64,
        prim.top as f64,
        prim.right as f64,
        prim.bottom as f64,
    );
    let span = MonitorSpan::from_desktop(union, prim_rect);
    (union, prim_rect, span)
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn register_overlay_class() {
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let class_name = to_wide("SideEyeOverlayWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(overlay_wndproc),
            hInstance: hinst,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);
    }
}

unsafe extern "system" fn overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn create_monitor_surface(mon: MonitorInfo, shows_badge: bool) -> Result<MonitorSurface, String> {
    let w = (mon.rect.right - mon.rect.left).max(1);
    let h = (mon.rect.bottom - mon.rect.top).max(1);

    let hwnd = unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let class_name = to_wide("SideEyeOverlayWindow");
        let title = to_wide("SideEye Shield");
        let ex_style = WS_EX_TRANSPARENT
            | WS_EX_LAYERED
            | WS_EX_TOPMOST
            | WS_EX_TOOLWINDOW
            | WS_EX_NOACTIVATE
            | WS_EX_NOREDIRECTIONBITMAP;
        let hwnd = CreateWindowExW(
            ex_style,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            mon.rect.left,
            mon.rect.top,
            w,
            h,
            None,
            None,
            Some(hinst),
            None,
        )
        .map_err(|e| format!("CreateWindowExW overlay: {e}"))?;

        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        hwnd
    };

    let duplicator = MonitorDuplicator::for_monitor(mon.hmonitor, mon.rect)?;
    let renderer = OverlayRenderer::new(
        hwnd,
        &duplicator.device,
        &duplicator.context,
        w as u32,
        h as u32,
        mon.dpi_scale,
        shows_badge,
    )?;

    Ok(MonitorSurface {
        hwnd,
        rect: mon.rect,
        duplicator,
        renderer,
        visible: false,
    })
}

fn enumerate_monitors(multi_monitor: bool) -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_cb),
            LPARAM(&mut monitors as *mut Vec<MonitorInfo> as isize),
        );
    }
    if !multi_monitor {
        if let Some(pos) = monitors.iter().position(|m| m.is_primary) {
            return vec![monitors[pos]];
        }
        if let Some(first) = monitors.first().copied() {
            return vec![first];
        }
    }
    monitors
}

unsafe extern "system" fn enum_monitor_cb(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<MonitorInfo>);
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(hmonitor, &mut info).as_bool() {
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let _ = GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        list.push(MonitorInfo {
            hmonitor,
            rect: info.rcMonitor,
            is_primary: (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
            dpi_scale: (dpi_x as f32 / 96.0).max(1.0),
        });
    }
    BOOL(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sideeye_core::{DesktopRect, MonitorSpan};

    #[test]
    fn computes_monitor_span_from_win32_rects() {
        let primary = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let left = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let right = RECT {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1080,
        };
        let above = RECT {
            left: 0,
            top: -1080,
            right: 1920,
            bottom: 0,
        };

        let (union, prim_rect, span) = compute_desktop_layout(&[
            (left, false),
            (primary, true),
            (right, false),
            (above, false),
        ]);
        assert_eq!(union, DesktopRect::new(-1920.0, -1080.0, 3840.0, 1080.0));
        assert_eq!(prim_rect, DesktopRect::new(0.0, 0.0, 1920.0, 1080.0));
        assert_eq!(span, MonitorSpan::from_desktop(union, prim_rect));
        assert!((span.extra_left - 1.0).abs() < 1e-9);
        assert!((span.extra_right - 1.0).abs() < 1e-9);
        assert!((span.extra_above - 1.0).abs() < 1e-9);
        assert!((span.extra_below - 0.0).abs() < 1e-9);

        let ctrl = ShieldOverlayController::new(48.0, true);
        assert_eq!(ctrl.monitor_span(), MonitorSpan::default());
        assert!(ctrl.excluded_window().is_none());
    }

    #[test]
    fn overlay_z_order_places_shield_below_excluded_window_only_when_active_and_visible() {
        let fake_hwnd = HWND(0x1234isize as *mut _);
        assert_eq!(resolve_overlay_insert_after(None, false), HWND_TOPMOST);
        assert_eq!(resolve_overlay_insert_after(None, true), HWND_TOPMOST);
        assert_eq!(
            resolve_overlay_insert_after(Some(fake_hwnd), false),
            HWND_TOPMOST
        );
        assert_eq!(resolve_overlay_insert_after(Some(fake_hwnd), true), fake_hwnd);
    }
}
