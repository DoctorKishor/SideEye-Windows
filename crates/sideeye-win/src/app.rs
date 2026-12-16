use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use sideeye_core::{FaceSample, ShieldEngine, ShieldOutput, ShieldReason, SweepDirection};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetWindowLongPtrW,
    MsgWaitForMultipleObjectsEx, PeekMessageW, PostQuitMessage, RegisterClassW, SetWindowLongPtrW,
    TranslateMessage, CREATESTRUCTW, GWLP_USERDATA, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE,
    QS_ALLINPUT, WM_DISPLAYCHANGE, WM_HOTKEY, WM_NCCREATE, WM_NCDESTROY, WM_POWERBROADCAST,
    WM_QUIT, WM_WTSSESSION_CHANGE, WNDCLASSW, WS_POPUP,
};

use crate::camera::{CameraCapture, CameraEvent, CameraStatus};
use crate::detector::{DetectedFace, FaceDetector};
use crate::hotkeys::{HotKeys, HOTKEY_PAUSE_ID, HOTKEY_RECENTER_ID};
use crate::overlay::ShieldOverlayController;
use crate::settings::Settings;
use crate::ui::popover::PopoverWindow;
use crate::ui::tray::{TrayAction, TrayController, TrayStatus};

const WTS_SESSION_LOCK: usize = 0x7;
const WTS_SESSION_UNLOCK: usize = 0x8;
const PBT_APMSUSPEND: usize = 0x4;
const PBT_APMRESUMESUSPEND: usize = 0x7;
const PBT_APMRESUMEAUTOMATIC: usize = 0x12;

/// Cap popover UI repaints to ~25 fps while open.
const POPOVER_FRAME_INTERVAL: Duration = Duration::from_millis(40);

enum WorkerMsg {
    CameraStatus(CameraStatus),
    FrameResult {
        faces: Vec<DetectedFace>,
        rgb: Option<Vec<u8>>,
        width: u32,
        height: u32,
        time_secs: f64,
    },
}

#[derive(Default)]
struct CoordEvents {
    toggle_pause: bool,
    recenter: bool,
    suspended: Option<bool>,
    display_changed: bool,
}

struct CoordWndState {
    events: *mut CoordEvents,
}

