#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub mod installer;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use egui::{
    Align, Color32, ColorImage, Context, CornerRadius, Event, Key, Layout, Modifiers,
    MouseWheelUnit, PointerButton, Pos2, RawInput, Rect, RichText, Stroke, TextureHandle,
    TextureOptions, Vec2,
};
use egui_directx11::{split_output, Renderer};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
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
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetSystemMetrics, IsIconic, KillTimer, LoadCursorW, LoadImageW, MINMAXINFO, MSG,
    MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, PostQuitMessage, QS_ALLINPUT,
    RegisterClassExW, SIZE_MINIMIZED, SM_CXICON, SM_CXSMICON, SPI_GETWORKAREA, SWP_NOZORDER,
    SW_SHOW, SendMessageW, SetCursor, SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW,
    TranslateMessage, HICON, HTCLIENT, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, IDC_IBEAM,
    IMAGE_ICON, LR_DEFAULTCOLOR, WINDOW_EX_STYLE, WM_CHAR, WM_CLOSE, WM_DPICHANGED,
    WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR,
    WM_SETICON, WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_CAPTION, WS_MINIMIZEBOX, WS_OVERLAPPED,
    WS_SYSMENU, WS_THICKFRAME,
};

use installer::{
    default_portable_dir, default_regular_dir, launch_installed_app, perform_install,
    perform_uninstall, pick_folder_dialog, user_data_dir, InstallConfig, InstallMode,
    APP_VERSION, EMBEDDED_SIDEEYE,
};

const WINDOW_W: f32 = 520.0;
const WINDOW_H: f32 = 430.0;
const MIN_W: f32 = 460.0;
const MIN_H: f32 = 380.0;
const RESIZE_TIMER_ID: usize = 1;
const BRAND_64_RGBA: &[u8] = include_bytes!("../assets/brand_64.rgba");

#[derive(Debug, Clone, PartialEq, Eq)]
enum WizardScreen {
    ChooseMode,
    Configure,
    Installing,
    Finished(PathBuf),
    Error(String),
    UninstallPrompt,
    Uninstalling,
    Uninstalled,
}

#[derive(Default)]
struct SharedInput {
    events: Vec<Event>,
    resized: Option<(u32, u32)>,
    minimized: bool,
    closed: bool,
    client_cursor: egui::CursorIcon,
    live_redraw_ptr: Option<*mut SetupWindow>,
}

struct SetupWindow {
    hwnd: HWND,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    swap_chain: IDXGISwapChain1,
    rtv: Option<ID3D11RenderTargetView>,
    egui_ctx: Context,
    renderer: Renderer,
    brand_tex: TextureHandle,
    shared: Rc<RefCell<SharedInput>>,
    dpi_scale: f32,
    logical_w: f32,
    logical_h: f32,
    phys_size: (u32, u32),
    start: Instant,
    state: Rc<RefCell<WizardState>>,
}

struct WizardState {
    screen: WizardScreen,
    cfg: InstallConfig,
    folder_text: String,
    delete_user_data: bool,
    install_dir_for_uninstall: PathBuf,
    worker_rx: Option<Receiver<Result<PathBuf, String>>>,
    uninstall_rx: Option<Receiver<Result<(), String>>>,
    should_quit: bool,
}

impl WizardState {
    fn new(uninstall_mode: bool) -> Self {
        let cfg = InstallConfig::default();
        let folder_text = cfg.target_dir.to_string_lossy().to_string();
        let install_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(default_regular_dir);

        Self {
            screen: if uninstall_mode {
                WizardScreen::UninstallPrompt
            } else {
                WizardScreen::ChooseMode
            },
            cfg,
            folder_text,
            delete_user_data: false,
            install_dir_for_uninstall: install_dir,
            worker_rx: None,
            uninstall_rx: None,
            should_quit: false,
        }
    }
}

