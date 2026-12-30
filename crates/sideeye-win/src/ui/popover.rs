use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use egui::{
    epaint::{Mesh, PathShape, PathStroke},
    Align, Color32, ColorImage, CornerRadius, Context, Event, FontId, Key, Layout, Modifiers,
    MouseWheelUnit, PointerButton, Pos2, RawInput, Rect, RichText, Sense, Shape, Stroke,
    TextureHandle, TextureOptions, Vec2,
};
use egui_directx11::{split_output, Renderer};
use sideeye_core::{ShieldOutput, ShieldReason};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11RenderTargetView,
    ID3D11Texture2D, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetSystemMetrics, IsIconic,
    KillTimer, LoadCursorW, LoadImageW, RegisterClassExW, SendMessageW, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowDisplayAffinity, SetWindowPos, ShowWindow,
    SystemParametersInfoW, HICON, HTCLIENT, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, ICON_BIG,
    ICON_SMALL, IDC_ARROW, IDC_HAND, IDC_IBEAM, IDC_NO, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS,
    IDC_SIZENWSE, IDC_SIZEWE, IMAGE_ICON, LR_DEFAULTCOLOR, MINMAXINFO, SIZE_MINIMIZED, SM_CXICON,
    SM_CXSMICON, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
    SW_RESTORE, SW_SHOW, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_CHAR, WM_CLOSE, WM_DPICHANGED,
    WM_ENTERSIZEMOVE, WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SETCURSOR, WM_SETICON, WM_SETTINGCHANGE, WM_SIZE, WM_SYSKEYDOWN,
    WM_SYSKEYUP, WM_TIMER, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_OVERLAPPEDWINDOW,
};

use crate::camera::CameraStatus;
use crate::detector::DetectedFace;
use crate::settings::{
    system_uses_light_theme, EnrolledFace, HotkeyBinding, Settings, ThemeMode, MOD_FLAG_ALT,
    MOD_FLAG_CTRL, MOD_FLAG_SHIFT, MOD_FLAG_WIN,
};
use crate::ui::theme::{self, ThemePalette};
use crate::updater::{ReleaseInfo, CURRENT_VERSION, RELEASES_PAGE_URL};

const DEFAULT_LOGICAL_WIDTH: f32 = 360.0;
const DEFAULT_LOGICAL_HEIGHT: f32 = 640.0;
const MIN_LOGICAL_WIDTH: f32 = 340.0;
const MIN_LOGICAL_HEIGHT: f32 = 520.0;
const RESIZE_TIMER_ID: usize = 1;
const BRAND_64_RGBA: &[u8] = include_bytes!("../../assets/brand_64.rgba");

#[derive(Debug, Clone, PartialEq)]
pub enum FaceAuthTag {
    Unchecked,
    Authorized { label: String, score: f32 },
    Unknown { score: f32 },
}

