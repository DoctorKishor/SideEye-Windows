use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use egui::{
    Align, Color32, ColorImage, CornerRadius, Context, Event, FontId, Key, Layout, Modifiers,
    MouseWheelUnit, PointerButton, Pos2, RawInput, Rect, RichText, Sense, Stroke, TextureHandle,
    TextureOptions, Vec2,
};
use egui_directx11::{split_output, Renderer};
use sideeye_core::{ShieldOutput, ShieldReason};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11RenderTargetView,
    ID3D11Texture2D, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetForegroundWindow,
    SetWindowPos, ShowWindow, SystemParametersInfoW, HWND_TOPMOST, SPI_GETWORKAREA, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::camera::CameraStatus;
use crate::detector::DetectedFace;
use crate::settings::Settings;

const LOGICAL_WIDTH: f32 = 320.0;
const LOGICAL_HEIGHT: f32 = 574.0;

#[derive(Debug, Default)]
pub struct PopoverActions {
    pub settings_changed: bool,
    pub multi_monitor_changed: bool,
    pub autostart_changed: bool,
    pub recenter: bool,
    pub quit: bool,
}

#[derive(Default)]
struct SharedInput {
    events: Vec<Event>,
    deactivated: bool,
}

pub struct PopoverWindow {
    hwnd: HWND,
    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    swap_chain: IDXGISwapChain1,
    rtv: ID3D11RenderTargetView,
    egui_ctx: Context,
    renderer: Renderer,
    shared: Rc<RefCell<SharedInput>>,
    visible: bool,
    shown_at: Instant,
    start_instant: Instant,
    dpi_scale: f32,
    camera_tex: Option<TextureHandle>,
    mirrored_buf: Vec<u8>,
}