struct SetupWndUserData {
    shared: Rc<RefCell<SharedInput>>,
    hwnd: HWND,
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn loword(l: LPARAM) -> i16 {
    (l.0 & 0xFFFF) as i16
}

fn hiword(l: LPARAM) -> i16 {
    ((l.0 >> 16) & 0xFFFF) as i16
}

fn current_modifiers() -> Modifiers {
    unsafe {
        Modifiers {
            alt: (GetKeyState(0x12) as u16 & 0x8000) != 0,
            ctrl: (GetKeyState(0x11) as u16 & 0x8000) != 0,
            shift: (GetKeyState(0x10) as u16 & 0x8000) != 0,
            mac_cmd: false,
            command: (GetKeyState(0x11) as u16 & 0x8000) != 0,
        }
    }
}

fn vk_to_egui_key(vk: u32) -> Option<Key> {
    match vk {
        0x08 => Some(Key::Backspace),
        0x09 => Some(Key::Tab),
        0x0D => Some(Key::Enter),
        0x1B => Some(Key::Escape),
        0x20 => Some(Key::Space),
        0x25 => Some(Key::ArrowLeft),
        0x26 => Some(Key::ArrowUp),
        0x27 => Some(Key::ArrowRight),
        0x28 => Some(Key::ArrowDown),
        0x2E => Some(Key::Delete),
        0x30..=0x39 => Some(Key::from_name(&((vk as u8) as char).to_string())?),
        0x41..=0x5A => Some(Key::from_name(&((vk as u8) as char).to_string())?),
        _ => None,
    }
}

impl SetupWindow {
    fn new(uninstall_mode: bool) -> Result<Box<Self>, String> {
        let start = Instant::now();
        let shared = Rc::new(RefCell::new(SharedInput::default()));
        let class_name = to_wide("SideEyeSetupWindowClass");
        let title = to_wide(if uninstall_mode {
            "Uninstall SideEye"
        } else {
            "SideEye Setup"
        });
        let hinstance: windows::Win32::Foundation::HINSTANCE = unsafe {
            GetModuleHandleW(None)
                .map_err(|e| format!("GetModuleHandleW: {e}"))?
                .into()
        };

        let load_icon = |sz: i32| -> HICON {
            unsafe {
                LoadImageW(
                    Some(hinstance),
                    PCWSTR(1usize as *const u16),
                    IMAGE_ICON,
                    sz,
                    sz,
                    LR_DEFAULTCOLOR,
                )
                .map(|h| HICON(h.0))
                .unwrap_or_default()
            }
        };
        let big_icon = load_icon(unsafe { GetSystemMetrics(SM_CXICON).max(32) });
        let small_icon = load_icon(unsafe { GetSystemMetrics(SM_CXSMICON).max(16) });

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(setup_wndproc),
            hInstance: hinstance,
            hIcon: big_icon,
            hIconSm: small_icon,
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        unsafe { RegisterClassExW(&wc) };

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_THICKFRAME;
        let user_data = Box::into_raw(Box::new(SetupWndUserData {
            shared: Rc::clone(&shared),
            hwnd: HWND::default(),
        }));

        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                style,
                100,
                100,
                WINDOW_W as i32,
                WINDOW_H as i32,
                None,
                None,
                Some(hinstance),
                Some(user_data as *const _),
            )
            .map_err(|e| format!("CreateWindowExW: {e}"))?
        };
        unsafe {
            (*user_data).hwnd = hwnd;
            if !big_icon.is_invalid() {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_BIG as usize)),
                    Some(LPARAM(big_icon.0 as isize)),
                );
            }
            if !small_icon.is_invalid() {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_SMALL as usize)),
                    Some(LPARAM(small_icon.0 as isize)),
                );
            }
            let dark: u32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const u32 as *const _,
                4,
            );
            let corner: u32 = DWMWCP_ROUND.0 as u32;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const u32 as *const _,
                4,
            );
        }

        let dpi_scale = unsafe { (GetDpiForWindow(hwnd) as f32 / 96.0).max(1.0) };
        let phys_w = (WINDOW_W * dpi_scale).round() as u32;
        let phys_h = (WINDOW_H * dpi_scale).round() as u32;

        // Center on work area
        unsafe {
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: phys_w as i32,
                bottom: phys_h as i32,
            };
            let _ = AdjustWindowRectExForDpi(&mut rect, style, false, WINDOW_EX_STYLE(0), (96.0 * dpi_scale) as u32);
            let outer_w = rect.right - rect.left;
            let outer_h = rect.bottom - rect.top;
            let mut work = RECT::default();
            let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut work as *mut _ as *mut _), Default::default());
            let x = work.left + ((work.right - work.left) - outer_w) / 2;
            let y = work.top + ((work.bottom - work.top) - outer_h) / 2;
            let _ = SetWindowPos(hwnd, None, x, y, outer_w, outer_h, SWP_NOZORDER);
            let _ = ShowWindow(hwnd, SW_SHOW);
        }

        let (device, context, swap_chain, rtv) = create_d3d11(hwnd, phys_w, phys_h)?;
        let egui_ctx = Context::default();
        egui_ctx.set_pixels_per_point(dpi_scale);
        let brand_tex = egui_ctx.load_texture(
            "setup_brand_logo",
            ColorImage::from_rgba_unmultiplied([64, 64], BRAND_64_RGBA),
            TextureOptions::LINEAR,
        );
        let renderer = Renderer::new(&device)
            .map_err(|e| format!("egui_directx11 Renderer::new: {e:?}"))?;

        let mut win = Box::new(Self {
            hwnd,
            device,
            context,
            swap_chain,
            rtv: Some(rtv),
            egui_ctx,
            renderer,
            brand_tex,
            shared,
            dpi_scale,
            logical_w: WINDOW_W,
            logical_h: WINDOW_H,
            phys_size: (phys_w, phys_h),
            start,
            state: Rc::new(RefCell::new(WizardState::new(uninstall_mode))),
        });
        let raw_ptr: *mut SetupWindow = &mut *win;
        win.shared.borrow_mut().live_redraw_ptr = Some(raw_ptr);
        Ok(win)
    }

    fn resize_swapchain(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 || (w, h) == self.phys_size {
            return;
        }
        self.phys_size = (w, h);
        self.logical_w = w as f32 / self.dpi_scale;
        self.logical_h = h as f32 / self.dpi_scale;
        self.rtv = None;
        unsafe {
            let _ = self.swap_chain.ResizeBuffers(
                0,
                w,
                h,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                Default::default(),
            );
            if let Ok(tex) = self.swap_chain.GetBuffer::<ID3D11Texture2D>(0) {
                let mut new_rtv = None;
                if self.device.CreateRenderTargetView(&tex, None, Some(&mut new_rtv)).is_ok() {
                    self.rtv = new_rtv;
                }
            }
        }
    }

    fn render_frame(&mut self, with_events: bool) -> bool {
        let resized = {
            let mut s = self.shared.borrow_mut();
            (s.resized.take(), s.minimized, s.closed)
        };
        if let Some((w, h)) = resized.0 {
            self.resize_swapchain(w, h);
        }
        if resized.2 {
            return false;
        }
        if resized.1 {
            return true;
        }

        let events = if with_events {
            std::mem::take(&mut self.shared.borrow_mut().events)
        } else {
            Vec::new()
        };

        let live_dpi = unsafe { (GetDpiForWindow(self.hwnd) as f32 / 96.0).max(1.0) };
        if (live_dpi - self.dpi_scale).abs() > 0.001 {
            self.dpi_scale = live_dpi;
            self.logical_w = self.phys_size.0 as f32 / self.dpi_scale;
            self.logical_h = self.phys_size.1 as f32 / self.dpi_scale;
        }
        self.egui_ctx.set_pixels_per_point(self.dpi_scale);

        let mut raw_input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(self.logical_w, self.logical_h),
            )),
            time: Some(self.start.elapsed().as_secs_f64()),
            events,
            ..Default::default()
        };
        raw_input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(self.dpi_scale);

        let hwnd = self.hwnd;
        let brand_tex_id = self.brand_tex.id();
        let state_ref = Rc::clone(&self.state);
        let full_output = self.egui_ctx.run_ui(raw_input, |ui| {
            let mut st = state_ref.borrow_mut();
            poll_workers(&mut st);
            draw_wizard_ui(ui, hwnd, brand_tex_id, &mut st);
        });

        self.shared.borrow_mut().client_cursor = full_output.platform_output.cursor_icon;
        let (mut renderer_output, _, _) = split_output(full_output);
        renderer_output.pixels_per_point = self.dpi_scale;
        if let Some(rtv) = self.rtv.as_ref() {
            unsafe {
                let clear = [28.0 / 255.0, 28.0 / 255.0, 30.0 / 255.0, 1.0];
                self.context.ClearRenderTargetView(rtv, &clear);
                let _ = self
                    .renderer
                    .render(&self.context, rtv, &self.egui_ctx, renderer_output);
                let _ = self.swap_chain.Present(0, DXGI_PRESENT(0));
            }
        }

        !self.state.borrow().should_quit
    }
}