#[derive(Debug, Clone, Default)]
pub struct EnrollmentProgress {
    pub active: bool,
    pub label: String,
    pub collected: usize,
    pub target: usize,
    pub face_id_sectors: u64,
    pub smooth_dx: f32,
    pub smooth_dy: f32,
    pub target_angle_rad: Option<f32>,
    pub prompt: String,
    pub center_locked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeySlot {
    Recenter,
    Pause,
    Unlock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RawKeyPress {
    vk: u32,
    modifiers: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseInfo),
    Downloading {
        info: ReleaseInfo,
        downloaded: u64,
        total: Option<u64>,
    },
    Installing(String),
    Error(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateUiState {
    pub status: UpdateStatus,
    pub dismissed_tag: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowSyncResult {
    pub closed: bool,
    pub aborted_hotkey_recording: bool,
}

#[derive(Debug, Default)]
pub struct PopoverActions {
    pub settings_changed: bool,
    pub multi_monitor_changed: bool,
    pub window_clear_changed: bool,
    pub autostart_changed: bool,
    pub auth_toggled: Option<bool>,
    pub start_enrollment: bool,
    pub cancel_enrollment: bool,
    pub remove_face_id: Option<u64>,
    pub clear_all_faces: bool,
    pub faces_renamed: bool,
    pub hotkey_recording_active: Option<bool>,
    pub hotkeys_changed: bool,
    pub check_updates: bool,
    pub start_update: bool,
    pub dismiss_update: bool,
    pub reset_defaults: bool,
    pub recenter: bool,
    pub quit: bool,
    pub needs_animation_repaint: bool,
}

#[derive(Clone)]
struct RenderSnapshot {
    settings: Settings,
    output: ShieldOutput,
    faces: Vec<DetectedFace>,
    auth_tags: Vec<FaceAuthTag>,
    enrolled_faces: Vec<EnrolledFace>,
    enrollment: EnrollmentProgress,
    enroll_notice: Option<String>,
    camera_status: CameraStatus,
    auth_locked: bool,
    update_state: UpdateUiState,
    battery_saver_active: bool,
}

#[derive(Default)]
struct SharedInput {
    events: Vec<Event>,
    raw_keys: Vec<RawKeyPress>,
    resized: Option<(u32, u32)>,
    minimized: bool,
    closed_requested: bool,
    resizing_modal: bool,
    system_theme_changed: bool,
    client_cursor: egui::CursorIcon,
    live_redraw_ptr: Option<*mut PopoverWindow>,
}

pub struct PopoverWindow {
    hwnd: HWND,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    _dcomp_device: IDCompositionDevice,
    _dcomp_target: IDCompositionTarget,
    _dcomp_visual: IDCompositionVisual,
    swap_chain: IDXGISwapChain1,
    rtv: Option<ID3D11RenderTargetView>,
    egui_ctx: Context,
    renderer: Renderer,
    shared: Rc<RefCell<SharedInput>>,
    visible: bool,
    has_positioned: bool,
    start_instant: Instant,
    dpi_scale: f32,
    current_phys_size: (u32, u32),
    current_logical_width: f32,
    current_logical_height: f32,
    recording_hotkey: Option<HotkeySlot>,
    cached_snapshot: Option<RenderSnapshot>,
    brand_tex: TextureHandle,
    camera_tex: Option<TextureHandle>,
    battery_saver_active: bool,
    last_blur_exclusion: Option<bool>,
    system_light_theme: bool,
    active_palette: &'static ThemePalette,
}

impl Drop for PopoverWindow {
    fn drop(&mut self) {
        self.shared.borrow_mut().live_redraw_ptr = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), RESIZE_TIMER_ID);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl PopoverWindow {
    pub fn new(start_instant: Instant) -> Result<Self, String> {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let shared = Rc::new(RefCell::new(SharedInput::default()));
        let hwnd = create_popover_hwnd(Rc::clone(&shared))?;
        let dpi_scale = unsafe { (GetDpiForWindow(hwnd) as f32 / 96.0).max(1.0) };
        let phys_w = (DEFAULT_LOGICAL_WIDTH * dpi_scale).round() as u32;
        let phys_h = (DEFAULT_LOGICAL_HEIGHT * dpi_scale).round() as u32;

        let (device, context, dcomp_device, dcomp_target, dcomp_visual, swap_chain, rtv) =
            create_d3d_for_hwnd(hwnd, phys_w, phys_h)?;
        let renderer =
            Renderer::new(&device).map_err(|e| format!("egui-directx11 Renderer::new: {e}"))?;
        let system_light_theme = system_uses_light_theme();
        let active_palette = ThemePalette::resolve(ThemeMode::System, system_light_theme);
        let egui_ctx = Context::default();
        egui_ctx.set_pixels_per_point(dpi_scale);
        theme::load_system_fonts(&egui_ctx);
        theme::configure_theme(&egui_ctx, active_palette);
        let brand_tex = egui_ctx.load_texture(
            "brand_logo",
            ColorImage::from_rgba_unmultiplied([64, 64], BRAND_64_RGBA),
            TextureOptions::LINEAR,
        );

        let pop = Self {
            hwnd,
            device,
            context,
            _dcomp_device: dcomp_device,
            _dcomp_target: dcomp_target,
            _dcomp_visual: dcomp_visual,
            swap_chain,
            rtv: Some(rtv),
            egui_ctx,
            renderer,
            shared,
            visible: false,
            has_positioned: false,
            start_instant,
            dpi_scale,
            current_phys_size: (phys_w, phys_h),
            current_logical_width: DEFAULT_LOGICAL_WIDTH,
            current_logical_height: DEFAULT_LOGICAL_HEIGHT,
            recording_hotkey: None,
            cached_snapshot: None,
            brand_tex,
            camera_tex: None,
            battery_saver_active: false,
            last_blur_exclusion: None,
            system_light_theme,
            active_palette,
        };
        pop.apply_dwm_theme();
        pop.present_clear_dark();
        Ok(pop)
    }

    pub fn set_initial_theme(&mut self, mode: ThemeMode) {
        self.system_light_theme = system_uses_light_theme();
        self.sync_theme(mode);
        self.present_clear_dark();
    }

    fn sync_theme(&mut self, mode: ThemeMode) {
        let next = ThemePalette::resolve(mode, self.system_light_theme);
        if next.is_dark != self.active_palette.is_dark {
            self.active_palette = next;
            theme::configure_theme(&self.egui_ctx, next);
            self.apply_dwm_theme();
        }
    }

    fn apply_dwm_theme(&self) {
        let dark: i32 = if self.active_palette.is_dark { 1 } else { 0 };
        unsafe {
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const i32 as *const _,
                std::mem::size_of::<i32>() as u32,
            );
        }
    }

    pub fn set_battery_saver_active(&mut self, active: bool) {
        self.battery_saver_active = active;
    }

    /// Synchronizes Win32 close (`X` -> hide to tray) and resize events.
    pub fn sync_window_state(&mut self) -> WindowSyncResult {
        let mut res = WindowSyncResult::default();
        let self_ptr = self as *mut PopoverWindow;
        let (closed, resized) = {
            let mut s = self.shared.borrow_mut();
            s.live_redraw_ptr = Some(self_ptr);
            let closed = s.closed_requested;
            s.closed_requested = false;
            (closed, s.resized.take())
        };
        if closed {
            self.hide();
            res.closed = true;
            if self.recording_hotkey.take().is_some() {
                res.aborted_hotkey_recording = true;
            }
            return res;
        }
        if let Some((pw, ph)) = resized {
            self.resize_swapchain(pw, ph);
        }
        res
    }

    pub fn is_visible(&self) -> bool {
        self.visible && !self.shared.borrow().minimized
    }

    pub fn has_pending_input(&self) -> bool {
        let s = self.shared.borrow();
        !s.events.is_empty()
            || !s.raw_keys.is_empty()
            || s.resized.is_some()
            || s.closed_requested
            || s.system_theme_changed
    }

    pub fn toggle(&mut self) {
        let iconic = unsafe { IsIconic(self.hwnd).as_bool() };
        if self.visible && !iconic && !self.shared.borrow().minimized {
            self.hide();
        } else {
            self.show();
        }
    }

    pub fn show(&mut self) {
        self.dpi_scale = unsafe { (GetDpiForWindow(self.hwnd) as f32 / 96.0).max(1.0) };
        self.egui_ctx.set_pixels_per_point(self.dpi_scale);
        if !self.has_positioned {
            self.position_initial_above_tray();
            self.has_positioned = true;
        }
        self.sync_client_size();
        self.visible = true;
        if self.cached_snapshot.is_some() {
            self.render_cached_snapshot();
        } else {
            self.present_clear_dark();
        }

        let iconic = unsafe { IsIconic(self.hwnd).as_bool() };
        unsafe {
            let _ = ShowWindow(self.hwnd, if iconic { SW_RESTORE } else { SW_SHOW });
            let _ = SetForegroundWindow(self.hwnd);
        }

        let self_ptr = self as *mut PopoverWindow;
        let mut s = self.shared.borrow_mut();
        s.live_redraw_ptr = Some(self_ptr);
        s.closed_requested = false;
        s.minimized = false;
        s.events.clear();
        s.raw_keys.clear();
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn apply_blur_exclusion(&mut self, keep_clear: bool) {
        let target = keep_clear && self.visible;
        if self.last_blur_exclusion == Some(target) {
            return;
        }
        self.last_blur_exclusion = Some(target);
        unsafe {
            let affinity = if target {
                WDA_EXCLUDEFROMCAPTURE
            } else {
                WDA_NONE
            };
            let _ = SetWindowDisplayAffinity(self.hwnd, affinity);
            let insert_after = if target {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            };
            let _ = SetWindowPos(
                self.hwnd,
                Some(insert_after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub fn hide(&mut self) {
        self.visible = false;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.apply_blur_exclusion(false);
    }

    fn position_initial_above_tray(&mut self) {
        let mut work = RECT::default();
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut RECT as *mut _),
                Default::default(),
            );
        }
        let dpi_u32 = (self.dpi_scale * 96.0).round() as u32;
        let margin = (16.0 * self.dpi_scale).round() as i32;
        let client_w = (DEFAULT_LOGICAL_WIDTH * self.dpi_scale).round() as i32;
        let max_h = ((work.bottom - work.top) - margin * 2).max(400);
        let client_h = ((DEFAULT_LOGICAL_HEIGHT * self.dpi_scale).round() as i32).min(max_h);

        let mut wr = RECT {
            left: 0,
            top: 0,
            right: client_w,
            bottom: client_h,
        };
        unsafe {
            let _ = AdjustWindowRectExForDpi(
                &mut wr,
                WS_OVERLAPPEDWINDOW,
                false,
                WS_EX_NOREDIRECTIONBITMAP,
                dpi_u32,
            );
        }
        let outer_w = wr.right - wr.left;
        let outer_h = wr.bottom - wr.top;
        let x = (work.right - outer_w - margin).max(work.left + margin);
        let y = (work.bottom - outer_h - margin).max(work.top + margin);

        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOP),
                x,
                y,
                outer_w,
                outer_h,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }

    fn sync_client_size(&mut self) {
        let mut rc = RECT::default();
        unsafe {
            if GetClientRect(self.hwnd, &mut rc).is_ok() {
                let pw = (rc.right - rc.left).max(1) as u32;
                let ph = (rc.bottom - rc.top).max(1) as u32;
                self.resize_swapchain(pw, ph);
            }
        }
    }

    fn resize_swapchain(&mut self, phys_w: u32, phys_h: u32) {
        let phys_w = phys_w.max(1);
        let phys_h = phys_h.max(1);
        self.current_logical_width = phys_w as f32 / self.dpi_scale;
        self.current_logical_height = phys_h as f32 / self.dpi_scale;

        if (phys_w, phys_h) == self.current_phys_size {
            return;
        }
        unsafe {
            self.context.OMSetRenderTargets(None, None);
            self.context.Flush();
        }
        self.rtv = None;
        unsafe {
            if self
                .swap_chain
                .ResizeBuffers(
                    0,
                    phys_w,
                    phys_h,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    Default::default(),
                )
                .is_ok()
            {
                if let Ok(backbuffer) = self.swap_chain.GetBuffer::<ID3D11Texture2D>(0) {
                    let mut new_rtv = None;
                    if self
                        .device
                        .CreateRenderTargetView(&backbuffer, None, Some(&mut new_rtv))
                        .is_ok()
                    {
                        self.rtv = new_rtv;
                        self.current_phys_size = (phys_w, phys_h);
                    }
                }
            }
        }
    }

    pub fn update_camera_frame(&mut self, rgb: &[u8], width: u32, height: u32) {
        let w = width as usize;
        let h = height as usize;
        let expected_rgb = w.saturating_mul(h).saturating_mul(3);
        if w == 0 || h == 0 || rgb.len() < expected_rgb {
            return;
        }
        let mut pixels = vec![Color32::BLACK; w * h];
        for row in 0..h {
            let src_row = &rgb[row * w * 3..(row + 1) * w * 3];
            let dst_row = &mut pixels[row * w..(row + 1) * w];
            for col in 0..w {
                let s = (w - 1 - col) * 3;
                dst_row[col] = Color32::from_rgb(src_row[s], src_row[s + 1], src_row[s + 2]);
            }
        }
        let img = ColorImage {
            size: [w, h],
            source_size: Vec2::new(w as f32, h as f32),
            pixels,
        };
        match &mut self.camera_tex {
            Some(tex) => tex.set(img, TextureOptions::LINEAR),
            None => {
                self.camera_tex = Some(self.egui_ctx.load_texture(
                    "camera_preview",
                    img,
                    TextureOptions::LINEAR,
                ));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        settings: &mut Settings,
        output: &ShieldOutput,
        faces: &[DetectedFace],
        auth_tags: &[FaceAuthTag],
        enrolled_faces: &mut [EnrolledFace],
        enrollment: &EnrollmentProgress,
        enroll_notice: Option<&str>,
        camera_status: &CameraStatus,
        auth_locked: bool,
        update_state: &UpdateUiState,
    ) -> PopoverActions {
        let mut actions = PopoverActions::default();
        let ws = self.sync_window_state();
        if ws.aborted_hotkey_recording {
            actions.hotkey_recording_active = Some(false);
        }
        if !self.is_visible() {
            return actions;
        }

        let live_dpi = unsafe { (GetDpiForWindow(self.hwnd) as f32 / 96.0).max(1.0) };
        if (live_dpi - self.dpi_scale).abs() > 0.001 {
            self.dpi_scale = live_dpi;
            self.egui_ctx.set_pixels_per_point(self.dpi_scale);
            self.sync_client_size();
        }

        let (events, raw_keys) = {
            let mut s = self.shared.borrow_mut();
            (
                std::mem::take(&mut s.events),
                std::mem::take(&mut s.raw_keys),
            )
        };

        let mut recording_state_msg: Option<bool> = None;
        let mut recorded_hotkey_changed = false;
        if let Some(slot) = self.recording_hotkey {
            for press in raw_keys {
                if press.vk == 0x1B {
                    self.recording_hotkey = None;
                    recording_state_msg = Some(false);
                    break;
                }
                if !is_modifier_vk(press.vk) && press.modifiers != 0 {
                    let binding = HotkeyBinding::from_combo(press.modifiers, press.vk);
                    match slot {
                        HotkeySlot::Recenter => settings.hotkey_recenter = binding,
                        HotkeySlot::Pause => settings.hotkey_pause = binding,
                        HotkeySlot::Unlock => settings.hotkey_unlock = binding,
                    }
                    self.recording_hotkey = None;
                    recorded_hotkey_changed = true;
                    recording_state_msg = Some(false);
                    break;
                }
            }
        }

        self.egui_ctx.set_pixels_per_point(self.dpi_scale);
        let mut raw_input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(self.current_logical_width, self.current_logical_height),
            )),
            time: Some(self.start_instant.elapsed().as_secs_f64()),
            events,
            ..Default::default()
        };
        raw_input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(self.dpi_scale);

        let brand_tex_id = Some(self.brand_tex.id());
        let cam_tex_id = self.camera_tex.as_ref().map(|t| t.id());
        let prev_recording = self.recording_hotkey;
        self.cached_snapshot = Some(RenderSnapshot {
            settings: settings.clone(),
            output: *output,
            faces: faces.to_vec(),
            auth_tags: auth_tags.to_vec(),
            enrolled_faces: enrolled_faces.to_vec(),
            enrollment: enrollment.clone(),
            enroll_notice: enroll_notice.map(str::to_string),
            camera_status: camera_status.clone(),
            auth_locked,
            update_state: update_state.clone(),
            battery_saver_active: self.battery_saver_active,
        });
        let sys_theme_changed = {
            let mut s = self.shared.borrow_mut();
            let ch = s.system_theme_changed;
            s.system_theme_changed = false;
            ch
        };
        if sys_theme_changed {
            self.system_light_theme = system_uses_light_theme();
        }
        self.sync_theme(settings.theme_mode);

        let inner_w = (self.current_logical_width - 24.0).max(260.0);
        let battery_saver_active = self.battery_saver_active;
        let pal = self.active_palette;

        let full_output = self.egui_ctx.run_ui(raw_input, |ui| {
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(pal.bg_canvas)
                        .inner_margin(egui::Margin::same(12)),
                )
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.set_width(inner_w);
                        actions = draw_popover_ui_with_power(
                            ui,
                            pal,
                            settings,
                            output,
                            faces,
                            auth_tags,
                            enrolled_faces,
                            enrollment,
                            enroll_notice,
                            camera_status,
                            auth_locked,
                            brand_tex_id,
                            cam_tex_id,
                            &mut self.recording_hotkey,
                            update_state,
                            battery_saver_active,
                        );
                    });
                });
        });

        // Apply immediately if user clicked Light / Dark / System this frame.
        self.sync_theme(settings.theme_mode);

        if recorded_hotkey_changed {
            actions.hotkeys_changed = true;
            actions.settings_changed = true;
        }
        if let Some(msg) = recording_state_msg {
            actions.hotkey_recording_active = Some(msg);
        } else if prev_recording.is_none() && self.recording_hotkey.is_some() {
            actions.hotkey_recording_active = Some(true);
        } else if prev_recording.is_some() && self.recording_hotkey.is_none() {
            actions.hotkey_recording_active = Some(false);
        }

        let repaint_delay = full_output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.repaint_delay)
            .unwrap_or(std::time::Duration::MAX);
        actions.needs_animation_repaint = repaint_delay <= std::time::Duration::from_secs(1);

        self.shared.borrow_mut().client_cursor = full_output.platform_output.cursor_icon;
        self.present_egui_output(full_output);

        actions
    }

    fn present_clear_dark(&self) {
        if let Some(rtv) = self.rtv.as_ref() {
            unsafe {
                self.context
                    .ClearRenderTargetView(rtv, &self.active_palette.clear_rgba);
                let _ = self.swap_chain.Present(0, DXGI_PRESENT(0));
            }
        }
    }

    fn present_egui_output(&mut self, full_output: egui::FullOutput) {
        let (mut renderer_output, _, _) = split_output(full_output);
        renderer_output.pixels_per_point = self.dpi_scale;

        if let Some(rtv) = self.rtv.as_ref() {
            unsafe {
                self.context
                    .ClearRenderTargetView(rtv, &self.active_palette.clear_rgba);
                let _ = self.renderer.render(
                    &self.context,
                    rtv,
                    &self.egui_ctx,
                    renderer_output,
                );
                let _ = self.swap_chain.Present(0, DXGI_PRESENT(0));
            }
        }
    }

    /// Re-renders the last cached UI snapshot during Win32 modal `WM_ENTERSIZEMOVE` resizing
    /// so the window stretches smoothly at 60 fps without freezing until mouse release.
    fn render_cached_snapshot(&mut self) {
        if !self.is_visible() {
            return;
        }
        let Some(mut snap) = self.cached_snapshot.clone() else {
            return;
        };
        let mut recording = self.recording_hotkey;
        let brand_tex_id = Some(self.brand_tex.id());
        let cam_tex_id = self.camera_tex.as_ref().map(|t| t.id());
        let inner_w = (self.current_logical_width - 24.0).max(260.0);

        self.egui_ctx.set_pixels_per_point(self.dpi_scale);
        let mut raw_input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(self.current_logical_width, self.current_logical_height),
            )),
            time: Some(self.start_instant.elapsed().as_secs_f64()),
            ..Default::default()
        };
        raw_input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(self.dpi_scale);

        let pal = self.active_palette;
        let full_output = self.egui_ctx.run_ui(raw_input, |ui| {
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(pal.bg_canvas)
                        .inner_margin(egui::Margin::same(12)),
                )
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.set_width(inner_w);
                        let _ = draw_popover_ui_with_power(
                            ui,
                            pal,
                            &mut snap.settings,
                            &snap.output,
                            &snap.faces,
                            &snap.auth_tags,
                            &mut snap.enrolled_faces,
                            &snap.enrollment,
                            snap.enroll_notice.as_deref(),
                            &snap.camera_status,
                            snap.auth_locked,
                            brand_tex_id,
                            cam_tex_id,
                            &mut recording,
                            &snap.update_state,
                            snap.battery_saver_active,
                        );
                    });
                });
        });

        self.present_egui_output(full_output);
    }
}

