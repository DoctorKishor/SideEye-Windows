use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::mpsc::{self, Receiver};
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
    PeekMessageW, PostQuitMessage, RegisterClassW, SetWindowLongPtrW, TranslateMessage,
    CREATESTRUCTW, GWLP_USERDATA, MSG, PM_REMOVE, WM_DISPLAYCHANGE, WM_HOTKEY, WM_NCCREATE,
    WM_NCDESTROY, WM_POWERBROADCAST, WM_QUIT, WM_WTSSESSION_CHANGE, WNDCLASSW, WS_POPUP,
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

enum WorkerMsg {
    CameraStatus(CameraStatus),
    FrameResult {
        faces: Vec<DetectedFace>,
        rgb: Vec<u8>,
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

    let mut log_file = if log_enabled { open_log_file() } else { None };

    let (mut camera, cam_rx) = CameraCapture::new(start_instant);
    let worker_rx = spawn_detector_worker(cam_rx);
    if !demo && settings.enabled {
        camera.start();
    }

    let mut camera_status = CameraStatus::Unknown;
    let mut current_output = ShieldOutput::CLEAR;
    let mut current_faces: Vec<DetectedFace> = Vec::new();
    let mut suspended = false;
    let mut running = true;
    let mut demo_idx = 0usize;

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

            // Coordinator window events (hotkeys, lock/sleep, display changes)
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
            }
            if coord_events.recenter {
                coord_events.recenter = false;
                engine.recenter();
                settings.set_saved_head_pose(engine.center);
                settings.save();
            }

            // Tray actions
            for action in tray.poll_actions() {
                match action {
                    TrayAction::TogglePopover => popover.toggle(),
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
                    }
                    TrayAction::Recenter => {
                        engine.recenter();
                        settings.set_saved_head_pose(engine.center);
                        settings.save();
                    }
                    TrayAction::Quit => {
                        running = false;
                        PostQuitMessage(0);
                    }
                }
            }

            // Demo sequence
            if demo {
                let elapsed = start_instant.elapsed().as_secs_f64();
                while demo_idx < demo_steps.len() && elapsed >= demo_steps[demo_idx].0 {
                    let (_, level, reason, toward) = demo_steps[demo_idx];
                    current_output.level = level;
                    current_output.reason = reason;
                    overlay.set_target(level, reason, toward);
                    demo_idx += 1;
                }
                if elapsed >= 20.0 {
                    running = false;
                    PostQuitMessage(0);
                }
            }

            // Camera + ONNX worker updates
            while let Ok(wmsg) = worker_rx.try_recv() {
                match wmsg {
                    WorkerMsg::CameraStatus(st) => {
                        camera_status = st;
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
                                popover.update_camera_frame(&rgb, width, height);
                            }

                            let resting = output.level == 0.0
                                && !output.calibrating
                                && output
                                    .yaw_offset
                                    .map_or(false, |y| y.abs() < settings.comfort_zone * 0.4)
                                && output
                                    .pitch_offset
                                    .map_or(false, |p| p.abs() < settings.comfort_zone * 0.3);
                            camera.set_fast_tracking(!samples.is_empty() && !resting);

                            if let Some(file) = log_file.as_mut() {
                                write_log_line(file, time_secs, &output, &current_faces);
                            }

                            overlay.set_target(output.level, output.reason, output.sweep_toward);
                        }
                    }
                }
            }

            overlay.tick();

            if popover.is_visible() {
                let pa = popover.render(
                    &mut settings,
                    &current_output,
                    &current_faces,
                    &camera_status,
                );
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

            let cam_unavailable = matches!(camera_status, CameraStatus::Unavailable(_));
            tray.set_status(TrayStatus::from_state(
                settings.enabled,
                cam_unavailable,
                current_output.reason,
            ));

            let sleep_ms = if overlay.is_animating() || popover.is_visible() {
                16
            } else {
                30
            };
            thread::sleep(Duration::from_millis(sleep_ms));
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
        // Reset timing state so pausing/locking doesn't trigger absence on resume.
        *engine = ShieldEngine::new(settings.engine_config(), settings.saved_head_pose());
    }
}

fn spawn_detector_worker(cam_rx: Receiver<CameraEvent>) -> Receiver<WorkerMsg> {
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
                        let faces = if let Some(det) = detector.as_mut() {
                            det.detect(&frame.rgb, frame.width, frame.height)
                                .unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                        let _ = tx.try_send(WorkerMsg::FrameResult {
                            faces,
                            rgb: frame.rgb,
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