impl Drop for SetupWindow {
    fn drop(&mut self) {
        self.shared.borrow_mut().live_redraw_ptr = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), RESIZE_TIMER_ID);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn poll_workers(st: &mut WizardState) {
    let install_done = if let Some(rx) = st.worker_rx.as_ref() {
        rx.try_recv().ok()
    } else {
        None
    };
    if let Some(res) = install_done {
        st.worker_rx = None;
        match res {
            Ok(exe_path) => st.screen = WizardScreen::Finished(exe_path),
            Err(err) => st.screen = WizardScreen::Error(err),
        }
    }

    let uninstall_done = if let Some(rx) = st.uninstall_rx.as_ref() {
        rx.try_recv().ok()
    } else {
        None
    };
    if let Some(res) = uninstall_done {
        st.uninstall_rx = None;
        match res {
            Ok(()) => st.screen = WizardScreen::Uninstalled,
            Err(err) => st.screen = WizardScreen::Error(err),
        }
    }
}

fn start_install_worker(st: &mut WizardState) {
    st.cfg.target_dir = PathBuf::from(st.folder_text.trim());
    let cfg = st.cfg.clone();
    let (tx, rx) = mpsc::channel();
    st.worker_rx = Some(rx);
    st.screen = WizardScreen::Installing;
    std::thread::spawn(move || {
        let res = perform_install(&cfg, EMBEDDED_SIDEEYE, None, true);
        let _ = tx.send(res);
    });
}