pub(crate) const COMFORT_ZONE_RANGE: std::ops::RangeInclusive<f64> = 5.0..=60.0;

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn draw_popover_ui(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    output: &ShieldOutput,
    faces: &[DetectedFace],
    auth_tags: &[FaceAuthTag],
    enrolled_faces: &mut [EnrolledFace],
    enrollment: &EnrollmentProgress,
    enroll_notice: Option<&str>,
    camera_status: &CameraStatus,
    auth_locked: bool,
    brand_tex_id: Option<egui::TextureId>,
    cam_tex_id: Option<egui::TextureId>,
    recording_hotkey: &mut Option<HotkeySlot>,
    update_state: &UpdateUiState,
) -> PopoverActions {
    draw_popover_ui_with_power(
        ui,
        &ThemePalette::LIGHT,
        settings,
        output,
        faces,
        auth_tags,
        enrolled_faces,
        enrollment,
        enroll_notice,
        camera_status,
        auth_locked,
        brand_tex_id,
        cam_tex_id,
        recording_hotkey,
        update_state,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_popover_ui_with_power(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    settings: &mut Settings,
    output: &ShieldOutput,
    faces: &[DetectedFace],
    auth_tags: &[FaceAuthTag],
    enrolled_faces: &mut [EnrolledFace],
    enrollment: &EnrollmentProgress,
    enroll_notice: Option<&str>,
    camera_status: &CameraStatus,
    auth_locked: bool,
    brand_tex_id: Option<egui::TextureId>,
    cam_tex_id: Option<egui::TextureId>,
    recording_hotkey: &mut Option<HotkeySlot>,
    update_state: &UpdateUiState,
    battery_saver_active: bool,
) -> PopoverActions {
    let mut actions = PopoverActions::default();
    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);

    // 1. Header card
    theme::card(ui, pal, |ui| {
        ui.horizontal(|ui| {
            draw_brand_header_icon(ui, pal, brand_tex_id, settings.enabled, output.reason);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("SideEye")
                            .size(14.5)
                            .strong()
                            .color(pal.text_primary),
                    );
                    if battery_saver_active {
                        theme::status_pill(ui, "Battery Saver", pal.warn, pal.warn_dim);
                    } else if !settings.enabled {
                        theme::status_pill(ui, "Paused", pal.text_secondary, pal.bg_control);
                    } else if auth_locked || output.reason == ShieldReason::Intruder {
                        theme::status_pill(ui, "Shielded", pal.danger, pal.danger_dim);
                    } else if output.reason != ShieldReason::None {
                        theme::status_pill(ui, "Shielded", pal.warn, pal.warn_dim);
                    } else {
                        theme::status_pill(ui, "Active", pal.accent, pal.accent_dim);
                    }
                });
                ui.label(
                    RichText::new(status_text(settings.enabled, camera_status, output, auth_locked))
                        .size(10.5)
                        .color(pal.text_secondary),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::toggle_switch(ui, pal, &mut settings.enabled) {
                    actions.settings_changed = true;
                }
            });
        });
    });

    draw_update_banner(ui, pal, update_state, &mut actions);

    // 2. Camera preview & yaw gauge card
    if matches!(camera_status, CameraStatus::Unavailable(_)) && settings.enabled {
        let msg = match camera_status {
            CameraStatus::Unavailable(m) => m.as_str(),
            _ => "",
        };
        theme::card(ui, pal, |ui| {
            ui.set_min_height(110.0);
            ui.label(
                RichText::new("SideEye needs the camera")
                    .size(12.5)
                    .strong()
                    .color(pal.text_primary),
            );
            ui.label(
                RichText::new(format!("Face tracking runs locally on this PC. ({msg})"))
                    .size(10.5)
                    .color(pal.text_secondary),
            );
            if theme::secondary_button(ui, pal, "Open Camera Settings").clicked() {
                open_camera_privacy_settings();
            }
        });
    } else {
        theme::card(ui, pal, |ui| {
            draw_camera_preview(
                ui,
                pal,
                settings.enabled,
                faces,
                auth_tags,
                settings.authorized_faces_only && !enrolled_faces.is_empty(),
                settings.intruder_min_area,
                settings.intruder_max_gaze_deg,
                output.face_count,
                auth_locked,
                enrollment,
                cam_tex_id,
            );
            ui.add_space(2.0);
            draw_yaw_gauge(
                ui,
                pal,
                output.yaw_offset,
                settings.comfort_zone,
                settings.comfort_zone + settings.fade_distance,
            );
        });
    }

    // 3. Protection card
    theme::section_label(ui, pal, "PROTECTION");
    theme::card(ui, pal, |ui| {
        if trigger_row(ui, pal, "I look away", &mut settings.look_away_enabled, None) {
            actions.settings_changed = true;
        }
        theme::row_divider(ui, pal);
        if trigger_row(ui, pal, "I step away", &mut settings.absent_enabled, None) {
            actions.settings_changed = true;
        }
        theme::row_divider(ui, pal);
        if trigger_row(ui, pal, "Someone else looks", &mut settings.intruder_enabled, None) {
            actions.settings_changed = true;
        }
        if settings.intruder_enabled {
            let summary = format!(
                "{:.1}% · ±{}° · {:.1}s",
                settings.intruder_min_area * 100.0,
                settings.intruder_max_gaze_deg.round() as i32,
                settings.intruder_confirm_secs
            );
            theme::disclosure_row(
                ui,
                pal,
                "shoulder_surf_panel",
                "Shoulder-surf sensitivity",
                Some(&summary),
                false,
                |ui| {
                    draw_shoulder_surf_panel(ui, pal, settings, &mut actions);
                },
            );
        }
        theme::row_divider(ui, pal);
        let unlock_tip = format!(
            "Require an enrolled face profile to keep the screen unblurred. Emergency unlock: {}",
            settings.hotkey_unlock.label
        );
        if trigger_row(
            ui,
            pal,
            "Authorized faces only",
            &mut settings.authorized_faces_only,
            Some(&unlock_tip),
        ) {
            actions.auth_toggled = Some(settings.authorized_faces_only);
            actions.settings_changed = true;
        }
        if settings.authorized_faces_only || !enrolled_faces.is_empty() || enrollment.active {
            draw_authorized_faces_panel(
                ui,
                pal,
                settings,
                enrolled_faces,
                enrollment,
                enroll_notice,
                &mut actions,
            );
        }
    });

    // 4. Behavior card
    theme::section_label(ui, pal, "BEHAVIOR");
    theme::card(ui, pal, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Appearance").size(12.0).color(pal.text_primary));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::segmented_theme_control(ui, pal, &mut settings.theme_mode) {
                    actions.settings_changed = true;
                }
            });
        });
        theme::row_divider(ui, pal);
        if trigger_row(
            ui,
            pal,
            "Blur sweeps in as I turn",
            &mut settings.directional_blur,
            Some("On: the side of the screen you're turned toward stays readable. Off: whole screen blurs uniformly."),
        ) {
            actions.settings_changed = true;
        }
        theme::row_divider(ui, pal);
        if trigger_row(ui, pal, "Multi-monitor", &mut settings.multi_monitor, None) {
            actions.settings_changed = true;
            actions.multi_monitor_changed = true;
        }
        theme::row_divider(ui, pal);
        if trigger_row(
            ui,
            pal,
            "Keep SideEye window clear",
            &mut settings.keep_window_clear,
            Some("Keeps this window sharp and excluded from blur & screen capture while open."),
        ) {
            actions.settings_changed = true;
            actions.window_clear_changed = true;
        }
        theme::row_divider(ui, pal);
        if trigger_row(
            ui,
            pal,
            "Start with Windows",
            &mut settings.start_with_windows,
            None,
        ) {
            actions.settings_changed = true;
            actions.autostart_changed = true;
        }
        theme::row_divider(ui, pal);
        if trigger_row(
            ui,
            pal,
            "Auto energy saver on battery",
            &mut settings.auto_battery_saver,
            Some("Automatically switches to lower camera & UI rates when laptop is unplugged."),
        ) {
            actions.settings_changed = true;
        }
        theme::row_divider(ui, pal);
        if trigger_row(
            ui,
            pal,
            "Keep in tray on close",
            &mut settings.keep_in_tray_on_close,
            Some("On: closing (X) hides SideEye to the tray. Off: closing exits the app completely."),
        ) {
            actions.settings_changed = true;
        }
    });

    // 5. Sensitivity card
    theme::section_label(ui, pal, "SENSITIVITY");
    theme::card(ui, pal, |ui| {
        if labeled_slider(
            ui,
            pal,
            "Comfort zone",
            &mut settings.comfort_zone,
            COMFORT_ZONE_RANGE.clone(),
            "°",
        ) {
            actions.settings_changed = true;
        }
        theme::row_divider(ui, pal);
        if labeled_slider(
            ui,
            pal,
            "Fade distance",
            &mut settings.fade_distance,
            5.0..=60.0,
            "°",
        ) {
            actions.settings_changed = true;
        }
        theme::row_divider(ui, pal);
        if labeled_slider(
            ui,
            pal,
            "Blur strength",
            &mut settings.blur_strength,
            16.0..=90.0,
            "",
        ) {
            actions.settings_changed = true;
        }
    });

    // 6. System card
    theme::section_label(ui, pal, "SYSTEM");
    theme::card(ui, pal, |ui| {
        theme::disclosure_row(ui, pal, "shortcuts_panel", "Shortcuts", None, false, |ui| {
            draw_shortcuts_panel(ui, pal, settings, recording_hotkey);
        });
        theme::row_divider(ui, pal);
        let updates_summary = match &update_state.status {
            UpdateStatus::Available(info) => format!("v{} ready", info.version),
            _ => format!("v{CURRENT_VERSION}"),
        };
        theme::disclosure_row(
            ui,
            pal,
            "updates_panel",
            "Updates",
            Some(&updates_summary),
            false,
            |ui| {
                draw_updates_panel(ui, pal, settings, update_state, &mut actions);
            },
        );
    });

    // 7. Footer bar
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        if theme::secondary_button(ui, pal, "Recenter").clicked() {
            actions.recenter = true;
        }
        let pause_label = if settings.enabled { "Pause" } else { "Resume" };
        if theme::secondary_button(ui, pal, pause_label).clicked() {
            settings.enabled = !settings.enabled;
            actions.settings_changed = true;
        }
        if theme::ghost_button(ui, pal, "Reset Defaults").clicked() {
            actions.reset_defaults = true;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if theme::danger_button(ui, pal, "Quit").clicked() {
                actions.quit = true;
            }
        });
    });
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);
        theme::keycap(ui, pal, &settings.hotkey_recenter.label);
        theme::keycap(ui, pal, &settings.hotkey_pause.label);
        theme::keycap(ui, pal, &settings.hotkey_unlock.label);
    });

    actions
}

fn draw_shoulder_surf_panel(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    settings: &mut Settings,
    actions: &mut PopoverActions,
) {
    theme::subcard(ui, pal, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Min proximity")
                    .size(10.5)
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format_proximity_label(settings.intruder_min_area))
                        .font(FontId::monospace(9.5))
                        .color(pal.text_secondary),
                );
            });
        });
        if theme::precision_slider(ui, pal, &mut settings.intruder_min_area, 0.005..=0.050, Some(0.001)) {
            actions.settings_changed = true;
        }
        ui.label(
            RichText::new("Left: distant faces · Right: only close faces behind you")
                .size(9.5)
                .color(pal.text_muted),
        );

        theme::row_divider(ui, pal);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Gaze angle cone")
                    .size(10.5)
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format_gaze_cone_label(settings.intruder_max_gaze_deg))
                        .font(FontId::monospace(9.5))
                        .color(pal.text_secondary),
                );
            });
        });
        if theme::precision_slider(
            ui,
            pal,
            &mut settings.intruder_max_gaze_deg,
            15.0..=65.0,
            Some(1.0),
        ) {
            actions.settings_changed = true;
        }
        ui.label(
            RichText::new("Left: straight at screen only · Right: catch wide side glances")
                .size(9.5)
                .color(pal.text_muted),
        );

        theme::row_divider(ui, pal);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Dwell delay")
                    .size(10.5)
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format_dwell_label(settings.intruder_confirm_secs))
                        .font(FontId::monospace(9.5))
                        .color(pal.text_secondary),
                );
            });
        });
        if theme::precision_slider(
            ui,
            pal,
            &mut settings.intruder_confirm_secs,
            0.1..=2.5,
            Some(0.1),
        ) {
            actions.settings_changed = true;
        }
        ui.label(
            RichText::new("Left: blur immediately · Right: ignore brief passersby")
                .size(9.5)
                .color(pal.text_muted),
        );
    });
}

fn format_proximity_label(area: f64) -> String {
    let pct = area * 100.0;
    let band = if area <= 0.012 {
        "Far"
    } else if area <= 0.024 {
        "Close"
    } else if area <= 0.038 {
        "Medium"
    } else {
        "Very Close"
    };
    format!("{band} (~{pct:.1}% of frame)")
}

fn format_gaze_cone_label(deg: f64) -> String {
    let rounded = deg.round() as i32;
    let cue = if deg <= 24.0 {
        "Strict"
    } else if deg <= 38.0 {
        "Direct"
    } else {
        "Wide"
    };
    format!("±{rounded}° ({cue})")
}

fn format_dwell_label(secs: f64) -> String {
    let cue = if secs <= 0.4 {
        "Instant"
    } else if secs <= 1.0 {
        "Quick"
    } else {
        "Walk-by safe"
    };
    format!("{secs:.1}s ({cue})")
}