impl Drop for PopoverWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl PopoverWindow {
    pub fn new(start_instant: Instant) -> Result<Self, String> {
        let shared = Rc::new(RefCell::new(SharedInput::default()));
        let hwnd = create_popover_hwnd(Rc::clone(&shared))?;
        let dpi_scale = unsafe { (GetDpiForWindow(hwnd) as f32 / 96.0).max(1.0) };
        let phys_w = (LOGICAL_WIDTH * dpi_scale).round() as u32;
        let phys_h = (LOGICAL_HEIGHT * dpi_scale).round() as u32;

        let (device, context, swap_chain, rtv) = create_d3d_for_hwnd(hwnd, phys_w, phys_h)?;
        let renderer =
            Renderer::new(&device).map_err(|e| format!("egui-directx11 Renderer::new: {e}"))?;
        let egui_ctx = Context::default();
        configure_dark_theme(&egui_ctx);

        Ok(Self {
            hwnd,
            _device: device,
            context,
            swap_chain,
            rtv,
            egui_ctx,
            renderer,
            shared,
            visible: false,
            shown_at: Instant::now(),
            start_instant,
            dpi_scale,
            camera_tex: None,
            mirrored_buf: Vec::new(),
        })
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn has_pending_input(&self) -> bool {
        let s = self.shared.borrow();
        !s.events.is_empty() || s.deactivated
    }

    pub fn toggle(&mut self) {
        if self.visible {
            self.hide();
        } else {
            self.show();
        }
    }

    pub fn show(&mut self) {
        self.dpi_scale = unsafe { (GetDpiForWindow(self.hwnd) as f32 / 96.0).max(1.0) };
        let phys_w = (LOGICAL_WIDTH * self.dpi_scale).round() as i32;
        let phys_h = (LOGICAL_HEIGHT * self.dpi_scale).round() as i32;
        let margin = (12.0 * self.dpi_scale).round() as i32;

        let mut work = RECT::default();
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut RECT as *mut _),
                Default::default(),
            );
            let x = (work.right - phys_w - margin).max(work.left + margin);
            let y = (work.bottom - phys_h - margin).max(work.top + margin);
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                phys_w,
                phys_h,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }

        let mut s = self.shared.borrow_mut();
        s.deactivated = false;
        s.events.clear();
        self.visible = true;
        self.shown_at = Instant::now();
    }

    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.visible = false;
    }

    pub fn update_camera_frame(&mut self, rgb: &[u8], width: u32, height: u32) {
        let w = width as usize;
        let h = height as usize;
        if w == 0 || h == 0 || rgb.len() < w * h * 3 {
            return;
        }
        self.mirrored_buf.resize(w * h * 3, 0);
        // Mirror horizontally to match macOS AVCaptureVideoPreviewLayer.
        for row in 0..h {
            let src_row = &rgb[row * w * 3..(row + 1) * w * 3];
            let dst_row = &mut self.mirrored_buf[row * w * 3..(row + 1) * w * 3];
            for col in 0..w {
                let s = (w - 1 - col) * 3;
                let d = col * 3;
                dst_row[d] = src_row[s];
                dst_row[d + 1] = src_row[s + 1];
                dst_row[d + 2] = src_row[s + 2];
            }
        }
        let img = ColorImage::from_rgb([w, h], &self.mirrored_buf);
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

    pub fn render(
        &mut self,
        settings: &mut Settings,
        output: &ShieldOutput,
        faces: &[DetectedFace],
        camera_status: &CameraStatus,
    ) -> PopoverActions {
        let mut actions = PopoverActions::default();
        if !self.visible {
            return actions;
        }

        let events = {
            let mut s = self.shared.borrow_mut();
            if s.deactivated && self.shown_at.elapsed().as_millis() > 150 {
                s.deactivated = false;
                drop(s);
                self.hide();
                return actions;
            }
            s.deactivated = false;
            std::mem::take(&mut s.events)
        };

        let raw_input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(LOGICAL_WIDTH, LOGICAL_HEIGHT),
            )),
            time: Some(self.start_instant.elapsed().as_secs_f64()),
            events,
            ..Default::default()
        };

        let cam_tex_id = self.camera_tex.as_ref().map(|t| t.id());

        let full_output = self.egui_ctx.run_ui(raw_input, |ui| {
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(Color32::from_rgb(28, 28, 30))
                        .inner_margin(egui::Margin::same(14)),
                )
                .show(ui, |ui| {
                    ui.set_width(LOGICAL_WIDTH - 28.0);
                    actions = draw_popover_ui(
                        ui,
                        settings,
                        output,
                        faces,
                        camera_status,
                        cam_tex_id,
                    );
                });
        });

        let (mut renderer_output, _, _) = split_output(full_output);
        renderer_output.pixels_per_point = self.dpi_scale;

        unsafe {
            let clear = [28.0 / 255.0, 28.0 / 255.0, 30.0 / 255.0, 1.0];
            self.context.ClearRenderTargetView(&self.rtv, &clear);
            let _ = self.renderer.render(
                &self.context,
                &self.rtv,
                &self.egui_ctx,
                renderer_output,
            );
            let _ = self.swap_chain.Present(1, DXGI_PRESENT(0));
        }

        actions
    }
}