fn start_uninstall_worker(st: &mut WizardState) {
    let dir = st.install_dir_for_uninstall.clone();
    let delete_data = st.delete_user_data;
    let (tx, rx) = mpsc::channel();
    st.uninstall_rx = Some(rx);
    st.screen = WizardScreen::Uninstalling;
    std::thread::spawn(move || {
        let res = perform_uninstall(&dir, delete_data, None, true);
        let _ = tx.send(res);
    });
}

fn draw_wizard_ui(
    ui: &mut egui::Ui,
    hwnd: HWND,
    brand_tex_id: egui::TextureId,
    st: &mut WizardState,
) {
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(Color32::from_rgb(28, 28, 30))
                .inner_margin(egui::Margin::same(22)),
        )
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);

            // Header
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(36.0), egui::Sense::hover());
                ui.painter().image(
                    brand_tex_id,
                    rect,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(
                        RichText::new(format!("SideEye for Windows  v{APP_VERSION}"))
                            .size(16.0)
                            .strong()
                            .color(Color32::WHITE),
                    );
                    ui.label(
                        RichText::new("Automatic privacy screen powered by your webcam")
                            .size(11.5)
                            .color(Color32::from_rgb(165, 165, 174)),
                    );
                });
            });

            ui.separator();

            match st.screen.clone() {
                WizardScreen::ChooseMode => {
                    ui.label(
                        RichText::new("How would you like to use SideEye?")
                            .size(14.0)
                            .strong()
                            .color(Color32::WHITE),
                    );

                    mode_card(
                        ui,
                        "Regular Install (Recommended)",
                        "Installs SideEye to your personal Programs folder (no administrator prompt). Adds Start Menu & optional Desktop shortcuts, and lets you uninstall anytime from Windows Settings.",
                        st.cfg.mode == InstallMode::Regular,
                        || {
                            st.cfg.mode = InstallMode::Regular;
                            st.cfg.target_dir = default_regular_dir();
                            st.folder_text = st.cfg.target_dir.to_string_lossy().to_string();
                        },
                    );

                    mode_card(
                        ui,
                        "Portable Install",
                        "Places just a single sideeye.exe file in any folder or USB drive you pick. Makes zero changes to Windows menus, startup, or Settings.",
                        st.cfg.mode == InstallMode::Portable,
                        || {
                            st.cfg.mode = InstallMode::Portable;
                            st.cfg.target_dir = default_portable_dir();
                            st.folder_text = st.cfg.target_dir.to_string_lossy().to_string();
                        },
                    );

                    ui.with_layout(Layout::bottom_up(Align::RIGHT), |ui| {
                        ui.horizontal(|ui| {
                            if primary_button(ui, "Next  >") {
                                st.screen = WizardScreen::Configure;
                            }
                            if ui.button("Cancel").clicked() {
                                st.should_quit = true;
                            }
                        });
                    });
                }
                WizardScreen::Configure => {
                    let heading = if st.cfg.mode == InstallMode::Regular {
                        "Regular Install Options"
                    } else {
                        "Portable Folder"
                    };
                    ui.label(
                        RichText::new(heading)
                            .size(14.0)
                            .strong()
                            .color(Color32::WHITE),
                    );

                    ui.label(
                        RichText::new("Install folder:")
                            .size(12.0)
                            .color(Color32::from_rgb(205, 205, 212)),
                    );
                    ui.horizontal(|ui| {
                        let edit_w = (ui.available_width() - 90.0).max(200.0);
                        ui.add_sized(
                            [edit_w, 26.0],
                            egui::TextEdit::singleline(&mut st.folder_text),
                        );
                        if ui.button("Browse...").clicked() {
                            let cur = PathBuf::from(st.folder_text.trim());
                            if let Some(picked) = pick_folder_dialog(hwnd, Some(&cur)) {
                                let final_dir = if picked
                                    .file_name()
                                    .is_some_and(|n| n.eq_ignore_ascii_case("SideEye"))
                                {
                                    picked
                                } else {
                                    picked.join("SideEye")
                                };
                                st.folder_text = final_dir.to_string_lossy().to_string();
                            }
                        }
                    });

                    ui.add_space(4.0);
                    if st.cfg.mode == InstallMode::Regular {
                        ui.checkbox(
                            &mut st.cfg.create_desktop_shortcut,
                            "Create a Desktop shortcut",
                        );
                        ui.checkbox(
                            &mut st.cfg.start_with_windows,
                            "Start SideEye automatically when I sign in to Windows",
                        );
                        ui.checkbox(&mut st.cfg.launch_after, "Open SideEye after setup finishes");
                    } else {
                        ui.label(
                            RichText::new("Only sideeye.exe will be saved in this folder. You can move or delete it anytime.")
                                .size(11.5)
                                .color(Color32::from_rgb(165, 165, 174)),
                        );
                        ui.checkbox(&mut st.cfg.launch_after, "Open SideEye right after extracting");
                    }

                    ui.with_layout(Layout::bottom_up(Align::RIGHT), |ui| {
                        ui.horizontal(|ui| {
                            let action_label = if st.cfg.mode == InstallMode::Regular {
                                "Install"
                            } else {
                                "Extract"
                            };
                            if !st.folder_text.trim().is_empty() && primary_button(ui, action_label)
                            {
                                start_install_worker(st);
                            }
                            if ui.button("<  Back").clicked() {
                                st.screen = WizardScreen::ChooseMode;
                            }
                            if ui.button("Cancel").clicked() {
                                st.should_quit = true;
                            }
                        });
                    });
                }
                WizardScreen::Installing => {
                    ui.add_space(20.0);
                    ui.label(
                        RichText::new("Setting up SideEye...")
                            .size(14.0)
                            .strong()
                            .color(Color32::WHITE),
                    );
                    ui.add(egui::ProgressBar::new(0.65).text("Copying SideEye and finishing setup..."));
                }
                WizardScreen::Finished(exe_path) => {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("SideEye is ready!")
                            .size(16.0)
                            .strong()
                            .color(Color32::from_rgb(72, 214, 112)),
                    );
                    ui.label(
                        RichText::new(format!("Saved to: {}", exe_path.display()))
                            .size(11.5)
                            .color(Color32::from_rgb(200, 200, 208)),
                    );
                    if st.cfg.mode == InstallMode::Regular {
                        ui.label(
                            RichText::new("A Start Menu shortcut has been added, and you can uninstall anytime from Windows Settings → Apps.")
                                .size(11.5)
                                .color(Color32::from_rgb(165, 165, 174)),
                        );
                    }

                    ui.with_layout(Layout::bottom_up(Align::RIGHT), |ui| {
                        let finish_label = if st.cfg.launch_after {
                            "Finish & Open SideEye"
                        } else {
                            "Finish"
                        };
                        if primary_button(ui, finish_label) {
                            if st.cfg.launch_after {
                                let _ = launch_installed_app(&exe_path);
                            }
                            st.should_quit = true;
                        }
                    });
                }
                WizardScreen::Error(err) => {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Setup could not finish")
                            .size(15.0)
                            .strong()
                            .color(Color32::from_rgb(255, 110, 100)),
                    );
                    ui.label(
                        RichText::new(&err)
                            .size(11.5)
                            .color(Color32::from_rgb(220, 220, 226)),
                    );
                    ui.with_layout(Layout::bottom_up(Align::RIGHT), |ui| {
                        ui.horizontal(|ui| {
                            if primary_button(ui, "Close") {
                                st.should_quit = true;
                            }
                            if ui.button("<  Back").clicked() {
                                st.screen = WizardScreen::Configure;
                            }
                        });
                    });
                }
                WizardScreen::UninstallPrompt => {
                    ui.label(
                        RichText::new("Remove SideEye from this PC?")
                            .size(14.5)
                            .strong()
                            .color(Color32::WHITE),
                    );
                    ui.label(
                        RichText::new(format!(
                            "Folder: {}",
                            st.install_dir_for_uninstall.display()
                        ))
                        .size(11.5)
                        .color(Color32::from_rgb(185, 185, 194)),
                    );
                    ui.checkbox(
                        &mut st.delete_user_data,
                        format!(
                            "Also delete saved authorized faces and preferences ({})",
                            user_data_dir().display()
                        ),
                    );
                    ui.with_layout(Layout::bottom_up(Align::RIGHT), |ui| {
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Uninstall").color(Color32::WHITE),
                                    )
                                    .fill(Color32::from_rgb(210, 62, 62)),
                                )
                                .clicked()
                            {
                                start_uninstall_worker(st);
                            }
                            if ui.button("Cancel").clicked() {
                                st.should_quit = true;
                            }
                        });
                    });
                }
                WizardScreen::Uninstalling => {
                    ui.add_space(20.0);
                    ui.label(
                        RichText::new("Removing SideEye...")
                            .size(14.0)
                            .strong()
                            .color(Color32::WHITE),
                    );
                    ui.add(egui::ProgressBar::new(0.75).text("Removing shortcuts and files..."));
                }
                WizardScreen::Uninstalled => {
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("SideEye has been uninstalled.")
                            .size(15.5)
                            .strong()
                            .color(Color32::from_rgb(72, 214, 112)),
                    );
                    ui.with_layout(Layout::bottom_up(Align::RIGHT), |ui| {
                        if primary_button(ui, "Done") {
                            st.should_quit = true;
                        }
                    });
                }
            }
        });
}