fn draw_shortcuts_panel(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    settings: &Settings,
    recording_hotkey: &mut Option<HotkeySlot>,
) {
    theme::subcard(ui, pal, |ui| {
        let rows = [
            ("Recenter", HotkeySlot::Recenter, &settings.hotkey_recenter.label),
            ("Pause / Release", HotkeySlot::Pause, &settings.hotkey_pause.label),
            ("Emergency Unlock", HotkeySlot::Unlock, &settings.hotkey_unlock.label),
        ];
        for (idx, (title, slot, current_label)) in rows.iter().enumerate() {
            if idx > 0 {
                theme::row_divider(ui, pal);
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new(*title).size(11.0).color(pal.text_primary));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let is_recording = *recording_hotkey == Some(*slot);
                    let btn_text = if is_recording {
                        "Press keys (Esc)…"
                    } else {
                        current_label.as_str()
                    };
                    if theme::secondary_button(ui, pal, btn_text).clicked() {
                        *recording_hotkey = if is_recording { None } else { Some(*slot) };
                    }
                });
            });
        }
    });
}

fn draw_authorized_faces_panel(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    settings: &mut Settings,
    enrolled_faces: &mut [EnrolledFace],
    enrollment: &EnrollmentProgress,
    enroll_notice: Option<&str>,
    actions: &mut PopoverActions,
) {
    theme::subcard(ui, pal, |ui| {
        let panel_w = ui.available_width().max(180.0);
        if enrollment.active {
            let frac = (enrollment.collected as f32 / enrollment.target.max(1) as f32)
                .clamp(0.0, 1.0);
            let step_text = if enrollment.center_locked {
                format!(
                    "{} ({}/{} angles)",
                    enrollment.prompt, enrollment.collected, enrollment.target
                )
            } else {
                format!(
                    "{} ({}/{})",
                    enrollment.prompt, enrollment.collected, enrollment.target
                )
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(step_text).size(10.5).color(pal.text_primary));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::secondary_button(ui, pal, "Cancel").clicked() {
                        actions.cancel_enrollment = true;
                    }
                });
            });
            ui.add(
                egui::ProgressBar::new(frac)
                    .fill(pal.accent)
                    .desired_height(5.0),
            );
        } else {
            ui.horizontal(|ui| {
                if theme::primary_button(ui, pal, "+ Add Face").clicked() {
                    actions.start_enrollment = true;
                }
                if enrolled_faces.is_empty() {
                    ui.label(
                        RichText::new("Enroll a face to lock")
                            .size(10.0)
                            .color(pal.warn),
                    );
                } else {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::danger_button(ui, pal, "Clear All").clicked() {
                            actions.clear_all_faces = true;
                        }
                    });
                }
            });
        }

        if let Some(notice) = enroll_notice {
            ui.label(RichText::new(notice).size(10.0).color(pal.accent));
        }

        if !enrolled_faces.is_empty() {
            egui::ScrollArea::vertical()
                .id_salt("authorized_faces_list")
                .max_height(110.0)
                .show(ui, |ui| {
                    for face in enrolled_faces.iter_mut() {
                        ui.horizontal(|ui| {
                            let edit_w = (panel_w - 38.0).max(110.0);
                            let resp = ui.add_sized(
                                Vec2::new(edit_w, 22.0),
                                egui::TextEdit::singleline(&mut face.label)
                                    .font(FontId::proportional(11.0))
                                    .text_color(pal.text_primary)
                                    .frame(
                                        egui::Frame::new()
                                            .fill(pal.bg_card)
                                            .stroke(Stroke::new(1.0, pal.border_strong))
                                            .corner_radius(CornerRadius::same(5))
                                            .inner_margin(egui::Margin::symmetric(6, 2)),
                                    ),
                            );
                            if resp.changed() {
                                actions.faces_renamed = true;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(RichText::new("×").color(pal.danger))
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(CornerRadius::same(4)),
                                    )
                                    .clicked()
                                {
                                    actions.remove_face_id = Some(face.id);
                                }
                            });
                        });
                    }
                });
        }

        theme::row_divider(ui, pal);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Match strictness")
                    .size(10.5)
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{:.2}", settings.face_similarity_threshold))
                        .font(FontId::monospace(10.0))
                        .color(pal.text_secondary),
                );
            });
        });
        if theme::precision_slider_f32(
            ui,
            pal,
            &mut settings.face_similarity_threshold,
            0.25..=0.65,
            0.01,
        ) {
            actions.settings_changed = true;
        }
        ui.label(
            RichText::new("Lower = more forgiving (default 0.36); higher = stricter.")
                .size(9.5)
                .color(pal.text_muted),
        );

        ui.label(
            RichText::new(format!("Emergency unlock: {}", settings.hotkey_unlock.label))
                .size(9.5)
                .color(pal.text_muted),
        );
    });
}

fn status_text(
    enabled: bool,
    cam: &CameraStatus,
    output: &ShieldOutput,
    auth_locked: bool,
) -> &'static str {
    if !enabled {
        return "Paused · camera off";
    }
    if matches!(cam, CameraStatus::Unavailable(_)) {
        return "No camera · check privacy";
    }
    if auth_locked {
        return "Shielded · unrecognized face";
    }
    if output.calibrating {
        return "Calibrating · look at your screen";
    }
    match output.reason {
        ShieldReason::None => {
            if output.face_count == 0 {
                "Starting…"
            } else {
                "Watching · screen visible"
            }
        }
        ShieldReason::LookingAway => "Shielded · you looked away",
        ShieldReason::Absent => "Shielded · nobody here",
        ShieldReason::Intruder => "Shielded · someone's looking",
    }
}

fn draw_brand_header_icon(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    brand_tex_id: Option<egui::TextureId>,
    enabled: bool,
    reason: ShieldReason,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
    let p = ui.painter();
    let dot_color = if !enabled {
        pal.text_muted
    } else if reason == ShieldReason::Intruder {
        pal.danger
    } else if reason != ShieldReason::None {
        pal.warn
    } else {
        pal.accent
    };

    if let Some(tex_id) = brand_tex_id {
        let tint = if enabled {
            Color32::WHITE
        } else {
            Color32::from_rgba_unmultiplied(210, 210, 210, 170)
        };
        p.image(
            tex_id,
            rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            tint,
        );
        let dot_center = rect.right_bottom() - Vec2::splat(4.0);
        p.circle_filled(dot_center, 4.8, pal.bg_card);
        p.circle_filled(dot_center, 3.3, dot_color);
    } else {
        let c = rect.center();
        p.circle_stroke(c, 10.0, Stroke::new(1.8, dot_color));
        p.circle_filled(c, 4.0, dot_color);
    }
}

fn draw_corner_brackets(p: &egui::Painter, rect: Rect, color: Color32, len: f32, stroke_w: f32) {
    let l = len.min(rect.width() * 0.28).min(rect.height() * 0.28);
    let st = Stroke::new(stroke_w, color);
    let (tl, tr, bl, br) = (
        rect.left_top(),
        rect.right_top(),
        rect.left_bottom(),
        rect.right_bottom(),
    );
    p.line_segment([tl, tl + Vec2::new(l, 0.0)], st);
    p.line_segment([tl, tl + Vec2::new(0.0, l)], st);
    p.line_segment([tr, tr + Vec2::new(-l, 0.0)], st);
    p.line_segment([tr, tr + Vec2::new(0.0, l)], st);
    p.line_segment([bl, bl + Vec2::new(l, 0.0)], st);
    p.line_segment([bl, bl + Vec2::new(0.0, -l)], st);
    p.line_segment([br, br + Vec2::new(-l, 0.0)], st);
    p.line_segment([br, br + Vec2::new(0.0, -l)], st);
}

#[allow(clippy::too_many_arguments)]
fn draw_camera_preview(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    enabled: bool,
    faces: &[DetectedFace],
    auth_tags: &[FaceAuthTag],
    auth_active: bool,
    intruder_min_area: f64,
    intruder_max_gaze_deg: f64,
    face_count: usize,
    auth_locked: bool,
    enrollment: &EnrollmentProgress,
    cam_tex_id: Option<egui::TextureId>,
) {
    let preview_w = ui.available_width().max(200.0);
    let size = Vec2::new(preview_w, preview_w * 0.75);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(30, 32, 34));

    if enabled {
        if let Some(tid) = cam_tex_id {
            p.image(
                tid,
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }

        let primary_idx = faces
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.sample.area.total_cmp(&b.sample.area))
            .map(|(i, _)| i);

        for (i, face) in faces.iter().enumerate() {
            let [bx, by, bw, bh] = face.box_norm;
            let mirrored_x = 1.0 - (bx + bw);
            let box_rect = Rect::from_min_size(
                Pos2::new(rect.left() + mirrored_x * size.x, rect.top() + by * size.y),
                Vec2::new(bw * size.x, bh * size.y),
            );

            let tag = auth_tags.get(i).unwrap_or(&FaceAuthTag::Unchecked);
            let is_secondary = Some(i) != primary_idx;
            let is_passerby = is_secondary
                && (face.sample.area < intruder_min_area
                    || face.sample.yaw.abs() > intruder_max_gaze_deg
                    || face.sample.pitch.abs() > intruder_max_gaze_deg);

            let (color, tag_text) = if is_passerby {
                (
                    Color32::from_rgb(165, 168, 174),
                    Some("Passerby".to_string()),
                )
            } else if auth_active {
                match tag {
                    FaceAuthTag::Authorized { label, score } => (
                        Color32::from_rgb(92, 191, 146),
                        Some(format!("{label} ({score:.2})")),
                    ),
                    FaceAuthTag::Unknown { score } => {
                        let c = if auth_locked {
                            Color32::from_rgb(232, 108, 104)
                        } else {
                            Color32::from_rgb(232, 172, 76)
                        };
                        (c, Some(format!("Unknown ({score:.2})")))
                    }
                    FaceAuthTag::Unchecked => {
                        let c = if Some(i) == primary_idx {
                            Color32::from_rgb(92, 191, 146)
                        } else {
                            Color32::from_rgb(232, 108, 104)
                        };
                        (c, None)
                    }
                }
            } else {
                let c = if Some(i) == primary_idx {
                    Color32::from_rgb(92, 191, 146)
                } else {
                    Color32::from_rgb(232, 108, 104)
                };
                (c, None)
            };

            draw_corner_brackets(p, box_rect, color, 14.0, 2.0);

            if let Some(txt) = tag_text {
                let galley = p.layout_no_wrap(txt, FontId::monospace(9.5), Color32::WHITE);
                let pill_w = galley.size().x + 18.0;
                let pill_h = galley.size().y + 5.0;
                let lbl_pos = Pos2::new(
                    box_rect.left().clamp(rect.left() + 4.0, rect.right() - pill_w - 4.0),
                    (box_rect.top() - pill_h - 4.0).max(rect.top() + 4.0),
                );
                let lbl_rect = Rect::from_min_size(lbl_pos, Vec2::new(pill_w, pill_h));
                p.rect_filled(
                    lbl_rect,
                    CornerRadius::same(5),
                    Color32::from_rgba_unmultiplied(24, 26, 29, 205),
                );
                p.circle_filled(
                    Pos2::new(lbl_rect.left() + 7.0, lbl_rect.center().y),
                    2.6,
                    color,
                );
                p.galley(lbl_pos + Vec2::new(13.0, 2.5), galley, Color32::WHITE);
            }
        }

        // Top-left face count pill
        let label = if face_count == 1 {
            "1 face".to_string()
        } else {
            format!("{face_count} faces")
        };
        let galley = p.layout_no_wrap(label, FontId::monospace(9.5), Color32::WHITE);
        let pill_pos = Pos2::new(rect.left() + 8.0, rect.top() + 8.0);
        let pill_rect = Rect::from_min_size(pill_pos, galley.size() + Vec2::new(14.0, 5.0));
        p.rect_filled(
            pill_rect,
            CornerRadius::same(5),
            Color32::from_rgba_unmultiplied(24, 26, 29, 175),
        );
        p.galley(pill_pos + Vec2::new(7.0, 2.5), galley, Color32::WHITE);

        if enrollment.active {
            let time_secs = ui.ctx().input(|i| i.time);
            draw_face_id_overlay(p, rect, enrollment, time_secs);
        }
    } else {
        let galley = p.layout_no_wrap(
            "Camera off".to_string(),
            FontId::proportional(11.5),
            Color32::from_rgb(185, 188, 192),
        );
        p.galley(rect.center() - galley.size() * 0.5, galley, Color32::WHITE);
    }

    p.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, pal.border_subtle),
        egui::StrokeKind::Inside,
    );
}

fn ray_to_rect_edge(center: Pos2, dir: Vec2, rect: Rect) -> Pos2 {
    let tx = if dir.x > 1e-5 {
        (rect.right() - center.x) / dir.x
    } else if dir.x < -1e-5 {
        (rect.left() - center.x) / dir.x
    } else {
        f32::INFINITY
    };
    let ty = if dir.y > 1e-5 {
        (rect.bottom() - center.y) / dir.y
    } else if dir.y < -1e-5 {
        (rect.top() - center.y) / dir.y
    } else {
        f32::INFINITY
    };
    center + dir * tx.min(ty).max(0.0)
}