fn draw_popover_ui(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    output: &ShieldOutput,
    faces: &[DetectedFace],
    camera_status: &CameraStatus,
    cam_tex_id: Option<egui::TextureId>,
) -> PopoverActions {
    let mut actions = PopoverActions::default();
    ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);

    // 1. Header
    ui.horizontal(|ui| {
        draw_mini_eye(ui, settings.enabled, output.reason);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(
                RichText::new("SideEye")
                    .size(15.0)
                    .strong()
                    .color(Color32::WHITE),
            );
            ui.label(
                RichText::new(status_text(settings.enabled, camera_status, output))
                    .size(11.0)
                    .color(Color32::from_rgb(165, 165, 172)),
            );
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if toggle_switch(ui, &mut settings.enabled) {
                actions.settings_changed = true;
            }
        });
    });

    // 2. Camera preview or denied state
    if matches!(camera_status, CameraStatus::Unavailable(_)) && settings.enabled {
        let msg = match camera_status {
            CameraStatus::Unavailable(m) => m.as_str(),
            _ => "",
        };
        egui::Frame::new()
            .fill(Color32::from_rgb(38, 38, 42))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.set_min_size(Vec2::new(288.0, 120.0));
                ui.label(
                    RichText::new("SideEye needs the camera")
                        .size(13.0)
                        .strong()
                        .color(Color32::WHITE),
                );
                ui.label(
                    RichText::new(format!(
                        "Face tracking runs locally on this PC. ({msg})"
                    ))
                    .size(11.0)
                    .color(Color32::from_rgb(174, 174, 180)),
                );
                if ui.button("Open Camera Settings").clicked() {
                    open_camera_privacy_settings();
                }
            });
    } else {
        draw_camera_preview(ui, settings.enabled, faces, output.face_count, cam_tex_id);
        draw_yaw_gauge(
            ui,
            output.yaw_offset,
            settings.comfort_zone,
            settings.comfort_zone + settings.fade_distance,
        );
    }

    ui.separator();

    // 3. Triggers
    if trigger_row(ui, "I look away", &mut settings.look_away_enabled, None) {
        actions.settings_changed = true;
    }
    if trigger_row(ui, "I step away", &mut settings.absent_enabled, None) {
        actions.settings_changed = true;
    }
    if trigger_row(ui, "Someone else looks", &mut settings.intruder_enabled, None) {
        actions.settings_changed = true;
    }

    ui.separator();

    // 4. Blur & Windows behavior switches + sliders
    if trigger_row(
        ui,
        "Blur sweeps in as I turn",
        &mut settings.directional_blur,
        Some("On: the side of the screen you're turned toward stays readable. Off: whole screen blurs uniformly."),
    ) {
        actions.settings_changed = true;
    }
    if trigger_row(ui, "Multi-monitor", &mut settings.multi_monitor, None) {
        actions.settings_changed = true;
        actions.multi_monitor_changed = true;
    }
    if trigger_row(
        ui,
        "Start with Windows",
        &mut settings.start_with_windows,
        None,
    ) {
        actions.settings_changed = true;
        actions.autostart_changed = true;
    }

    if labeled_slider(ui, "Comfort zone", &mut settings.comfort_zone, 5.0..=30.0, "°") {
        actions.settings_changed = true;
    }
    if labeled_slider(
        ui,
        "Fade distance",
        &mut settings.fade_distance,
        5.0..=60.0,
        "°",
    ) {
        actions.settings_changed = true;
    }
    if labeled_slider(ui, "Blur strength", &mut settings.blur_strength, 16.0..=90.0, "") {
        actions.settings_changed = true;
    }

    ui.separator();

    // 5. Footer
    ui.horizontal(|ui| {
        if ui.button("Recenter").clicked() {
            actions.recenter = true;
        }
        let pause_label = if settings.enabled { "Pause" } else { "Resume" };
        if ui.button(pause_label).clicked() {
            settings.enabled = !settings.enabled;
            actions.settings_changed = true;
        }
        ui.label(
            RichText::new("Ctrl+Alt+C · S")
                .font(FontId::monospace(10.0))
                .color(Color32::from_rgb(115, 115, 122)),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Quit").clicked() {
                actions.quit = true;
            }
        });
    });

    actions
}

fn status_text(enabled: bool, cam: &CameraStatus, output: &ShieldOutput) -> &'static str {
    if !enabled {
        return "Paused · camera off";
    }
    if matches!(cam, CameraStatus::Unavailable(_)) {
        return "No camera · check privacy";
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

fn draw_mini_eye(ui: &mut egui::Ui, enabled: bool, reason: ShieldReason) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
    let p = ui.painter();
    let c = rect.center();
    let color = if !enabled {
        Color32::from_rgb(130, 130, 136)
    } else if reason == ShieldReason::Intruder {
        Color32::from_rgb(255, 69, 58)
    } else if reason != ShieldReason::None {
        Color32::from_rgb(255, 180, 0)
    } else {
        Color32::WHITE
    };
    p.circle_stroke(c, 10.0, Stroke::new(1.8, color));
    p.circle_filled(c, 4.0, color);
}