fn mode_card(
    ui: &mut egui::Ui,
    title: &str,
    description: &str,
    selected: bool,
    on_select: impl FnOnce(),
) {
    let fill = if selected {
        Color32::from_rgb(32, 48, 70)
    } else {
        Color32::from_rgb(38, 38, 42)
    };
    let stroke = if selected {
        Stroke::new(1.5, Color32::from_rgb(64, 145, 238))
    } else {
        Stroke::new(1.0, Color32::from_rgb(62, 62, 68))
    };

    let card_w = (ui.available_width() - 2.0).max(260.0);
    let mut radio_clicked = false;
    let resp = egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width((card_w - 26.0).max(220.0));
            ui.horizontal(|ui| {
                radio_clicked = ui.radio(selected, "").clicked();
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.label(RichText::new(title).size(13.0).strong().color(Color32::WHITE));
                    ui.label(
                        RichText::new(description)
                            .size(11.0)
                            .color(Color32::from_rgb(185, 185, 192)),
                    );
                });
            });
        })
        .response
        .interact(egui::Sense::click());

    if resp.clicked() || radio_clicked {
        on_select();
    }
}

fn primary_button(ui: &mut egui::Ui, label: &str) -> bool {
    ui.add(
        egui::Button::new(RichText::new(label).color(Color32::WHITE))
            .fill(Color32::from_rgb(46, 125, 220))
            .min_size(Vec2::new(88.0, 28.0)),
    )
    .clicked()
}