fn draw_circular_mask(p: &egui::Painter, rect: Rect, center: Pos2, hole_r: f32) {
    let mut ring_pts: Vec<(f32, Pos2, Pos2)> = Vec::with_capacity(68);
    let steps = 64usize;
    for k in 0..steps {
        let ang = (k as f32) * std::f32::consts::TAU / (steps as f32);
        let dir = Vec2::new(ang.cos(), ang.sin());
        ring_pts.push((
            ang,
            center + dir * hole_r,
            ray_to_rect_edge(center, dir, rect),
        ));
    }
    for corner in [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ] {
        let v = corner - center;
        let ang = v.y.atan2(v.x).rem_euclid(std::f32::consts::TAU);
        let dir = v.normalized();
        ring_pts.push((ang, center + dir * hole_r, corner));
    }
    ring_pts.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut mesh = Mesh::default();
    let shade = Color32::from_black_alpha(208);
    let n = ring_pts.len();
    for &(_, p_in, p_out) in &ring_pts {
        mesh.colored_vertex(p_in, shade);
        mesh.colored_vertex(p_out, shade);
    }
    for k in 0..n {
        let next = (k + 1) % n;
        let i0 = (k * 2) as u32;
        let o0 = (k * 2 + 1) as u32;
        let i1 = (next * 2) as u32;
        let o1 = (next * 2 + 1) as u32;
        mesh.add_triangle(i0, o0, i1);
        mesh.add_triangle(i1, o0, o1);
    }
    p.add(Shape::mesh(mesh));
}

fn draw_glow_ribbon(p: &egui::Painter, pts: Vec<Pos2>) {
    if pts.len() < 2 {
        return;
    }
    p.add(Shape::Path(PathShape {
        points: pts.clone(),
        closed: false,
        fill: Color32::TRANSPARENT,
        stroke: PathStroke::new(8.5, Color32::from_rgba_unmultiplied(85, 225, 255, 52)),
    }));
    p.add(Shape::Path(PathShape {
        points: pts.clone(),
        closed: false,
        fill: Color32::TRANSPARENT,
        stroke: PathStroke::new(4.2, Color32::from_rgba_unmultiplied(125, 240, 255, 130)),
    }));
    p.add(Shape::Path(PathShape {
        points: pts,
        closed: false,
        fill: Color32::TRANSPARENT,
        stroke: PathStroke::new(1.7, Color32::from_rgba_unmultiplied(238, 252, 255, 215)),
    }));
}

fn draw_face_id_overlay(
    p: &egui::Painter,
    rect: Rect,
    enrollment: &EnrollmentProgress,
    time_secs: f64,
) {
    let center = rect.center() - Vec2::new(0.0, 5.0);
    let ring_r = (rect.height() * 0.34).max(46.0);
    let hole_r = ring_r - 2.0;
    let pulse = 0.5 + 0.5 * (time_secs as f32 * 5.0).sin();

    // 1. Dim everything outside the centered circular Face ID lens
    draw_circular_mask(p, rect, center, hole_r);

    // 2. Smooth twin convex 3D semicircular glowing ribbons (no arrow)
    let arc_r = hole_r - 2.0;
    let segs = 28usize;
    let clamp_circle = |pt: Pos2| -> Pos2 {
        let d = pt - center;
        let len = d.length();
        if len > arc_r {
            center + d * (arc_r / len)
        } else {
            pt
        }
    };
    if enrollment.center_locked {
        let bow_y = (0.38 + enrollment.smooth_dy * 0.55).clamp(-0.85, 0.85);
        let mut h_pts = Vec::with_capacity(segs + 1);
        for k in 0..=segs {
            let t = (k as f32 / segs as f32) * 2.0 - 1.0;
            let curve = (1.0 - t * t).max(0.0).sqrt();
            h_pts.push(clamp_circle(Pos2::new(
                center.x + t * arc_r,
                center.y + bow_y * arc_r * curve,
            )));
        }
        draw_glow_ribbon(p, h_pts);

        let bow_x = (-0.28 + enrollment.smooth_dx * 0.75).clamp(-0.85, 0.85);
        let mut v_pts = Vec::with_capacity(segs + 1);
        for k in 0..=segs {
            let t = (k as f32 / segs as f32) * 2.0 - 1.0;
            let curve = (1.0 - t * t).max(0.0).sqrt();
            v_pts.push(clamp_circle(Pos2::new(
                center.x + bow_x * arc_r * curve,
                center.y + t * arc_r,
            )));
        }
        draw_glow_ribbon(p, v_pts);
    } else {
        p.circle_stroke(
            center,
            hole_r - 1.0,
            Stroke::new(2.0, Color32::from_rgba_unmultiplied(115, 225, 255, (120.0 + 95.0 * pulse) as u8)),
        );
    }

    // 3. 60 densely packed rounded radial ticks around the perimeter
    let sector_count = 60usize;
    for s in 0..sector_count {
        let angle = (s as f32) * std::f32::consts::TAU / (sector_count as f32);
        let dir = Vec2::new(angle.cos(), angle.sin());
        let done = (enrollment.face_id_sectors & (1u64 << s)) != 0;
        let is_target = enrollment.target_angle_rad.is_some_and(|t| {
            let d = (angle - t).sin().atan2((angle - t).cos()).abs();
            d < 0.28
        });

        let (inner_r, outer_r, stroke) = if done {
            (
                ring_r + 2.0,
                ring_r + 17.0,
                Stroke::new(2.4, Color32::from_rgb(48, 209, 88)),
            )
        } else if is_target {
            (
                ring_r + 2.0,
                ring_r + 13.0,
                Stroke::new(
                    2.0,
                    Color32::from_rgba_unmultiplied(90, 210, 255, (140.0 + 95.0 * pulse) as u8),
                ),
            )
        } else {
            (
                ring_r + 2.0,
                ring_r + 10.0,
                Stroke::new(1.7, Color32::from_rgba_unmultiplied(150, 155, 165, 145)),
            )
        };
        p.line_segment([center + dir * inner_r, center + dir * outer_r], stroke);
    }

    if !enrollment.prompt.is_empty() {
        let galley = p.layout_no_wrap(
            enrollment.prompt.clone(),
            FontId::proportional(11.0),
            Color32::WHITE,
        );
        let pill_w = galley.size().x + 16.0;
        let pill_h = galley.size().y + 6.0;
        let pill_rect = Rect::from_min_size(
            Pos2::new(rect.center().x - pill_w * 0.5, rect.bottom() - pill_h - 6.0),
            Vec2::new(pill_w, pill_h),
        );
        p.rect_filled(
            pill_rect,
            CornerRadius::same(10),
            Color32::from_black_alpha(195),
        );
        p.galley(
            pill_rect.left_top() + Vec2::new(8.0, 3.0),
            galley,
            Color32::WHITE,
        );
    }
}

fn draw_yaw_gauge(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    offset: Option<f64>,
    comfort_zone: f64,
    full_angle: f64,
) {
    let span = 60.0f32;
    let width = ui.available_width().max(180.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::hover());
    let bar_y = rect.top() + 7.0;
    let bar = Rect::from_center_size(Pos2::new(rect.center().x, bar_y), Vec2::new(width, 6.0));
    let scale = width / (span * 2.0);
    let p = ui.painter();

    p.rect_filled(bar, CornerRadius::same(3), Color32::from_rgba_unmultiplied(196, 102, 98, 120));
    let amber_w = (full_angle as f32).min(span) * 2.0 * scale;
    p.rect_filled(
        Rect::from_center_size(bar.center(), Vec2::new(amber_w, 6.0)),
        CornerRadius::same(3),
        Color32::from_rgba_unmultiplied(209, 154, 64, 145),
    );
    let green_w = (comfort_zone as f32).min(span) * 2.0 * scale;
    p.rect_filled(
        Rect::from_center_size(bar.center(), Vec2::new(green_w, 6.0)),
        CornerRadius::same(3),
        Color32::from_rgba_unmultiplied(63, 125, 99, 175),
    );
    p.line_segment(
        [Pos2::new(bar.center().x, bar.top() - 1.5), Pos2::new(bar.center().x, bar.bottom() + 1.5)],
        Stroke::new(1.0, pal.gauge_center_tick),
    );

    if let Some(yaw) = offset {
        let clamped = (-yaw as f32).clamp(-span, span);
        let nx = bar.center().x + clamped * scale;
        let halo = Rect::from_center_size(Pos2::new(nx, bar_y), Vec2::new(6.0, 14.0));
        p.rect_filled(halo, CornerRadius::same(3), pal.bg_card);
        let needle = Rect::from_center_size(Pos2::new(nx, bar_y), Vec2::new(3.5, 11.5));
        p.rect_filled(needle, CornerRadius::same(2), pal.text_primary);
    }

    let lbl_y = bar.bottom() + 2.0;
    let left_g = p.layout_no_wrap("−60°".to_string(), FontId::monospace(8.5), pal.text_muted);
    let mid_g = p.layout_no_wrap("0°".to_string(), FontId::monospace(8.5), pal.text_muted);
    let right_g = p.layout_no_wrap("+60°".to_string(), FontId::monospace(8.5), pal.text_muted);
    p.galley(Pos2::new(bar.left(), lbl_y), left_g, pal.text_muted);
    p.galley(
        Pos2::new(bar.center().x - mid_g.size().x * 0.5, lbl_y),
        mid_g,
        pal.text_muted,
    );
    p.galley(
        Pos2::new(bar.right() - right_g.size().x, lbl_y),
        right_g,
        pal.text_muted,
    );
}

fn trigger_row(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    title: &str,
    value: &mut bool,
    tooltip: Option<&str>,
) -> bool {
    theme::row_header_toggle(ui, pal, title, value, tooltip)
}

fn labeled_slider(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    title: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    unit: &str,
) -> bool {
    let mut changed = false;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).size(11.5).color(pal.text_primary));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{}{}", value.round() as i32, unit))
                        .font(FontId::monospace(10.5))
                        .color(pal.text_secondary),
                );
            });
        });
        if theme::precision_slider(ui, pal, value, range, Some(1.0)) {
            changed = true;
        }
    });
    changed
}

fn open_camera_privacy_settings() {
    open_shell_target("ms-settings:privacy-webcam");
}

fn open_shell_target(target_url: &str) {
    let verb = to_wide("open");
    let target = to_wide(target_url);
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            None,
            None,
            SW_SHOW,
        );
    }
}

fn draw_update_banner(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    update_state: &UpdateUiState,
    actions: &mut PopoverActions,
) {
    match &update_state.status {
        UpdateStatus::Available(info)
            if update_state.dismissed_tag.as_deref() != Some(info.tag.as_str()) =>
        {
            egui::Frame::new()
                .fill(pal.accent_dim)
                .stroke(Stroke::new(1.0, pal.accent_border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 2.0).max(180.0));
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("Update available: v{}", info.version))
                                .size(11.5)
                                .strong()
                                .color(pal.text_primary),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if theme::ghost_button(ui, pal, "Later").clicked() {
                                actions.dismiss_update = true;
                            }
                            if theme::primary_button(ui, pal, "Update Now").clicked() {
                                actions.start_update = true;
                            }
                        });
                    });
                    if !info.notes.is_empty() {
                        theme::disclosure_row(
                            ui,
                            pal,
                            "update_banner_notes",
                            "What's New",
                            None,
                            false,
                            |ui| {
                                ui.label(
                                    RichText::new(&info.notes)
                                        .size(10.0)
                                        .color(pal.text_secondary),
                                );
                            },
                        );
                    }
                });
        }
        UpdateStatus::Downloading {
            info,
            downloaded,
            total,
        } => {
            theme::card(ui, pal, |ui| {
                let dl_mb = *downloaded as f64 / 1_048_576.0;
                let (frac, text) = match total {
                    Some(tot) if *tot > 0 => {
                        let f = (*downloaded as f32 / *tot as f32).clamp(0.0, 1.0);
                        let tot_mb = *tot as f64 / 1_048_576.0;
                        (
                            f,
                            format!("Downloading v{}... {dl_mb:.1} / {tot_mb:.1} MB", info.version),
                        )
                    }
                    _ => (0.25, format!("Downloading v{}... {dl_mb:.1} MB", info.version)),
                };
                ui.add(egui::ProgressBar::new(frac).fill(pal.accent).text(text));
            });
        }
        UpdateStatus::Installing(ver) => {
            egui::Frame::new()
                .fill(pal.accent_dim)
                .stroke(Stroke::new(1.0, pal.accent))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 2.0).max(180.0));
                    ui.label(
                        RichText::new(format!("Installing v{ver} and restarting SideEye..."))
                            .size(11.0)
                            .strong()
                            .color(pal.text_primary),
                    );
                });
        }
        _ => {}
    }
}