fn draw_camera_preview(
    ui: &mut egui::Ui,
    enabled: bool,
    faces: &[DetectedFace],
    face_count: usize,
    cam_tex_id: Option<egui::TextureId>,
) {
    let size = Vec2::new(288.0, 216.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(12), Color32::BLACK);

    if enabled {
        if let Some(tid) = cam_tex_id {
            p.image(
                tid,
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }

        // Primary face is largest area.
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
            let color = if Some(i) == primary_idx {
                Color32::from_rgb(52, 199, 89)
            } else {
                Color32::from_rgb(255, 59, 48)
            };
            p.rect_stroke(
                box_rect,
                CornerRadius::same(8),
                Stroke::new(2.0, color),
                egui::StrokeKind::Inside,
            );
        }

        // Top-left face count pill
        let label = if face_count == 1 {
            "1 face".to_string()
        } else {
            format!("{face_count} faces")
        };
        let galley = p.layout_no_wrap(label, FontId::monospace(10.0), Color32::WHITE);
        let pill_pos = Pos2::new(rect.left() + 8.0, rect.top() + 8.0);
        let pill_rect =
            Rect::from_min_size(pill_pos, galley.size() + Vec2::new(14.0, 6.0));
        p.rect_filled(
            pill_rect,
            CornerRadius::same(10),
            Color32::from_black_alpha(145),
        );
        p.galley(pill_pos + Vec2::new(7.0, 3.0), galley, Color32::WHITE);
    } else {
        let galley = p.layout_no_wrap(
            "Camera off".to_string(),
            FontId::proportional(12.0),
            Color32::from_white_alpha(155),
        );
        p.galley(rect.center() - galley.size() * 0.5, galley, Color32::WHITE);
    }
}

fn draw_yaw_gauge(
    ui: &mut egui::Ui,
    offset: Option<f64>,
    comfort_zone: f64,
    full_angle: f64,
) {
    let span = 60.0f32;
    let width = 288.0f32;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 14.0), Sense::hover());
    let bar = Rect::from_center_size(rect.center(), Vec2::new(width, 8.0));
    let scale = width / (span * 2.0);
    let p = ui.painter();

    p.rect_filled(
        bar,
        CornerRadius::same(4),
        Color32::from_rgba_unmultiplied(255, 59, 48, 90),
    );
    let amber_w = (full_angle as f32).min(span) * 2.0 * scale;
    p.rect_filled(
        Rect::from_center_size(bar.center(), Vec2::new(amber_w, 8.0)),
        CornerRadius::same(4),
        Color32::from_rgba_unmultiplied(255, 149, 0, 155),
    );
    let green_w = (comfort_zone as f32).min(span) * 2.0 * scale;
    p.rect_filled(
        Rect::from_center_size(bar.center(), Vec2::new(green_w, 8.0)),
        CornerRadius::same(4),
        Color32::from_rgba_unmultiplied(52, 199, 89, 195),
    );

    if let Some(yaw) = offset {
        let clamped = (-yaw as f32).clamp(-span, span);
        let nx = bar.center().x + clamped * scale;
        let needle = Rect::from_center_size(Pos2::new(nx, bar.center().y), Vec2::new(4.0, 14.0));
        p.rect_filled(needle, CornerRadius::same(2), Color32::WHITE);
    }
}

fn trigger_row(
    ui: &mut egui::Ui,
    title: &str,
    value: &mut bool,
    tooltip: Option<&str>,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let resp = ui.label(RichText::new(title).size(12.0).color(Color32::WHITE));
        if let Some(tip) = tooltip {
            resp.on_hover_text(tip);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if toggle_switch(ui, value) {
                changed = true;
            }
        });
    });
    changed
}

fn labeled_slider(
    ui: &mut egui::Ui,
    title: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    unit: &str,
) -> bool {
    let mut changed = false;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).size(11.0).color(Color32::WHITE));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{}{}", value.round() as i32, unit))
                        .font(FontId::monospace(11.0))
                        .color(Color32::from_rgb(174, 174, 180)),
                );
            });
        });
        ui.spacing_mut().slider_width = 288.0;
        if ui
            .add(egui::Slider::new(value, range).show_value(false))
            .changed()
        {
            changed = true;
        }
    });
    changed
}

fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> bool {
    let size = Vec2::new(34.0, 18.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
    }
    let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
    let bg = Color32::from_rgb(
        (58.0 + how_on * (52.0 - 58.0)) as u8,
        (58.0 + how_on * (199.0 - 58.0)) as u8,
        (60.0 + how_on * (89.0 - 60.0)) as u8,
    );
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(9), bg);
    let r = 7.0;
    let cx = egui::lerp(rect.left() + 9.0..=rect.right() - 9.0, how_on);
    p.circle_filled(Pos2::new(cx, rect.center().y), r, Color32::WHITE);
    response.changed()
}

fn configure_dark_theme(ctx: &Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = Color32::from_rgb(28, 28, 30);
    style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(54, 54, 58);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(72, 72, 78);
    style.visuals.widgets.active.bg_fill = Color32::from_rgb(10, 132, 255);
    style.visuals.selection.bg_fill = Color32::from_rgb(10, 132, 255);
    ctx.set_style_of(egui::Theme::Dark, style);
}

fn open_camera_privacy_settings() {
    let verb = to_wide("open");
    let target = to_wide("ms-settings:privacy-webcam");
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

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct PopoverWndState {
    shared: Rc<RefCell<SharedInput>>,
    hwnd: HWND,
}

fn create_popover_hwnd(shared: Rc<RefCell<SharedInput>>) -> Result<HWND, String> {
    unsafe {
        let hinst: windows::Win32::Foundation::HINSTANCE =
            GetModuleHandleW(None).unwrap_or_default().into();
        let class_name = to_wide("SideEyePopoverWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(popover_wndproc),
            hInstance: hinst,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let title = to_wide("SideEye");
        let state = Box::new(PopoverWndState {
            shared,
            hwnd: HWND::default(),
        });
        let raw_state = Box::into_raw(state);

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            320,
            574,
            None,
            None,
            Some(hinst),
            Some(raw_state as *const _),
        )
        .map_err(|e| {
            drop(Box::from_raw(raw_state));
            format!("CreateWindowExW popover: {e}")
        })?;

        (*raw_state).hwnd = hwnd;

        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as *const _,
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
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                state.shared.borrow_mut().deactivated = true;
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
        WM_KEYDOWN | WM_KEYUP => {
            let pressed = msg == WM_KEYDOWN;
            if let Some(key) = vk_to_egui_key(wparam.0 as u32) {
                state.shared.borrow_mut().events.push(Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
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

fn vk_to_egui_key(vk: u32) -> Option<Key> {
    match vk {
        0x1B => Some(Key::Escape),
        0x0D => Some(Key::Enter),
        0x09 => Some(Key::Tab),
        0x20 => Some(Key::Space),
        0x25 => Some(Key::ArrowLeft),
        0x26 => Some(Key::ArrowUp),
        0x27 => Some(Key::ArrowRight),
        0x28 => Some(Key::ArrowDown),
        _ => None,
    }
}

fn create_d3d_for_hwnd(
    hwnd: HWND,
    width: u32,
    height: u32,
) -> Result<(ID3D11Device, ID3D11DeviceContext, IDXGISwapChain1, ID3D11RenderTargetView), String> {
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
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: 0,
        };
        let swap_chain = factory
            .CreateSwapChainForHwnd(&device, hwnd, &desc, None, None)
            .map_err(|e| format!("CreateSwapChainForHwnd: {e}"))?;

        let backbuffer: ID3D11Texture2D = swap_chain
            .GetBuffer(0)
            .map_err(|e| format!("popover GetBuffer(0): {e}"))?;
        let mut rtv = None;
        device
            .CreateRenderTargetView(&backbuffer, None, Some(&mut rtv))
            .map_err(|e| format!("popover RTV: {e}"))?;

        Ok((device, context, swap_chain, rtv.unwrap()))
    }
}