fn create_d3d11(
    hwnd: HWND,
    w: u32,
    h: u32,
) -> Result<(ID3D11Device, ID3D11DeviceContext, IDXGISwapChain1, ID3D11RenderTargetView), String> {
    let mut device = None;
    let mut context = None;
    unsafe {
        if D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .is_err()
        {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| format!("D3D11CreateDevice: {e}"))?;
        }
    }
    let device = device.ok_or("no D3D11 device")?;
    let context = context.ok_or("no D3D11 context")?;
    let dxgi_dev: IDXGIDevice = device.cast().map_err(|e| format!("cast IDXGIDevice: {e}"))?;
    let adapter = unsafe { dxgi_dev.GetAdapter().map_err(|e| format!("GetAdapter: {e}"))? };
    let factory: IDXGIFactory2 =
        unsafe { adapter.GetParent().map_err(|e| format!("GetParent: {e}"))? };

    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: w.max(1),
        Height: h.max(1),
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        ..Default::default()
    };
    let swap_chain = unsafe {
        factory
            .CreateSwapChainForHwnd(&device, hwnd, &desc, None, None)
            .map_err(|e| format!("CreateSwapChainForHwnd: {e}"))?
    };
    let tex: ID3D11Texture2D = unsafe { swap_chain.GetBuffer(0).map_err(|e| format!("GetBuffer: {e}"))? };
    let mut rtv = None;
    unsafe {
        device
            .CreateRenderTargetView(&tex, None, Some(&mut rtv))
            .map_err(|e| format!("CreateRenderTargetView: {e}"))?;
    }
    Ok((device, context, swap_chain, rtv.unwrap()))
}