fn draw_updates_panel(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    settings: &mut Settings,
    update_state: &UpdateUiState,
    actions: &mut PopoverActions,
) {
    theme::subcard(ui, pal, |ui| {
        if trigger_row(
            ui,
            pal,
            "Check for updates on startup",
            &mut settings.auto_check_updates,
            Some("Automatically checks GitHub Releases when SideEye opens. Turn off for offline use."),
        ) {
            actions.settings_changed = true;
        }

        ui.label(
            RichText::new(format!("Installed version: v{CURRENT_VERSION}"))
                .size(10.0)
                .color(pal.text_secondary),
        );

        match &update_state.status {
            UpdateStatus::Checking => {
                ui.label(
                    RichText::new("Checking GitHub Releases...")
                        .size(10.0)
                        .color(pal.text_secondary),
                );
            }
            UpdateStatus::UpToDate => {
                ui.label(
                    RichText::new("You are on the latest version.")
                        .size(10.0)
                        .color(pal.accent),
                );
            }
            UpdateStatus::Available(info) => {
                ui.label(
                    RichText::new(format!("New version ready: v{}", info.version))
                        .size(10.0)
                        .color(pal.accent),
                );
            }
            UpdateStatus::Error(err) => {
                ui.label(
                    RichText::new(format!("Update check failed: {err}"))
                        .size(10.0)
                        .color(pal.danger),
                );
            }
            _ => {}
        }

        ui.horizontal(|ui| {
            if !matches!(
                update_state.status,
                UpdateStatus::Checking
                    | UpdateStatus::Downloading { .. }
                    | UpdateStatus::Installing(_)
            ) && theme::secondary_button(ui, pal, "Check for Updates").clicked()
            {
                actions.check_updates = true;
            }
            if let UpdateStatus::Available(info) = &update_state.status {
                if theme::primary_button(ui, pal, "Update Now").clicked() {
                    actions.start_update = true;
                }
                if theme::ghost_button(ui, pal, "Release Notes").clicked() {
                    open_shell_target(&info.html_url);
                }
            } else if theme::ghost_button(ui, pal, "GitHub Releases").clicked() {
                open_shell_target(RELEASES_PAGE_URL);
            }
        });
    });
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct PopoverWndState {
    shared: Rc<RefCell<SharedInput>>,
    hwnd: HWND,
}

fn load_exe_icon(hinst: windows::Win32::Foundation::HINSTANCE, size: i32) -> HICON {
    unsafe {
        LoadImageW(
            Some(hinst),
            PCWSTR(1usize as *const u16),
            IMAGE_ICON,
            size,
            size,
            LR_DEFAULTCOLOR,
        )
        .map(|h| HICON(h.0))
        .unwrap_or_default()
    }
}

fn create_popover_hwnd(shared: Rc<RefCell<SharedInput>>) -> Result<HWND, String> {
    unsafe {
        let hinst: windows::Win32::Foundation::HINSTANCE =
            GetModuleHandleW(None).unwrap_or_default().into();
        let big_sz = GetSystemMetrics(SM_CXICON).max(32);
        let small_sz = GetSystemMetrics(SM_CXSMICON).max(16);
        let hicon_big = load_exe_icon(hinst, big_sz);
        let hicon_sm = load_exe_icon(hinst, small_sz);

        let class_name = to_wide("SideEyePopoverWindow");
        let init_pal = ThemePalette::resolve(ThemeMode::System, system_uses_light_theme());
        let canvas_brush = CreateSolidBrush(COLORREF(init_pal.colorref));
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(popover_wndproc),
            hInstance: hinst,
            hIcon: hicon_big,
            hIconSm: hicon_sm,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: canvas_brush,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let title = to_wide("SideEye");
        let state = Box::new(PopoverWndState {
            shared,
            hwnd: HWND::default(),
        });
        let raw_state = Box::into_raw(state);

        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            DEFAULT_LOGICAL_WIDTH as i32,
            DEFAULT_LOGICAL_HEIGHT as i32,
            None,
            None,
            Some(hinst),
            Some(raw_state as *const _),
        )
        .map_err(|e| {
            drop(Box::from_raw(raw_state));
            format!("CreateWindowExW window: {e}")
        })?;

        (*raw_state).hwnd = hwnd;

        if !hicon_big.is_invalid() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(hicon_big.0 as isize)),
            );
        }
        if !hicon_sm.is_invalid() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_SMALL as usize)),
                Some(LPARAM(hicon_sm.0 as isize)),
            );
        }

        let dark: i32 = if init_pal.is_dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let disable_transitions: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &disable_transitions as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of_val(&corner) as u32,
        );

        Ok(hwnd)
    }
}