pub fn run_app(demo: bool, log_enabled: bool, open_popover: bool) -> Result<(), String> {
    let mutex_name = to_wide("Local\\SideEyeWindowsSingleInstance");
    let _instance_mutex = unsafe {
        let handle = CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr()))
            .map_err(|e| format!("CreateMutexW: {e}"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
        handle
    };

    let start_instant = Instant::now();
    let mut settings = Settings::load();
    let mut engine = ShieldEngine::new(settings.engine_config(), settings.saved_head_pose());
    let mut overlay = ShieldOverlayController::new(settings.blur_strength, settings.multi_monitor);
    overlay.rebuild_monitors();

    let mut coord_events = Box::new(CoordEvents::default());
    let coord_hwnd = create_coord_hwnd(&mut *coord_events)?;
    let _hotkeys = HotKeys::register_defaults(coord_hwnd);
    unsafe {
        let _ = WTSRegisterSessionNotification(coord_hwnd, NOTIFY_FOR_THIS_SESSION);
    }

    let mut tray = TrayController::new(TrayStatus::from_state(
        settings.enabled,
        false,
        ShieldReason::None,
    ))?;
    let mut popover = PopoverWindow::new(start_instant)?;
    if open_popover {
        popover.show();
    }
    let popover_visible_flag = Arc::new(AtomicBool::new(popover.is_visible()));

    let mut log_file = if log_enabled { open_log_file() } else { None };

    let (mut camera, cam_rx) = CameraCapture::new(start_instant);
    let fast_tracking_flag = camera.fast_tracking_flag();
    let worker_rx = spawn_detector_worker(
        cam_rx,
        fast_tracking_flag,
        Arc::clone(&popover_visible_flag),
    );
    if !demo && settings.enabled {
        camera.start();
    }

    let mut camera_status = CameraStatus::Unknown;
    let mut current_output = ShieldOutput::CLEAR;
    let mut current_faces: Vec<DetectedFace> = Vec::new();
    let mut suspended = false;
    let mut running = true;
    let mut demo_idx = 0usize;
    let mut last_popover_render = Instant::now() - POPOVER_FRAME_INTERVAL;
    let mut popover_needs_repaint = popover.is_visible();

    let demo_steps: &[(f64, f64, ShieldReason, Option<SweepDirection>)] = &[
        (1.0, 0.35, ShieldReason::LookingAway, Some(SweepDirection::new(-1.0, 0.0))),
        (2.5, 0.70, ShieldReason::LookingAway, Some(SweepDirection::new(-1.0, 0.0))),
        (4.0, 1.00, ShieldReason::LookingAway, Some(SweepDirection::new(-1.0, 0.0))),
        (5.5, 0.00, ShieldReason::None, None),
        (7.0, 0.50, ShieldReason::LookingAway, Some(SweepDirection::new(0.0, -1.0))),
        (8.5, 0.00, ShieldReason::None, None),
        (10.0, 0.50, ShieldReason::LookingAway, Some(SweepDirection::new(0.7071, 0.7071))),
        (11.5, 0.00, ShieldReason::None, None),
        (13.0, 1.00, ShieldReason::Intruder, None),
        (15.0, 0.00, ShieldReason::None, None),
        (16.5, 1.00, ShieldReason::Absent, None),
        (18.5, 0.00, ShieldReason::None, None),
    ];

    unsafe {
        let mut msg = MSG::default();
        while running {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    running = false;
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !running {
                break;
            }

            if coord_events.display_changed {
                coord_events.display_changed = false;
                overlay.rebuild_monitors();
            }
            if let Some(s) = coord_events.suspended.take() {
                if suspended != s {
                    suspended = s;
                    apply_active_state(
                        &settings,
                        suspended,
                        demo,
                        &mut camera,
                        &mut overlay,
                        &mut engine,
                        &mut current_output,
                        &mut current_faces,
                    );
                }
            }
            if coord_events.toggle_pause {
                coord_events.toggle_pause = false;
                settings.enabled = !settings.enabled;
                settings.save();
                apply_active_state(
                    &settings,
                    suspended,
                    demo,
                    &mut camera,
                    &mut overlay,
                    &mut engine,
                    &mut current_output,
                    &mut current_faces,
                );
                popover_needs_repaint = true;
            }
            if coord_events.recenter {
                coord_events.recenter = false;
                engine.recenter();
                settings.set_saved_head_pose(engine.center);
                settings.save();
                popover_needs_repaint = true;
            }

            for action in tray.poll_actions() {
                match action {
                    TrayAction::TogglePopover => {
                        popover.toggle();
                        popover_visible_flag.store(popover.is_visible(), Ordering::Relaxed);
                        if popover.is_visible() {
                            popover_needs_repaint = true;
                        }
                    }
                    TrayAction::ToggleEnabled => {
                        settings.enabled = !settings.enabled;
                        settings.save();
                        apply_active_state(
                            &settings,
                            suspended,
                            demo,
                            &mut camera,
                            &mut overlay,
                            &mut engine,
                            &mut current_output,
                            &mut current_faces,
                        );
                        popover_needs_repaint = true;
                    }
                    TrayAction::Recenter => {
                        engine.recenter();
                        settings.set_saved_head_pose(engine.center);
                        settings.save();
                        popover_needs_repaint = true;
                    }
                    TrayAction::Quit => {
                        running = false;
                        PostQuitMessage(0);
                    }
                }
            }

            if demo {
                let elapsed = start_instant.elapsed().as_secs_f64();
                while demo_idx < demo_steps.len() && elapsed >= demo_steps[demo_idx].0 {
                    let (_, level, reason, toward) = demo_steps[demo_idx];
                    current_output.level = level;
                    current_output.reason = reason;
                    overlay.set_target(level, reason, toward);
                    demo_idx += 1;
                    popover_needs_repaint = true;
                }
                if elapsed >= 20.0 {
                    running = false;
                    PostQuitMessage(0);
                }
            }

            while let Ok(wmsg) = worker_rx.try_recv() {
                match wmsg {
                    WorkerMsg::CameraStatus(st) => {
                        camera_status = st;
                        popover_needs_repaint = true;
                    }
                    WorkerMsg::FrameResult {
                        faces,
                        rgb,
                        width,
                        height,
                        time_secs,
                    } => {
                        if !demo && settings.enabled && !suspended {
                            let samples: Vec<FaceSample> = faces.iter().map(|f| f.sample).collect();
                            let output = engine.process(&samples, time_secs);
                            current_output = output;
                            current_faces = faces;

                            if popover.is_visible() {
                                if let Some(frame_rgb) = rgb.as_deref() {
                                    popover.update_camera_frame(frame_rgb, width, height);
                                }
                                popover_needs_repaint = true;
                            }

                            let deviation = match (output.yaw_offset, output.pitch_offset) {
                                (Some(y), Some(p)) => {
                                    y.abs().max(p.abs() * engine.config.pitch_weight)
                                }
                                _ => f64::INFINITY,
                            };
                            let resting = output.level == 0.0
                                && !output.calibrating
                                && samples.len() == 1
                                && deviation <= settings.comfort_zone * 0.5;
                            camera.set_fast_tracking(!samples.is_empty() && !resting);

                            if let Some(file) = log_file.as_mut() {
                                write_log_line(file, time_secs, &output, &current_faces);
                            }

                            overlay.set_target(output.level, output.reason, output.sweep_toward);
                        }
                    }
                }
            }

            // Zero-work idle overlay: skip ticking & desktop duplication completely when clear.
            if !overlay.is_clear() {
                overlay.tick();
            }

            if popover.is_visible() {
                let has_input = popover.has_pending_input();
                let due = last_popover_render.elapsed() >= POPOVER_FRAME_INTERVAL;
                if has_input || (popover_needs_repaint && due) || due {
                    let pa = popover.render(
                        &mut settings,
                        &current_output,
                        &current_faces,
                        &camera_status,
                    );
                    last_popover_render = Instant::now();
                    popover_needs_repaint = false;
                    popover_visible_flag.store(popover.is_visible(), Ordering::Relaxed);

                    if pa.multi_monitor_changed {
                        overlay.set_multi_monitor(settings.multi_monitor);
                    }
                    if pa.autostart_changed {
                        crate::settings::sync_autostart(settings.start_with_windows);
                    }
                    if pa.settings_changed {
                        settings.save();
                        apply_active_state(
                            &settings,
                            suspended,
                            demo,
                            &mut camera,
                            &mut overlay,
                            &mut engine,
                            &mut current_output,
                            &mut current_faces,
                        );
                    }
                    if pa.recenter {
                        engine.recenter();
                        settings.set_saved_head_pose(engine.center);
                        settings.save();
                    }
                    if pa.quit {
                        running = false;
                        PostQuitMessage(0);
                    }
                }
            } else {
                popover_visible_flag.store(false, Ordering::Relaxed);
            }

            let cam_unavailable = matches!(camera_status, CameraStatus::Unavailable(_));
            tray.set_status(TrayStatus::from_state(
                settings.enabled,
                cam_unavailable,
                current_output.reason,
            ));

            let wait_ms = if !overlay.is_clear() {
                16
            } else if popover.is_visible() {
                33
            } else {
                50
            };
            let _ = MsgWaitForMultipleObjectsEx(None, wait_ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }

        camera.stop();
        let _ = WTSUnRegisterSessionNotification(coord_hwnd);
        let _ = DestroyWindow(coord_hwnd);
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn apply_active_state(
    settings: &Settings,
    suspended: bool,
    demo: bool,
    camera: &mut CameraCapture,
    overlay: &mut ShieldOverlayController,
    engine: &mut ShieldEngine,
    current_output: &mut ShieldOutput,
    current_faces: &mut Vec<DetectedFace>,
) {
    engine.config = settings.engine_config();
    overlay.max_radius = settings.blur_strength;

    if demo {
        return;
    }

    if settings.enabled && !suspended {
        camera.start();
    } else {
        camera.stop();
        overlay.clear();
        *current_output = ShieldOutput::CLEAR;
        current_faces.clear();
        *engine = ShieldEngine::new(settings.engine_config(), settings.saved_head_pose());
    }
}

fn spawn_detector_worker(
    cam_rx: Receiver<CameraEvent>,
    fast_tracking: Arc<AtomicBool>,
    popover_visible: Arc<AtomicBool>,
) -> Receiver<WorkerMsg> {
    let (tx, rx) = mpsc::sync_channel(4);
    thread::Builder::new()
        .name("sideeye-detector".to_string())
        .spawn(move || {
            let mut detector = match FaceDetector::new() {
                Ok(d) => Some(d),
                Err(err) => {
                    let _ = tx.send(WorkerMsg::CameraStatus(CameraStatus::Unavailable(err)));
                    None
                }
            };

            while let Ok(evt) = cam_rx.recv() {
                match evt {
                    CameraEvent::Status(st) => {
                        let _ = tx.send(WorkerMsg::CameraStatus(st));
                    }
                    CameraEvent::Frame(frame) => {
                        let resting = !fast_tracking.load(Ordering::Relaxed);
                        let faces = if let Some(det) = detector.as_mut() {
                            det.detect(&frame.rgb, frame.width, frame.height, resting)
                                .unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                        let send_rgb = if popover_visible.load(Ordering::Relaxed) {
                            Some(frame.rgb)
                        } else {
                            None
                        };
                        let _ = tx.try_send(WorkerMsg::FrameResult {
                            faces,
                            rgb: send_rgb,
                            width: frame.width,
                            height: frame.height,
                            time_secs: frame.time_secs,
                        });
                    }
                }
            }
        })
        .expect("failed to spawn detector worker");
    rx
}

fn open_log_file() -> Option<File> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let dir = base.join("SideEye");
    let _ = std::fs::create_dir_all(&dir);
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("SideEye.log"))
        .ok()
}

fn write_log_line(
    file: &mut File,
    time_secs: f64,
    output: &ShieldOutput,
    faces: &[DetectedFace],
) {
    let sweep = output
        .sweep_toward
        .map(|s| format!("toward({:.2},{:.2}) ", s.dx, s.dy))
        .unwrap_or_default();
    let poses: Vec<String> = faces
        .iter()
        .map(|f| {
            format!(
                "(yaw {:.1} pitch {:.1} roll {:.1} area {:.4} x {:.3} y {:.3})",
                f.sample.yaw,
                f.sample.pitch,
                f.sample.roll,
                f.sample.area,
                f.box_norm[0] + f.box_norm[2] * 0.5,
                f.box_norm[1] + f.box_norm[3] * 0.5
            )
        })
        .collect();
    let _ = writeln!(
        file,
        "{:.2} level {:.2} {} {}{}",
        time_secs,
        output.level,
        output.reason.as_str(),
        sweep,
        poses.join(" ")
    );
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn create_coord_hwnd(events: *mut CoordEvents) -> Result<HWND, String> {
    unsafe {
        let hinst: windows::Win32::Foundation::HINSTANCE =
            GetModuleHandleW(None).unwrap_or_default().into();
        let class_name = to_wide("SideEyeCoordinatorWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(coord_wndproc),
            hInstance: hinst,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let state = Box::into_raw(Box::new(CoordWndState { events }));
        let title = to_wide("SideEyeCoordinator");
        CreateWindowExW(
            Default::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst),
            Some(state as *const _),
        )
        .map_err(|e| {
            drop(Box::from_raw(state));
            format!("CreateWindowExW coord: {e}")
        })
    }
}

unsafe extern "system" fn coord_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut CoordWndState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &*ptr;
    let events = &mut *state.events;

    match msg {
        WM_HOTKEY => {
            let id = wparam.0 as i32;
            if id == HOTKEY_PAUSE_ID {
                events.toggle_pause = true;
            } else if id == HOTKEY_RECENTER_ID {
                events.recenter = true;
            }
            LRESULT(0)
        }
        WM_WTSSESSION_CHANGE => {
            if wparam.0 == WTS_SESSION_LOCK {
                events.suspended = Some(true);
            } else if wparam.0 == WTS_SESSION_UNLOCK {
                events.suspended = Some(false);
            }
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            if wparam.0 == PBT_APMSUSPEND {
                events.suspended = Some(true);
            } else if wparam.0 == PBT_APMRESUMEAUTOMATIC || wparam.0 == PBT_APMRESUMESUSPEND {
                events.suspended = Some(false);
            }
            LRESULT(1)
        }
        WM_DISPLAYCHANGE => {
            events.display_changed = true;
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