unsafe extern "system" fn setup_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{
        CREATESTRUCTW, GWLP_USERDATA, GetWindowLongPtrW, SetWindowLongPtrW, WM_NCCREATE,
        WM_NCDESTROY,
    };

    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SetupWndUserData;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let data = &*ptr;
    let dpi_scale = (GetDpiForWindow(hwnd) as f32 / 96.0).max(1.0);
    let to_pos = |lp: LPARAM| -> Pos2 {
        Pos2::new(
            loword(lp) as f32 / dpi_scale,
            hiword(lp) as f32 / dpi_scale,
        )
    };

    match msg {
        WM_CLOSE => {
            data.shared.borrow_mut().closed = true;
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            mmi.ptMinTrackSize.x = (MIN_W * dpi_scale).round() as i32;
            mmi.ptMinTrackSize.y = (MIN_H * dpi_scale).round() as i32;
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let hit = (lparam.0 & 0xFFFF) as u16 as u32;
            if hit == HTCLIENT {
                let icon = data.shared.borrow().client_cursor;
                let id = match icon {
                    egui::CursorIcon::PointingHand => IDC_HAND,
                    egui::CursorIcon::Text => IDC_IBEAM,
                    _ => IDC_ARROW,
                };
                if let Ok(hcur) = LoadCursorW(None, id) {
                    SetCursor(Some(hcur));
                }
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ENTERSIZEMOVE => {
            let _ = SetTimer(Some(hwnd), RESIZE_TIMER_ID, 16, None);
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            let _ = KillTimer(Some(hwnd), RESIZE_TIMER_ID);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == RESIZE_TIMER_ID => {
            if let Some(win_ptr) = data.shared.borrow().live_redraw_ptr {
                let _ = (*win_ptr).render_frame(false);
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let mut s = data.shared.borrow_mut();
            if wparam.0 as u32 == SIZE_MINIMIZED || IsIconic(hwnd).as_bool() {
                s.minimized = true;
            } else {
                s.minimized = false;
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let w = (rc.right - rc.left).max(1) as u32;
                let h = (rc.bottom - rc.top).max(1) as u32;
                s.resized = Some((w, h));
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let suggested = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER,
            );
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            data.shared
                .borrow_mut()
                .events
                .push(Event::PointerMoved(to_pos(lparam)));
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            data.shared.borrow_mut().events.push(Event::PointerButton {
                pos: to_pos(lparam),
                button: PointerButton::Primary,
                pressed: true,
                modifiers: current_modifiers(),
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            data.shared.borrow_mut().events.push(Event::PointerButton {
                pos: to_pos(lparam),
                button: PointerButton::Primary,
                pressed: false,
                modifiers: current_modifiers(),
            });
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            data.shared.borrow_mut().events.push(Event::PointerButton {
                pos: to_pos(lparam),
                button: PointerButton::Secondary,
                pressed: true,
                modifiers: current_modifiers(),
            });
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            data.shared.borrow_mut().events.push(Event::PointerButton {
                pos: to_pos(lparam),
                button: PointerButton::Secondary,
                pressed: false,
                modifiers: current_modifiers(),
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
            data.shared.borrow_mut().events.push(Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: Vec2::new(0.0, delta * 3.0),
                phase: egui::TouchPhase::Move,
                modifiers: current_modifiers(),
            });
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                if !ch.is_control() {
                    data.shared
                        .borrow_mut()
                        .events
                        .push(Event::Text(ch.to_string()));
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if let Some(key) = vk_to_egui_key(wparam.0 as u32) {
                data.shared.borrow_mut().events.push(Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: current_modifiers(),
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

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let uninstall_mode = std::env::args().any(|a| a == "--uninstall");
    let mut win = match SetupWindow::new(uninstall_mode) {
        Ok(w) => w,
        Err(err) => {
            eprintln!("Setup initialization error: {err}");
            return;
        }
    };

    unsafe {
        let mut msg = MSG::default();
        let mut running = true;
        while running {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == windows::Win32::UI::WindowsAndMessaging::WM_QUIT {
                    running = false;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !running {
                break;
            }
            if !win.render_frame(true) {
                PostQuitMessage(0);
                break;
            }
            let _ = MsgWaitForMultipleObjectsEx(
                None,
                Duration::from_millis(16).as_millis() as u32,
                QS_ALLINPUT,
                Default::default(),
            );
        }
    }
}