unsafe extern "system" fn popover_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, CREATESTRUCTW, GWLP_USERDATA, WM_NCCREATE,
        WM_NCDESTROY,
    };

    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopoverWndState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &*ptr;

    let dpi_scale = (GetDpiForWindow(hwnd) as f32 / 96.0).max(1.0);
    let pos_from_lparam = |lp: isize| -> Pos2 {
        let x = ((lp & 0xFFFF) as i16) as f32 / dpi_scale;
        let y = (((lp >> 16) & 0xFFFF) as i16) as f32 / dpi_scale;
        Pos2::new(x, y)
    };

    match msg {
        WM_SETCURSOR => {
            let hit = (lparam.0 & 0xFFFF) as u32;
            if hit == HTCLIENT {
                let icon = state.shared.borrow().client_cursor;
                if let Ok(hc) = LoadCursorW(None, egui_cursor_to_win32_id(icon)) {
                    SetCursor(Some(hc));
                }
                LRESULT(1)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_ENTERSIZEMOVE => {
            state.shared.borrow_mut().resizing_modal = true;
            SetTimer(Some(hwnd), RESIZE_TIMER_ID, 16, None);
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            let _ = KillTimer(Some(hwnd), RESIZE_TIMER_ID);
            state.shared.borrow_mut().resizing_modal = false;
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == RESIZE_TIMER_ID {
                let (resizing, ptr_opt, pending_size) = {
                    let mut s = state.shared.borrow_mut();
                    (s.resizing_modal, s.live_redraw_ptr, s.resized.take())
                };
                if resizing {
                    if let Some(pop_ptr) = ptr_opt {
                        let pop = &mut *pop_ptr;
                        if let Some((pw, ph)) = pending_size {
                            pop.resize_swapchain(pw, ph);
                        }
                        pop.render_cached_snapshot();
                    }
                }
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            mmi.ptMinTrackSize.x = (MIN_LOGICAL_WIDTH * dpi_scale).round() as i32;
            mmi.ptMinTrackSize.y = (MIN_LOGICAL_HEIGHT * dpi_scale).round() as i32;
            LRESULT(0)
        }
        WM_SIZE => {
            let (modal_redraw_ptr, w, h) = {
                let mut s = state.shared.borrow_mut();
                if wparam.0 == SIZE_MINIMIZED as usize {
                    s.minimized = true;
                    (None, 0, 0)
                } else {
                    s.minimized = false;
                    let w = (lparam.0 & 0xFFFF) as u32;
                    let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
                    if w > 0 && h > 0 {
                        if s.resizing_modal && s.live_redraw_ptr.is_some() {
                            (s.live_redraw_ptr, w, h)
                        } else {
                            s.resized = Some((w, h));
                            (None, w, h)
                        }
                    } else {
                        (None, 0, 0)
                    }
                }
            };
            if let Some(pop_ptr) = modal_redraw_ptr {
                let pop = &mut *pop_ptr;
                pop.resize_swapchain(w, h);
                pop.render_cached_snapshot();
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let _ = ValidateRect(Some(hwnd), None);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_NOTOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
            state.shared.borrow_mut().closed_requested = true;
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            state.shared.borrow_mut().system_theme_changed = true;
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            let mut rc = RECT::default();
            if GetClientRect(hwnd, &mut rc).is_ok() {
                let w = (rc.right - rc.left).max(1) as u32;
                let h = (rc.bottom - rc.top).max(1) as u32;
                state.shared.borrow_mut().resized = Some((w, h));
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let pos = pos_from_lparam(lparam.0);
            state
                .shared
                .borrow_mut()
                .events
                .push(Event::PointerMoved(pos));
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP => {
            let pos = pos_from_lparam(lparam.0);
            let button = if msg == WM_LBUTTONDOWN || msg == WM_LBUTTONUP {
                PointerButton::Primary
            } else {
                PointerButton::Secondary
            };
            let pressed = msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN;
            state
                .shared
                .borrow_mut()
                .events
                .push(Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
            state
                .shared
                .borrow_mut()
                .events
                .push(Event::MouseWheel {
                    unit: MouseWheelUnit::Line,
                    delta: Vec2::new(0.0, delta * 2.0),
                    phase: egui::TouchPhase::Move,
                    modifiers: Modifiers::NONE,
                });
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                if !ch.is_control() {
                    state
                        .shared
                        .borrow_mut()
                        .events
                        .push(Event::Text(ch.to_string()));
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let pressed = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let vk = wparam.0 as u32;
            let is_repeat = (lparam.0 & (1 << 30)) != 0;
            if pressed && !is_repeat {
                let modifiers = current_hotkey_modifiers();
                state
                    .shared
                    .borrow_mut()
                    .raw_keys
                    .push(RawKeyPress { vk, modifiers });
            }
            if msg == WM_KEYDOWN || msg == WM_KEYUP {
                if let Some(key) = vk_to_egui_key(vk) {
                    state.shared.borrow_mut().events.push(Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    });
                }
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn egui_cursor_to_win32_id(icon: egui::CursorIcon) -> PCWSTR {
    match icon {
        egui::CursorIcon::PointingHand => IDC_HAND,
        egui::CursorIcon::Text => IDC_IBEAM,
        egui::CursorIcon::ResizeHorizontal => IDC_SIZEWE,
        egui::CursorIcon::ResizeVertical => IDC_SIZENS,
        egui::CursorIcon::ResizeNeSw => IDC_SIZENESW,
        egui::CursorIcon::ResizeNwSe => IDC_SIZENWSE,
        egui::CursorIcon::Grab | egui::CursorIcon::Grabbing | egui::CursorIcon::Move => IDC_SIZEALL,
        egui::CursorIcon::NotAllowed | egui::CursorIcon::NoDrop => IDC_NO,
        _ => IDC_ARROW,
    }
}

fn current_hotkey_modifiers() -> u32 {
    unsafe {
        let mut m = 0u32;
        if (GetKeyState(0x11) & (0x8000u16 as i16)) != 0 {
            m |= MOD_FLAG_CTRL;
        }
        if (GetKeyState(0x12) & (0x8000u16 as i16)) != 0 {
            m |= MOD_FLAG_ALT;
        }
        if (GetKeyState(0x10) & (0x8000u16 as i16)) != 0 {
            m |= MOD_FLAG_SHIFT;
        }
        if ((GetKeyState(0x5B) | GetKeyState(0x5C)) & (0x8000u16 as i16)) != 0 {
            m |= MOD_FLAG_WIN;
        }
        m
    }
}

fn is_modifier_vk(vk: u32) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

fn vk_to_egui_key(vk: u32) -> Option<Key> {
    match vk {
        0x1B => Some(Key::Escape),
        0x0D => Some(Key::Enter),
        0x09 => Some(Key::Tab),
        0x20 => Some(Key::Space),
        0x08 => Some(Key::Backspace),
        0x2E => Some(Key::Delete),
        0x25 => Some(Key::ArrowLeft),
        0x26 => Some(Key::ArrowUp),
        0x27 => Some(Key::ArrowRight),
        0x28 => Some(Key::ArrowDown),
        _ => None,
    }
}

#[allow(clippy::type_complexity)]
fn create_d3d_for_hwnd(
    hwnd: HWND,
    width: u32,
    height: u32,
) -> Result<
    (
        ID3D11Device,
        ID3D11DeviceContext,
        IDCompositionDevice,
        IDCompositionTarget,
        IDCompositionVisual,
        IDXGISwapChain1,
        ID3D11RenderTargetView,
    ),
    String,
> {
    unsafe {
        let mut device = None;
        let mut context = None;
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
        let res = D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        );
        if res.is_err() {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                Default::default(),
                flags,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| format!("D3D11CreateDevice popover: {e}"))?;
        }
        let device = device.ok_or("popover D3D11 device null")?;
        let context = context.ok_or("popover D3D11 context null")?;

        let dxgi_dev: IDXGIDevice = device.cast().map_err(|e| format!("IDXGIDevice: {e}"))?;
        let adapter = dxgi_dev
            .GetAdapter()
            .map_err(|e| format!("GetAdapter: {e}"))?;
        let factory: IDXGIFactory2 = adapter
            .GetParent()
            .map_err(|e| format!("GetParent factory: {e}"))?;

        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width.max(1),
            Height: height.max(1),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: windows::Win32::Graphics::Dxgi::DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swap_chain = factory
            .CreateSwapChainForComposition(&device, &desc, None)
            .map_err(|e| format!("CreateSwapChainForComposition: {e}"))?;

        let dcomp_device: IDCompositionDevice = DCompositionCreateDevice(&dxgi_dev)
            .map_err(|e| format!("DCompositionCreateDevice popover: {e}"))?;
        let dcomp_target = dcomp_device
            .CreateTargetForHwnd(hwnd, true)
            .map_err(|e| format!("CreateTargetForHwnd popover: {e}"))?;
        let dcomp_visual = dcomp_device
            .CreateVisual()
            .map_err(|e| format!("CreateVisual popover: {e}"))?;
        dcomp_visual
            .SetContent(&swap_chain)
            .map_err(|e| format!("SetContent popover: {e}"))?;
        dcomp_target
            .SetRoot(&dcomp_visual)
            .map_err(|e| format!("SetRoot popover: {e}"))?;
        dcomp_device
            .Commit()
            .map_err(|e| format!("DComp Commit popover: {e}"))?;

        let backbuffer: ID3D11Texture2D = swap_chain
            .GetBuffer(0)
            .map_err(|e| format!("popover GetBuffer(0): {e}"))?;
        let mut rtv = None;
        device
            .CreateRenderTargetView(&backbuffer, None, Some(&mut rtv))
            .map_err(|e| format!("popover RTV: {e}"))?;

        Ok((
            device,
            context,
            dcomp_device,
            dcomp_target,
            dcomp_visual,
            swap_chain,
            rtv.unwrap(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sideeye_core::ShieldOutput;

    fn find_label_y(shape: &egui::epaint::Shape, needle: &str) -> Option<f32> {
        match shape {
            egui::epaint::Shape::Text(ts) => {
                if ts.galley.text() == needle {
                    Some(ts.pos.y + 8.0)
                } else {
                    None
                }
            }
            egui::epaint::Shape::Vec(vec) => vec.iter().find_map(|s| find_label_y(s, needle)),
            _ => None,
        }
    }

    #[test]
    fn clicking_authorized_faces_toggle_reports_actions_and_resizes_cleanly() {
        let mut pop = PopoverWindow::new(Instant::now()).expect("popover init");
        pop.show();
        let frame = vec![120u8; 640 * 480 * 3];
        pop.update_camera_frame(&frame, 640, 480);

        let mut settings = Settings::default();
        let mut enrolled = Vec::new();
        let output = ShieldOutput::CLEAR;

        let initial_phys_h = pop.current_phys_size.1;

        let mut raw_probe = RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(DEFAULT_LOGICAL_WIDTH, DEFAULT_LOGICAL_HEIGHT),
            )),
            ..Default::default()
        };
        raw_probe
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(pop.dpi_scale);

        let probe_out = pop.egui_ctx.run_ui(
            raw_probe,
            |ui| {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(pop.active_palette.bg_canvas)
                            .inner_margin(egui::Margin::same(12)),
                    )
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            ui.set_width(DEFAULT_LOGICAL_WIDTH - 24.0);
                            let _ = draw_popover_ui(
                                ui,
                                &mut settings.clone(),
                                &output,
                                &[],
                                &[],
                                &mut enrolled.clone(),
                                &EnrollmentProgress::default(),
                                None,
                                &CameraStatus::Active,
                                false,
                                None,
                                None,
                                &mut None,
                                &UpdateUiState::default(),
                            );
                        });
                    });
            },
        );
        let row_y = probe_out
            .shapes
            .iter()
            .find_map(|cs| find_label_y(&cs.shape, "Authorized faces only"))
            .expect("should locate Authorized faces only label");
        let switch_center = Pos2::new(pop.current_logical_width - 42.0, row_y);

        let _ = pop.render(
            &mut settings,
            &output,
            &[],
            &[],
            &mut enrolled,
            &EnrollmentProgress::default(),
            None,
            &CameraStatus::Active,
            false,
            &UpdateUiState::default(),
        );
        assert!(
            (pop.egui_ctx.pixels_per_point() - pop.dpi_scale).abs() < 1e-4,
            "egui_ctx pixels_per_point ({}) must match monitor dpi_scale ({})",
            pop.egui_ctx.pixels_per_point(),
            pop.dpi_scale
        );

        // Simulate a real click inside PopoverWindow::render on the "Authorized faces only" switch.
        {
            let mut s = pop.shared.borrow_mut();
            s.events.push(Event::PointerMoved(switch_center));
            s.events.push(Event::PointerButton {
                pos: switch_center,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            });
        }
        let press_actions = pop.render(
            &mut settings,
            &output,
            &[],
            &[],
            &mut enrolled,
            &EnrollmentProgress::default(),
            None,
            &CameraStatus::Active,
            false,
            &UpdateUiState::default(),
        );
        {
            let mut s = pop.shared.borrow_mut();
            s.events.push(Event::PointerButton {
                pos: switch_center,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            });
        }
        let release_actions = pop.render(
            &mut settings,
            &output,
            &[],
            &[],
            &mut enrolled,
            &EnrollmentProgress::default(),
            None,
            &CameraStatus::Active,
            false,
            &UpdateUiState::default(),
        );
        assert!(
            settings.authorized_faces_only,
            "clicking Authorized faces only switch in PopoverWindow should enable setting"
        );
        assert_eq!(
            press_actions.auth_toggled.or(release_actions.auth_toggled),
            Some(true),
            "PopoverWindow::render must emit auth_toggled == Some(true)"
        );
        assert!(
            press_actions.settings_changed || release_actions.settings_changed,
            "PopoverWindow::render must emit settings_changed == true"
        );

        // Test direct toggle_switch unit contract as well.
        let ctx = Context::default();
        let pal = &ThemePalette::LIGHT;
        let mut val = false;
        let _ = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(100.0, 40.0))),
                ..Default::default()
            },
            |ui| {
                let _ = theme::toggle_switch(ui, pal, &mut val);
            },
        );
        let mut reported_changed = false;
        let _ = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(100.0, 40.0))),
                events: vec![
                    Event::PointerMoved(Pos2::new(20.0, 15.0)),
                    Event::PointerButton {
                        pos: Pos2::new(20.0, 15.0),
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                reported_changed |= theme::toggle_switch(ui, pal, &mut val);
            },
        );
        let _ = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(100.0, 40.0))),
                events: vec![Event::PointerButton {
                    pos: Pos2::new(20.0, 15.0),
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                reported_changed |= theme::toggle_switch(ui, pal, &mut val);
            },
        );
        assert!(val, "toggle_switch should flip bool on click");
        assert!(
            reported_changed,
            "toggle_switch returned false even though value flipped! This prevented auth_toggled & settings_changed from firing"
        );

        // Also test live ResizeBuffers on WM_SIZE with visible window and camera texture during enrollment.
        let new_w = (460.0 * pop.dpi_scale).round() as u32;
        let new_h = (700.0 * pop.dpi_scale).round() as u32;
        pop.shared.borrow_mut().resized = Some((new_w, new_h));
        let enroll = EnrollmentProgress {
            active: true,
            label: "Face 1".to_string(),
            collected: 1,
            target: 16,
            ..Default::default()
        };
        let _ = pop.render(
            &mut settings,
            &output,
            &[],
            &[],
            &mut enrolled,
            &enroll,
            Some("Already enrolled as Kishor"),
            &CameraStatus::Active,
            false,
            &UpdateUiState::default(),
        );
        assert_eq!(pop.current_phys_size, (new_w, new_h));
        assert!(pop.current_phys_size.1 > initial_phys_h || pop.current_phys_size.1 >= 300);
        assert!(pop.rtv.is_some(), "rtv missing after live WM_SIZE resize");

        assert_eq!(format_proximity_label(0.018), "Close (~1.8% of frame)");
        assert_eq!(format_proximity_label(0.030), "Medium (~3.0% of frame)");
        assert_eq!(format_proximity_label(0.045), "Very Close (~4.5% of frame)");
        assert_eq!(format_gaze_cone_label(32.0), "±32° (Direct)");
        assert_eq!(format_dwell_label(0.8), "0.8s (Quick)");
        assert_eq!(format_dwell_label(1.5), "1.5s (Walk-by safe)");

        // Simulate WM_CLOSE (X button) hiding window into tray without quitting.
        pop.shared.borrow_mut().closed_requested = true;
        let sync_res = pop.sync_window_state();
        assert!(sync_res.closed);
        assert!(!sync_res.aborted_hotkey_recording);
        assert!(!pop.is_visible(), "WM_CLOSE must hide window to tray");
        pop.show();
        assert!(pop.is_visible());

        // Verify hotkey recording captures modifier+key and cancels on Esc.
        pop.recording_hotkey = Some(HotkeySlot::Recenter);
        pop.shared.borrow_mut().raw_keys.push(RawKeyPress {
            vk: b'R' as u32,
            modifiers: MOD_FLAG_CTRL | MOD_FLAG_SHIFT,
        });
        let hk_actions = pop.render(
            &mut settings,
            &output,
            &[],
            &[],
            &mut enrolled,
            &enroll,
            None,
            &CameraStatus::Active,
            false,
            &UpdateUiState::default(),
        );
        assert!(hk_actions.hotkeys_changed);
        assert_eq!(hk_actions.hotkey_recording_active, Some(false));
        assert_eq!(settings.hotkey_recenter.label, "Ctrl+Shift+R");
        assert!(pop.recording_hotkey.is_none());

        pop.recording_hotkey = Some(HotkeySlot::Pause);
        pop.shared.borrow_mut().raw_keys.push(RawKeyPress {
            vk: 0x1B,
            modifiers: 0,
        });
        let esc_actions = pop.render(
            &mut settings,
            &output,
            &[],
            &[],
            &mut enrolled,
            &enroll,
            None,
            &CameraStatus::Active,
            false,
            &UpdateUiState::default(),
        );
        assert!(!esc_actions.hotkeys_changed);
        assert_eq!(esc_actions.hotkey_recording_active, Some(false));
        assert_eq!(settings.hotkey_pause.label, "Ctrl+Alt+S");
    }

    #[test]
    fn live_resize_snapshot_and_cursor_mapping() {
        assert_eq!(
            egui_cursor_to_win32_id(egui::CursorIcon::Default),
            IDC_ARROW
        );
        assert_ne!(
            egui_cursor_to_win32_id(egui::CursorIcon::PointingHand),
            IDC_ARROW
        );
        assert_ne!(egui_cursor_to_win32_id(egui::CursorIcon::Text), IDC_ARROW);
        assert_eq!(BRAND_64_RGBA.len(), 64 * 64 * 4);
        let hinst: windows::Win32::Foundation::HINSTANCE =
            unsafe { GetModuleHandleW(None).unwrap_or_default().into() };
        assert!(!load_exe_icon(hinst, 32).is_invalid(), "winresource icon resource ID 1 must load");
        assert!(!load_exe_icon(hinst, 16).is_invalid(), "winresource small icon resource ID 1 must load");

        let mut pop = PopoverWindow::new(Instant::now()).expect("popover init");
        pop.show();
        let mut settings = Settings::default();
        let mut enrolled = Vec::new();
        let output = ShieldOutput::CLEAR;
        let _ = pop.render(
            &mut settings,
            &output,
            &[],
            &[],
            &mut enrolled,
            &EnrollmentProgress::default(),
            None,
            &CameraStatus::Active,
            false,
            &UpdateUiState::default(),
        );
        assert!(pop.cached_snapshot.is_some());

        // Simulate a modal WM_SIZE resize redraw without exiting PeekMessage loop.
        let new_w = (440.0 * pop.dpi_scale).round() as u32;
        let new_h = (680.0 * pop.dpi_scale).round() as u32;
        pop.resize_swapchain(new_w, new_h);
        pop.render_cached_snapshot();
        assert_eq!(pop.current_phys_size, (new_w, new_h));
        assert!(pop.rtv.is_some());
    }

    #[test]
    fn update_banner_renders_whats_new_and_triggers_actions() {
        let mut pop = PopoverWindow::new(Instant::now()).expect("popover init");
        pop.show();
        let mut settings = Settings::default();
        let mut enrolled = Vec::new();
        let output = ShieldOutput::CLEAR;
        let info = crate::updater::ReleaseInfo {
            tag: "v0.2.0".to_string(),
            version: "0.2.0".to_string(),
            notes: "- Fixed live resize\n- Added Windows installer".to_string(),
            html_url: "https://github.com/DoctorKishor/SideEye-Windows/releases/tag/v0.2.0"
                .to_string(),
            exe_url: "https://example.com/sideeye.exe".to_string(),
            exe_size: Some(25_000_000),
            sums_url: None,
        };
        let update_ui = UpdateUiState {
            status: UpdateStatus::Available(info),
            dismissed_tag: None,
        };

        let mut btn_center = None;
        let probe = pop.egui_ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(DEFAULT_LOGICAL_WIDTH, DEFAULT_LOGICAL_HEIGHT),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(Color32::from_rgb(28, 28, 30))
                            .inner_margin(egui::Margin::same(14)),
                    )
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            ui.set_width(DEFAULT_LOGICAL_WIDTH - 28.0);
                            let _ = draw_popover_ui(
                                ui,
                                &mut settings.clone(),
                                &output,
                                &[],
                                &[],
                                &mut enrolled.clone(),
                                &EnrollmentProgress::default(),
                                None,
                                &CameraStatus::Active,
                                false,
                                None,
                                None,
                                &mut None,
                                &update_ui,
                            );
                        });
                    });
            },
        );
        fn find_rect_center(shape: &egui::epaint::Shape, needle: &str) -> Option<Pos2> {
            match shape {
                egui::epaint::Shape::Text(ts) => {
                    if ts.galley.text() == needle {
                        Some(ts.pos + Vec2::new(14.0, 6.0))
                    } else {
                        None
                    }
                }
                egui::epaint::Shape::Vec(vec) => vec.iter().find_map(|s| find_rect_center(s, needle)),
                _ => None,
            }
        }
        for cs in &probe.shapes {
            if let Some(c) = find_rect_center(&cs.shape, "Update Now") {
                btn_center = Some(c);
            }
        }
        let click_pos = btn_center.expect("Update Now button should render in banner");

        let _ = pop.render(
            &mut settings,
            &output,
            &[],
            &[],
            &mut enrolled,
            &EnrollmentProgress::default(),
            None,
            &CameraStatus::Active,
            false,
            &update_ui,
        );
        {
            let mut s = pop.shared.borrow_mut();
            s.events.push(Event::PointerMoved(click_pos));
            s.events.push(Event::PointerButton {
                pos: click_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            });
        }
        let press = pop.render(
            &mut settings,
            &output,
            &[],
            &[],
            &mut enrolled,
            &EnrollmentProgress::default(),
            None,
            &CameraStatus::Active,
            false,
            &update_ui,
        );
        {
            let mut s = pop.shared.borrow_mut();
            s.events.push(Event::PointerButton {
                pos: click_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            });
        }
        let release = pop.render(
            &mut settings,
            &output,
            &[],
            &[],
            &mut enrolled,
            &EnrollmentProgress::default(),
            None,
            &CameraStatus::Active,
            false,
            &update_ui,
        );
        assert!(press.start_update || release.start_update);
        assert!(!release.check_updates);
    }

    #[test]
    fn comfort_zone_range_allows_up_to_60_degrees() {
        assert_eq!(COMFORT_ZONE_RANGE, 5.0..=60.0);
    }

    #[test]
    fn face_id_overlay_renders_sector_ticks_and_window_clear_toggle() {
        let mut settings = Settings::default();
        assert!(settings.keep_window_clear);
        let output = ShieldOutput::CLEAR;
        let mut enrolled = Vec::new();
        let enroll = EnrollmentProgress {
            active: true,
            label: "Face 1".to_string(),
            collected: 4,
            target: 60,
            face_id_sectors: 0x000F,
            smooth_dx: 0.5,
            smooth_dy: 0.0,
            target_angle_rad: Some(0.0),
            prompt: "Turn slowly right".to_string(),
            center_locked: true,
        };
        let update_ui = UpdateUiState::default();
        let ctx = Context::default();
        let mut switch_y = None;
        let mut switch_x = None;
        let mut found_prompt = false;
        let mut found_clear_label = false;

        fn scan_text(
            shape: &egui::epaint::Shape,
            needle: &str,
            out_pos: &mut Option<Pos2>,
        ) {
            match shape {
                egui::epaint::Shape::Text(ts) => {
                    if ts.galley.text().contains(needle) {
                        *out_pos = Some(ts.pos);
                    }
                }
                egui::epaint::Shape::Vec(vec) => {
                    for s in vec {
                        scan_text(s, needle, out_pos);
                    }
                }
                _ => {}
            }
        }

        let full = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 1000.0))),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = draw_popover_ui(
                        ui,
                        &mut settings,
                        &output,
                        &[],
                        &[],
                        &mut enrolled,
                        &enroll,
                        None,
                        &CameraStatus::Active,
                        false,
                        None,
                        None,
                        &mut None,
                        &update_ui,
                    );
                });
            },
        );
        for cs in &full.shapes {
            let mut p = None;
            scan_text(&cs.shape, "Turn slowly right", &mut p);
            if p.is_some() {
                found_prompt = true;
            }
            let mut clr = None;
            scan_text(&cs.shape, "Keep SideEye window clear", &mut clr);
            if let Some(pos) = clr {
                found_clear_label = true;
                switch_y = Some(pos.y + 8.0);
                switch_x = Some(330.0);
            }
        }
        assert!(found_prompt, "Face ID prompt pill should render inside preview");
        assert!(found_clear_label, "Keep SideEye window clear toggle row missing");

        let click = Pos2::new(switch_x.unwrap(), switch_y.unwrap());
        let mut clicked_actions = PopoverActions::default();
        for pressed in [true, false] {
            let _ = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 1000.0))),
                    events: vec![
                        Event::PointerMoved(click),
                        Event::PointerButton {
                            pos: click,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        clicked_actions = draw_popover_ui(
                            ui,
                            &mut settings,
                            &output,
                            &[],
                            &[],
                            &mut enrolled,
                            &enroll,
                            None,
                            &CameraStatus::Active,
                            false,
                            None,
                            None,
                            &mut None,
                            &update_ui,
                        );
                    });
                },
            );
        }
        assert!(clicked_actions.window_clear_changed);
        assert!(!settings.keep_window_clear);
    }

    #[test]
    fn face_id_circular_mask_60_ticks_and_battery_toggle() {
        let mut settings = Settings::default();
        assert!(settings.auto_battery_saver);
        let output = ShieldOutput::CLEAR;
        let mut enrolled = Vec::new();
        let enroll = EnrollmentProgress {
            active: true,
            label: "Face 1".to_string(),
            collected: 30,
            target: 60,
            face_id_sectors: (1u64 << 30) - 1,
            smooth_dx: 0.45,
            smooth_dy: -0.20,
            target_angle_rad: Some(std::f32::consts::PI),
            prompt: "Move your head slowly to complete the circle".to_string(),
            center_locked: true,
        };
        let update_ui = UpdateUiState::default();
        let ctx = Context::default();

        fn has_mesh(shape: &egui::epaint::Shape) -> bool {
            match shape {
                egui::epaint::Shape::Mesh(_) => true,
                egui::epaint::Shape::Vec(vec) => vec.iter().any(has_mesh),
                _ => false,
            }
        }
        fn find_text(shape: &egui::epaint::Shape, needle: &str) -> Option<Pos2> {
            match shape {
                egui::epaint::Shape::Text(ts) => {
                    if ts.galley.text().contains(needle) {
                        Some(ts.pos)
                    } else {
                        None
                    }
                }
                egui::epaint::Shape::Vec(vec) => vec.iter().find_map(|s| find_text(s, needle)),
                _ => None,
            }
        }

        let full = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 1000.0))),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = draw_popover_ui_with_power(
                        ui,
                        &ThemePalette::LIGHT,
                        &mut settings,
                        &output,
                        &[],
                        &[],
                        &mut enrolled,
                        &enroll,
                        None,
                        &CameraStatus::Active,
                        false,
                        None,
                        None,
                        &mut None,
                        &update_ui,
                        true,
                    );
                });
            },
        );
        let found_mask_mesh = full.shapes.iter().any(|cs| has_mesh(&cs.shape));
        let found_finish = full.shapes.iter().any(|cs| find_text(&cs.shape, "Finish").is_some());
        let found_battery_badge = full
            .shapes
            .iter()
            .any(|cs| find_text(&cs.shape, "Battery Saver").is_some());
        let toggle_pos = full
            .shapes
            .iter()
            .find_map(|cs| find_text(&cs.shape, "Auto energy saver on battery"));

        assert!(found_mask_mesh, "dark annulus Mesh mask should dim outside Face ID circle");
        assert!(!found_finish, "Finish shortcut must not appear when 60/60 completion is required");
        assert!(found_battery_badge, "Battery Saver indicator must show when unplugged");
        let tp = toggle_pos.expect("Auto energy saver on battery toggle missing");

        let click = Pos2::new(330.0, tp.y + 8.0);
        for pressed in [true, false] {
            let _ = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 1000.0))),
                    events: vec![
                        Event::PointerMoved(click),
                        Event::PointerButton {
                            pos: click,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = draw_popover_ui_with_power(
                            ui,
                            &ThemePalette::LIGHT,
                            &mut settings,
                            &output,
                            &[],
                            &[],
                            &mut enrolled,
                            &enroll,
                            None,
                            &CameraStatus::Active,
                            false,
                            None,
                            None,
                            &mut None,
                            &update_ui,
                            true,
                        );
                    });
                },
            );
        }
        assert!(!settings.auto_battery_saver);

        let tray_pos = full
            .shapes
            .iter()
            .find_map(|cs| find_text(&cs.shape, "Keep in tray on close"))
            .expect("Keep in tray on close toggle missing");
        let click_tray = Pos2::new(330.0, tray_pos.y + 8.0);
        for pressed in [true, false] {
            let _ = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 1000.0))),
                    events: vec![
                        Event::PointerMoved(click_tray),
                        Event::PointerButton {
                            pos: click_tray,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = draw_popover_ui_with_power(
                            ui,
                            &ThemePalette::LIGHT,
                            &mut settings,
                            &output,
                            &[],
                            &[],
                            &mut enrolled,
                            &enroll,
                            None,
                            &CameraStatus::Active,
                            false,
                            None,
                            None,
                            &mut None,
                            &update_ui,
                            true,
                        );
                    });
                },
            );
        }
        assert!(!settings.keep_in_tray_on_close);
    }

    #[test]
    fn grouped_cards_reticle_and_yaw_gauge_render_cleanly_at_min_width() {
        let ctx = Context::default();
        let pal = &ThemePalette::DARK;
        theme::configure_theme(&ctx, pal);
        let mut settings = Settings::default();
        settings.theme_mode = ThemeMode::Dark;
        let mut enrolled = Vec::new();
        let output = ShieldOutput::CLEAR;
        let faces = vec![
            DetectedFace {
                sample: sideeye_core::FaceSample::new(0.0, 0.0, 0.08),
                box_norm: [0.3, 0.25, 0.25, 0.35],
                kps_norm: [[0.38, 0.35]; 5],
            },
            DetectedFace {
                sample: sideeye_core::FaceSample::new(0.0, 0.0, 0.005),
                box_norm: [0.05, 0.1, 0.08, 0.08],
                kps_norm: [[0.09, 0.14]; 5],
            },
        ];
        let auth_tags = vec![
            FaceAuthTag::Authorized {
                label: "Face 1".to_string(),
                score: 0.72,
            },
            FaceAuthTag::Unchecked,
        ];
        settings.authorized_faces_only = true;
        enrolled.push(EnrolledFace {
            id: 1,
            label: "Face 1".to_string(),
            embedding: vec![1.0, 0.0],
            extra_embeddings: vec![],
        });

        let full = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(MIN_LOGICAL_WIDTH, 1400.0))),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(pal.bg_canvas).inner_margin(egui::Margin::same(12)))
                    .show(ui, |ui| {
                        let _ = draw_popover_ui_with_power(
                            ui,
                            pal,
                            &mut settings,
                            &output,
                            &faces,
                            &auth_tags,
                            &mut enrolled,
                            &EnrollmentProgress::default(),
                            None,
                            &CameraStatus::Active,
                            false,
                            None,
                            None,
                            &mut None,
                            &UpdateUiState::default(),
                            false,
                        );
                    });
            },
        );
        for expected in [
            "PROTECTION",
            "BEHAVIOR",
            "SENSITIVITY",
            "SYSTEM",
            "Appearance",
            "Light",
            "Dark",
            "System",
            "−60°",
            "0°",
            "+60°",
            "Face 1 (0.72)",
            "Passerby",
            "Recenter",
            "Pause",
            "Reset Defaults",
            "Quit",
        ] {
            assert!(
                full.shapes.iter().any(|cs| find_label_y(&cs.shape, expected).is_some()),
                "missing expected UI text: {expected}"
            );
        }
    }
}
