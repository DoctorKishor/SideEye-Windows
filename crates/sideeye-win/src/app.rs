use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use sideeye_core::{
    FaceSample, HeadPose, ShieldEngine, ShieldOutput, ShieldReason, SweepDirection,
};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, CreateWaitableTimerExW, SetEvent, SetWaitableTimer,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetWindowLongPtrW,
    MsgWaitForMultipleObjectsEx, PeekMessageW, PostQuitMessage, RegisterClassW, SetWindowLongPtrW,
    TranslateMessage, CREATESTRUCTW, GWLP_USERDATA, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE,
    QS_ALLINPUT, WM_DISPLAYCHANGE, WM_HOTKEY, WM_NCCREATE, WM_NCDESTROY, WM_POWERBROADCAST,
    WM_QUIT, WM_WTSSESSION_CHANGE, WNDCLASSW, WS_POPUP,
};

use crate::camera::{CameraCadence, CameraCapture, CameraEvent, CameraStatus};
use crate::detector::{
    is_face_occluded_or_distorted, kps_eye_roll_deg, l2_normalize, DetectedFace, FaceDetector,
};
use crate::hotkeys::{HotKeys, HOTKEY_PAUSE_ID, HOTKEY_RECENTER_ID, HOTKEY_UNLOCK_ID};
use crate::overlay::ShieldOverlayController;
use crate::settings::{
    best_face_match, detect_power_profile, load_enrolled_faces, next_face_id, next_face_label,
    save_enrolled_faces, EnrolledFace, PowerProfile, Settings,
};
use crate::ui::popover::{
    EnrollmentProgress, FaceAuthTag, PopoverWindow, UpdateStatus, UpdateUiState,
};
use crate::ui::tray::{TrayAction, TrayController, TrayStatus};
use crate::updater::{
    launch_self_replace_and_relaunch, spawn_check_thread, spawn_download_thread, UpdateEvent,
};

const WTS_SESSION_LOCK: usize = 0x7;
const WTS_SESSION_UNLOCK: usize = 0x8;
const PBT_APMSUSPEND: usize = 0x4;
const PBT_APMRESUMESUSPEND: usize = 0x7;
const PBT_APMPOWERSTATUSCHANGE: usize = 0xA;
const PBT_APMRESUMEAUTOMATIC: usize = 0x12;

/// Locked 60 fps cadence (~16.67 ms) while screen blur overlay is active.
const OVERLAY_FRAME_INTERVAL: Duration = Duration::from_nanos(16_666_667);
/// Open popover UI repaint cadence (~30 fps on AC, ~15 fps on battery); 0 fps when closed.
const POPOVER_FRAME_INTERVAL: Duration = Duration::from_nanos(33_333_333);
const POPOVER_BATTERY_INTERVAL: Duration = Duration::from_nanos(66_666_667);
/// Normal periodic embedding refresh while a face stays present.
const EMBED_REFRESH_SECS: f64 = 2.5;
/// Recheck interval while verifying a consecutive mismatch streak.
const MISMATCH_RECHECK_SECS: f64 = 0.5;
/// Minimum interval between enrollment samples (~0.10s per angle sample).
const ENROLL_SAMPLE_INTERVAL_SECS: f64 = 0.10;
const FACE_ID_CENTER_SAMPLES: usize = 3;
const FACE_ID_SECTORS: usize = 60;
const FACE_ID_COMPLETE_MASK: u64 = (1u64 << FACE_ID_SECTORS) - 1;
const FACE_ID_SWEEP_RADIUS_DEG: f32 = 10.5;
const FACE_ID_FRONTAL_YAW_LIMIT: f64 = 28.0;
const FACE_ID_FRONTAL_PITCH_LIMIT: f64 = 24.0;
const FACE_ID_FRONTAL_ROLL_LIMIT: f64 = 22.0;
const FACE_ID_EYE_ROLL_LIMIT: f64 = 20.0;
const SESSION_VERIFY_GRACE_SECS: f64 = 6.0;
const MISMATCH_LOCK_STRIKES_UNVERIFIED: u8 = 3;
const MISMATCH_LOCK_STRIKES_VERIFIED: u8 = 5;
const VERIFIED_BORDERLINE_MARGIN: f32 = 0.08;
const DUPLICATE_ENROLL_SIMILARITY: f32 = 0.75;
const ENROLL_NOTICE_SECS: f64 = 4.0;

struct WakeEvent(HANDLE);
unsafe impl Send for WakeEvent {}
unsafe impl Sync for WakeEvent {}

impl WakeEvent {
    fn new() -> Option<Self> {
        unsafe { CreateEventW(None, false, false, None).ok().map(Self) }
    }

    fn signal(&self) {
        unsafe {
            let _ = SetEvent(self.0);
        }
    }
}

impl Drop for WakeEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[derive(Default)]
struct WorkerFlags {
    cadence: Arc<AtomicU8>,
    popover_visible: Arc<AtomicBool>,
    look_away_enabled: Arc<AtomicBool>,
    auth_enabled: Arc<AtomicBool>,
    enrolling: Arc<AtomicBool>,
    force_embed: Arc<AtomicBool>,
    mismatch_active: Arc<AtomicBool>,
    primary_verified: Arc<AtomicBool>,
    check_intruder_auth: Arc<AtomicBool>,
    away_active: Arc<AtomicBool>,
    battery_saver: Arc<AtomicBool>,
    secondary_min_area_bits: Arc<AtomicU32>,
}

enum WorkerMsg {
    CameraStatus(CameraStatus),
    FrameResult {
        faces: Vec<DetectedFace>,
        embeddings: Vec<Option<Vec<f32>>>,
        enroll_embedding: Option<Vec<f32>>,
        rgb: Option<Vec<u8>>,
        width: u32,
        height: u32,
        time_secs: f64,
    },
}

struct EnrollmentCollector {
    label: String,
    center_samples: Vec<Vec<f32>>,
    base_yaw_sum: f64,
    base_pitch_sum: f64,
    base_yaw: f64,
    base_pitch: f64,
    center_locked: bool,
    sectors: u64,
    last_sector: Option<usize>,
    octant_samples: [Vec<Vec<f32>>; 8],
    smooth_dx: f32,
    smooth_dy: f32,
    face_present: bool,
}

impl EnrollmentCollector {
    fn new(label: String) -> Self {
        Self {
            label,
            center_samples: Vec::with_capacity(FACE_ID_CENTER_SAMPLES),
            base_yaw_sum: 0.0,
            base_pitch_sum: 0.0,
            base_yaw: 0.0,
            base_pitch: 0.0,
            center_locked: false,
            sectors: 0,
            last_sector: None,
            octant_samples: Default::default(),
            smooth_dx: 0.0,
            smooth_dy: 0.0,
            face_present: true,
        }
    }

    fn next_target(&self) -> (String, Option<f32>) {
        if !self.face_present {
            return ("Center your face in frame".to_string(), None);
        }
        if !self.center_locked {
            return ("Look straight at the camera".to_string(), None);
        }
        for s in 0..FACE_ID_SECTORS {
            if (self.sectors & (1u64 << s)) == 0 {
                let angle = (s as f32) * std::f32::consts::TAU / (FACE_ID_SECTORS as f32);
                return (
                    "Move your head slowly to complete the circle".to_string(),
                    Some(angle),
                );
            }
        }
        ("Complete!".to_string(), None)
    }

    fn to_progress(&self) -> EnrollmentProgress {
        let (prompt, target_angle_rad) = self.next_target();
        let lit = self.sectors.count_ones() as usize;
        EnrollmentProgress {
            active: true,
            label: self.label.clone(),
            collected: if self.center_locked {
                lit
            } else {
                self.center_samples.len()
            },
            target: if self.center_locked {
                FACE_ID_SECTORS
            } else {
                FACE_ID_CENTER_SAMPLES
            },
            face_id_sectors: self.sectors,
            smooth_dx: self.smooth_dx,
            smooth_dy: self.smooth_dy,
            target_angle_rad,
            prompt,
            center_locked: self.center_locked,
        }
    }
}

#[derive(Default)]
struct CoordEvents {
    toggle_pause: bool,
    recenter: bool,
    emergency_unlock: bool,
    suspended: Option<bool>,
    power_changed: bool,
    display_changed: bool,
}

struct CoordWndState {
    events: *mut CoordEvents,
}

pub fn run_app(demo: bool, log_enabled: bool, open_popover: bool) -> Result<(), String> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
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
    let mut enrolled_faces = load_enrolled_faces();

    // Zero-profile failsafe: never enforce authorization if no profiles exist.
    if settings.authorized_faces_only && enrolled_faces.is_empty() {
        settings.authorized_faces_only = false;
        settings.save();
    }

    let mut overlay = ShieldOverlayController::new(settings.blur_strength, settings.multi_monitor);
    overlay.rebuild_monitors();
    let mut active_power = resolve_power_profile(settings.auto_battery_saver, detect_power_profile());
    let mut engine = ShieldEngine::new(
        settings.engine_config_for_power(active_power),
        settings.saved_head_pose(),
    );
    engine.config.monitor_span = overlay.monitor_span();

    let mut coord_events = Box::new(CoordEvents::default());
    let coord_hwnd = create_coord_hwnd(&mut *coord_events)?;
    let mut hotkeys = HotKeys::register(
        coord_hwnd,
        &settings.hotkey_pause,
        &settings.hotkey_recenter,
        &settings.hotkey_unlock,
    );
    unsafe {
        let _ = WTSRegisterSessionNotification(coord_hwnd, NOTIFY_FOR_THIS_SESSION);
    }

    let mut tray = TrayController::new(
        TrayStatus::from_state(settings.enabled, false, ShieldReason::None),
        settings.authorized_faces_only,
        &settings.hotkey_pause.label,
        &settings.hotkey_recenter.label,
        &settings.hotkey_unlock.label,
    )?;
    let mut popover = PopoverWindow::new(start_instant)?;
    popover.set_initial_theme(settings.theme_mode);
    popover.set_battery_saver_active(active_power == PowerProfile::BatterySaver);
    if open_popover {
        popover.show();
    }
    sync_window_blur_mode(&mut popover, &mut overlay, settings.keep_window_clear);

    let (mut camera, cam_rx) = CameraCapture::new(start_instant);
    camera.set_battery_saver(active_power == PowerProfile::BatterySaver);
    let initial_auth_active = settings.authorized_faces_only && !enrolled_faces.is_empty();
    camera.set_subsample_half(!popover.is_visible());
    camera.set_capture_raw(initial_auth_active && !popover.is_visible());
    let buffer_pool = camera.buffer_pool();
    let raw_buffer_pool = camera.raw_buffer_pool();
    let wake_event = WakeEvent::new().map(Arc::new);
    let flags = WorkerFlags {
        cadence: camera.cadence_flag(),
        popover_visible: Arc::new(AtomicBool::new(popover.is_visible())),
        look_away_enabled: Arc::new(AtomicBool::new(settings.look_away_enabled)),
        auth_enabled: Arc::new(AtomicBool::new(initial_auth_active)),
        enrolling: Arc::new(AtomicBool::new(false)),
        force_embed: Arc::new(AtomicBool::new(false)),
        mismatch_active: Arc::new(AtomicBool::new(false)),
        primary_verified: Arc::new(AtomicBool::new(false)),
        check_intruder_auth: Arc::new(AtomicBool::new(settings.intruder_enabled)),
        away_active: Arc::new(AtomicBool::new(false)),
        battery_saver: Arc::new(AtomicBool::new(active_power == PowerProfile::BatterySaver)),
        secondary_min_area_bits: Arc::new(AtomicU32::new(
            (settings.intruder_min_area as f32).to_bits(),
        )),
    };

    let worker_rx = spawn_detector_worker(
        cam_rx,
        Arc::clone(&flags.cadence),
        Arc::clone(&flags.popover_visible),
        Arc::clone(&flags.look_away_enabled),
        Arc::clone(&flags.auth_enabled),
        Arc::clone(&flags.enrolling),
        Arc::clone(&flags.force_embed),
        Arc::clone(&flags.mismatch_active),
        Arc::clone(&flags.primary_verified),
        Arc::clone(&flags.check_intruder_auth),
        Arc::clone(&flags.away_active),
        Arc::clone(&flags.battery_saver),
        Arc::clone(&flags.secondary_min_area_bits),
        Arc::clone(&buffer_pool),
        Arc::clone(&raw_buffer_pool),
        wake_event.as_ref().map(Arc::clone),
    );
    if !demo && settings.needs_camera(popover.is_visible()) {
        camera.start();
    }

    let mut log_file = if log_enabled { open_log_file() } else { None };
    let mut camera_status = CameraStatus::Unknown;
    let mut current_output = ShieldOutput::CLEAR;
    let mut current_faces: Vec<DetectedFace> = Vec::new();
    let mut auth_tags: Vec<FaceAuthTag> = Vec::new();
    let mut mismatch_streak: u8 = 0;
    let mut last_secondary_unauthorized = false;
    let mut primary_verified_in_session = false;
    let mut last_primary_seen_time: Option<f64> = None;
    let mut enrollment: Option<EnrollmentCollector> = None;
    let mut enroll_notice: Option<(String, Instant)> = None;
    let mut update_ui = UpdateUiState::default();
    let mut update_manual_check = false;
    let mut update_rx: Option<Receiver<UpdateEvent>> = if !demo && settings.auto_check_updates {
        Some(spawn_check_thread())
    } else {
        None
    };
    let mut suspended = false;
    let mut running = true;
    let mut demo_idx = 0usize;
    let mut last_overlay_tick = Instant::now() - OVERLAY_FRAME_INTERVAL;
    let mut last_popover_render = Instant::now() - POPOVER_FRAME_INTERVAL;
    let mut next_frame_deadline = Instant::now();
    let frame_timer = HighResFrameTimer::new();
    let mut popover_needs_repaint = popover.is_visible();
    let mut popover_anim_until = Instant::now();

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

            let ws = popover.sync_window_state();
            if ws.aborted_hotkey_recording {
                hotkeys.reregister(
                    &settings.hotkey_pause,
                    &settings.hotkey_recenter,
                    &settings.hotkey_unlock,
                );
            }
            if ws.closed && should_quit_on_close(settings.keep_in_tray_on_close) {
                running = false;
                PostQuitMessage(0);
            }
            let prev_vis = flags.popover_visible.load(Ordering::Relaxed);
            let cur_vis = popover.is_visible();
            if let Some(became_visible) = visibility_transition(prev_vis, cur_vis) {
                flags.popover_visible.store(became_visible, Ordering::Relaxed);
                sync_window_blur_mode(&mut popover, &mut overlay, settings.keep_window_clear);
                if became_visible {
                    camera.set_cadence(CameraCadence::Fast);
                    popover_needs_repaint = true;
                    next_frame_deadline = Instant::now();
                }
                apply_active_state(
                    &settings,
                    active_power,
                    became_visible,
                    enrollment.is_some(),
                    suspended,
                    demo,
                    &mut camera,
                    &mut overlay,
                    &mut engine,
                    &mut current_output,
                    &mut current_faces,
                    &mut auth_tags,
                    &mut mismatch_streak,
                    &mut last_secondary_unauthorized,
                    &flags,
                    &enrolled_faces,
                );
            }

            if coord_events.power_changed {
                coord_events.power_changed = false;
                let next_power =
                    resolve_power_profile(settings.auto_battery_saver, detect_power_profile());
                if next_power != active_power {
                    active_power = next_power;
                    popover.set_battery_saver_active(active_power == PowerProfile::BatterySaver);
                    apply_active_state(
                        &settings,
                        active_power,
                        popover.is_visible(),
                        enrollment.is_some(),
                        suspended,
                        demo,
                        &mut camera,
                        &mut overlay,
                        &mut engine,
                        &mut current_output,
                        &mut current_faces,
                        &mut auth_tags,
                        &mut mismatch_streak,
                        &mut last_secondary_unauthorized,
                        &flags,
                        &enrolled_faces,
                    );
                    popover_needs_repaint = true;
                }
            }

            if coord_events.display_changed {
                coord_events.display_changed = false;
                overlay.rebuild_monitors();
                engine.config.monitor_span = overlay.monitor_span();
            }

            if coord_events.emergency_unlock {
                coord_events.emergency_unlock = false;
                perform_emergency_unlock(
                    &mut settings,
                    &mut engine,
                    &mut overlay,
                    &tray,
                    &flags,
                    &mut enrollment,
                    &mut mismatch_streak,
                    &mut last_secondary_unauthorized,
                    &mut auth_tags,
                    &mut current_output,
                );
                popover_needs_repaint = true;
            }

            if let Some(s) = coord_events.suspended.take() {
                if suspended != s {
                    suspended = s;
                    apply_active_state(
                        &settings,
                        active_power,
                        popover.is_visible(),
                        enrollment.is_some(),
                        suspended,
                        demo,
                        &mut camera,
                        &mut overlay,
                        &mut engine,
                        &mut current_output,
                        &mut current_faces,
                        &mut auth_tags,
                        &mut mismatch_streak,
                        &mut last_secondary_unauthorized,
                        &flags,
                        &enrolled_faces,
                    );
                }
            }
            if coord_events.toggle_pause {
                coord_events.toggle_pause = false;
                settings.enabled = !settings.enabled;
                settings.save();
                apply_active_state(
                    &settings,
                    active_power,
                    popover.is_visible(),
                    enrollment.is_some(),
                    suspended,
                    demo,
                    &mut camera,
                    &mut overlay,
                    &mut engine,
                    &mut current_output,
                    &mut current_faces,
                    &mut auth_tags,
                    &mut mismatch_streak,
                    &mut last_secondary_unauthorized,
                    &flags,
                    &enrolled_faces,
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
                        let vis = popover.is_visible();
                        flags.popover_visible.store(vis, Ordering::Relaxed);
                        sync_window_blur_mode(&mut popover, &mut overlay, settings.keep_window_clear);
                        if vis {
                            camera.set_cadence(CameraCadence::Fast);
                            popover_needs_repaint = true;
                            next_frame_deadline = Instant::now();
                        }
                        apply_active_state(
                            &settings,
                            active_power,
                            vis,
                            enrollment.is_some(),
                            suspended,
                            demo,
                            &mut camera,
                            &mut overlay,
                            &mut engine,
                            &mut current_output,
                            &mut current_faces,
                            &mut auth_tags,
                            &mut mismatch_streak,
                            &mut last_secondary_unauthorized,
                            &flags,
                            &enrolled_faces,
                        );
                    }
                    TrayAction::ToggleEnabled => {
                        settings.enabled = !settings.enabled;
                        settings.save();
                        apply_active_state(
                            &settings,
                            active_power,
                            popover.is_visible(),
                            enrollment.is_some(),
                            suspended,
                            demo,
                            &mut camera,
                            &mut overlay,
                            &mut engine,
                            &mut current_output,
                            &mut current_faces,
                            &mut auth_tags,
                            &mut mismatch_streak,
                            &mut last_secondary_unauthorized,
                            &flags,
                            &enrolled_faces,
                        );
                        popover_needs_repaint = true;
                    }
                    TrayAction::ToggleAuthorizedFaces(checked) => {
                        if !checked {
                            perform_emergency_unlock(
                                &mut settings,
                                &mut engine,
                                &mut overlay,
                                &tray,
                                &flags,
                                &mut enrollment,
                                &mut mismatch_streak,
                                &mut last_secondary_unauthorized,
                                &mut auth_tags,
                                &mut current_output,
                            );
                        } else if enrolled_faces.is_empty() {
                            // Zero-profile safety: open popover & enroll Face 1 instead of locking out.
                            settings.authorized_faces_only = true;
                            settings.save();
                            tray.set_authorized_faces_checked(true);
                            start_enrollment(&enrolled_faces, &mut enrollment, &flags);
                            camera.set_subsample_half(false);
                            camera.set_capture_raw(false);
                            overlay.set_target(0.0, ShieldReason::None, None);
                            current_output = ShieldOutput::CLEAR;
                            if !popover.is_visible() {
                                popover.show();
                                flags.popover_visible.store(true, Ordering::Relaxed);
                                sync_window_blur_mode(
                                    &mut popover,
                                    &mut overlay,
                                    settings.keep_window_clear,
                                );
                            }
                        } else {
                            settings.authorized_faces_only = true;
                            settings.save();
                            tray.set_authorized_faces_checked(true);
                            flags.auth_enabled.store(true, Ordering::Relaxed);
                            flags.force_embed.store(true, Ordering::Relaxed);
                        }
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
                        embeddings,
                        enroll_embedding,
                        rgb,
                        width,
                        height,
                        time_secs,
                    } => {
                        // Zero-profile failsafe check
                        if should_revert_empty_auth(&settings, &enrolled_faces, &enrollment) {
                            settings.authorized_faces_only = false;
                            settings.save();
                            tray.set_authorized_faces_checked(false);
                            flags.auth_enabled.store(false, Ordering::Relaxed);
                        }

                        let primary_idx = faces
                            .iter()
                            .enumerate()
                            .max_by(|(_, a), (_, b)| a.sample.area.total_cmp(&b.sample.area))
                            .map(|(i, _)| i);

                        // Handle interactive Face ID multi-angle enrollment
                        if enrollment.is_some() {
                            let primary_sample = primary_idx.map(|i| &faces[i].sample);
                            popover_needs_repaint = true;
                            if let Some(notice) = process_enrollment_frame(
                                &mut enrolled_faces,
                                &mut enrollment,
                                primary_sample,
                                enroll_embedding,
                                time_secs,
                            ) {
                                save_enrolled_faces(&enrolled_faces);
                                if let Some(msg) = notice {
                                    enroll_notice = Some((msg, Instant::now()));
                                }
                                flags.enrolling.store(false, Ordering::Relaxed);
                                camera.set_subsample_half(!popover.is_visible());
                                camera.set_capture_raw(
                                    settings.authorized_faces_only
                                        && !enrolled_faces.is_empty()
                                        && !popover.is_visible(),
                                );
                                mismatch_streak = 0;
                                last_secondary_unauthorized = false;
                                primary_verified_in_session = true;
                                flags.primary_verified.store(true, Ordering::Relaxed);
                                last_primary_seen_time = Some(time_secs);
                                flags.mismatch_active.store(false, Ordering::Relaxed);
                                flags
                                    .auth_enabled
                                    .store(settings.authorized_faces_only, Ordering::Relaxed);
                                flags.force_embed.store(true, Ordering::Relaxed);
                                engine.clear_intruder_hold();
                            }
                        }

                        if !demo && settings.enabled && !suspended {
                            let auth_active =
                                settings.authorized_faces_only && !enrolled_faces.is_empty();
                            flags.auth_enabled.store(auth_active, Ordering::Relaxed);
                            flags
                                .check_intruder_auth
                                .store(settings.intruder_enabled, Ordering::Relaxed);

                            if auth_active {
                                if faces.is_empty() {
                                    auth_tags.clear();
                                    mismatch_streak = 0;
                                    last_secondary_unauthorized = false;
                                    if last_primary_seen_time
                                        .map(|t| time_secs - t > SESSION_VERIFY_GRACE_SECS)
                                        .unwrap_or(true)
                                    {
                                        primary_verified_in_session = false;
                                        flags.primary_verified.store(false, Ordering::Relaxed);
                                    }
                                    flags.mismatch_active.store(false, Ordering::Relaxed);
                                    engine.set_unauthorized_primary(false);
                                } else {
                                    last_primary_seen_time = Some(time_secs);
                                    let has_new_embeddings =
                                        embeddings.iter().any(|e| e.is_some());
                                    if has_new_embeddings {
                                        auth_tags.resize(faces.len(), FaceAuthTag::Unchecked);
                                        for (i, emb_opt) in embeddings.iter().enumerate() {
                                            if let Some(emb) = emb_opt.as_deref() {
                                                if let Some((profile, score)) =
                                                    best_face_match(emb, &enrolled_faces)
                                                {
                                                    if score >= settings.face_similarity_threshold {
                                                        auth_tags[i] = FaceAuthTag::Authorized {
                                                            label: profile.label.clone(),
                                                            score,
                                                        };
                                                    } else {
                                                        auth_tags[i] =
                                                            FaceAuthTag::Unknown { score };
                                                    }
                                                }
                                            }
                                        }

                                        if let Some(pidx) = primary_idx {
                                            match auth_tags.get(pidx).cloned() {
                                                Some(FaceAuthTag::Authorized { .. }) => {
                                                    primary_verified_in_session = true;
                                                    flags
                                                        .primary_verified
                                                        .store(true, Ordering::Relaxed);
                                                    mismatch_streak = 0;
                                                    flags
                                                        .mismatch_active
                                                        .store(false, Ordering::Relaxed);
                                                }
                                                Some(FaceAuthTag::Unknown { score }) => {
                                                    let eye_roll = kps_eye_roll_deg(
                                                        &faces[pidx].kps_norm,
                                                        width,
                                                        height,
                                                    );
                                                    let occluded = is_face_occluded_or_distorted(
                                                        faces[pidx].box_norm,
                                                        &faces[pidx].kps_norm,
                                                        width,
                                                        height,
                                                    );
                                                    if should_pause_primary_mismatch(
                                                        primary_verified_in_session,
                                                        score,
                                                        settings.face_similarity_threshold,
                                                        &faces[pidx].sample,
                                                        engine.center,
                                                        eye_roll,
                                                        occluded,
                                                    ) {
                                                        auth_tags[pidx] = FaceAuthTag::Unchecked;
                                                        flags
                                                            .mismatch_active
                                                            .store(false, Ordering::Relaxed);
                                                    } else {
                                                        mismatch_streak =
                                                            mismatch_streak.saturating_add(1);
                                                        flags
                                                            .mismatch_active
                                                            .store(true, Ordering::Relaxed);
                                                    }
                                                }
                                                _ => {}
                                            }
                                        }

                                        last_secondary_unauthorized = if settings.intruder_enabled {
                                            faces
                                                .iter()
                                                .enumerate()
                                                .filter(|&(i, f)| {
                                                    Some(i) != primary_idx
                                                        && f.sample.area
                                                            >= engine.config.intruder_min_area
                                                        && f.sample.yaw.abs()
                                                            <= engine.config.intruder_max_gaze_deg
                                                        && f.sample.pitch.abs()
                                                            <= engine.config.intruder_max_gaze_deg
                                                })
                                                .any(|(i, _)| {
                                                    !matches!(
                                                        auth_tags.get(i),
                                                        Some(FaceAuthTag::Authorized { .. })
                                                    )
                                                })
                                        } else {
                                            false
                                        };
                                    } else if auth_tags.len() != faces.len() {
                                        auth_tags.resize(faces.len(), FaceAuthTag::Unchecked);
                                    }
                                    let required_strikes =
                                        required_mismatch_strikes(primary_verified_in_session);
                                    engine.set_unauthorized_primary(
                                        mismatch_streak >= required_strikes,
                                    );
                                }
                            } else {
                                auth_tags.clear();
                                mismatch_streak = 0;
                                last_secondary_unauthorized = false;
                                primary_verified_in_session = false;
                                flags.primary_verified.store(false, Ordering::Relaxed);
                                last_primary_seen_time = None;
                                flags.mismatch_active.store(false, Ordering::Relaxed);
                                engine.set_unauthorized_primary(false);
                            }

                            // When authorized_faces_only is active, omit authorized secondary faces
                            // so multiple enrolled viewers are allowed simultaneously.
                            let samples: Vec<FaceSample> = if auth_active {
                                let mut out_samples = Vec::with_capacity(faces.len());
                                if let Some(pidx) = primary_idx {
                                    out_samples.push(faces[pidx].sample);
                                }
                                if last_secondary_unauthorized {
                                    for (i, f) in faces.iter().enumerate() {
                                        if Some(i) != primary_idx
                                            && !matches!(
                                                auth_tags.get(i),
                                                Some(FaceAuthTag::Authorized { .. })
                                            )
                                        {
                                            out_samples.push(f.sample);
                                        }
                                    }
                                }
                                out_samples
                            } else {
                                faces.iter().map(|f| f.sample).collect()
                            };

                            let output = if enrollment.is_some() {
                                engine.clear_intruder_hold();
                                ShieldOutput::CLEAR
                            } else {
                                engine.process(&samples, time_secs)
                            };
                            flags
                                .away_active
                                .store(engine.is_away_active(), Ordering::Relaxed);
                            current_output = output;
                            current_faces = faces;

                            if popover.is_visible() {
                                if let Some(frame_rgb) = rgb {
                                    popover.update_camera_frame(&frame_rgb, width, height);
                                    if let Ok(mut pool) = buffer_pool.try_lock() {
                                        if pool.len() < 3 {
                                            pool.push(frame_rgb);
                                        }
                                    }
                                }
                                popover_needs_repaint = true;
                            } else if let Some(frame_rgb) = rgb {
                                if let Ok(mut pool) = buffer_pool.try_lock() {
                                    if pool.len() < 3 {
                                        pool.push(frame_rgb);
                                    }
                                }
                            }

                            let has_close_secondary = current_faces
                                .iter()
                                .enumerate()
                                .any(|(i, f)| {
                                    Some(i) != primary_idx
                                        && f.sample.area >= settings.intruder_min_area
                                });
                            let deviation = match (output.yaw_offset, output.pitch_offset) {
                                (Some(y), Some(p)) => {
                                    y.abs().max(p.abs() * engine.config.pitch_weight)
                                }
                                _ => f64::INFINITY,
                            };
                            let cadence = compute_camera_cadence(
                                popover.is_visible(),
                                settings.look_away_enabled,
                                settings.absent_enabled,
                                settings.intruder_enabled,
                                output.level,
                                output.calibrating,
                                current_faces.len(),
                                has_close_secondary,
                                deviation,
                                settings.comfort_zone,
                                mismatch_streak,
                                enrollment.is_some(),
                            );
                            camera.set_cadence(cadence);

                            if let Some(file) = log_file.as_mut() {
                                write_log_line(file, time_secs, &output, &current_faces);
                            }

                            overlay.set_target(output.level, output.reason, output.sweep_toward);
                            last_overlay_tick = Instant::now();
                        }
                    }
                }
            }

            if !overlay.is_clear() && last_overlay_tick.elapsed() >= Duration::from_millis(14) {
                last_overlay_tick = Instant::now();
                overlay.tick();
            }

            let mut finish_update_rx = false;
            if let Some(rx) = update_rx.as_ref() {
                while let Ok(ev) = rx.try_recv() {
                    match ev {
                        UpdateEvent::CheckComplete(res) => {
                            finish_update_rx = true;
                            match res {
                                Ok(Some(info)) => {
                                    update_ui.status = UpdateStatus::Available(info);
                                    popover_needs_repaint = true;
                                }
                                Ok(None) => {
                                    if update_manual_check {
                                        update_ui.status = UpdateStatus::UpToDate;
                                        popover_needs_repaint = true;
                                    }
                                }
                                Err(e) => {
                                    if update_manual_check {
                                        update_ui.status = UpdateStatus::Error(e);
                                        popover_needs_repaint = true;
                                    }
                                }
                            }
                            update_manual_check = false;
                        }
                        UpdateEvent::DownloadProgress { downloaded, total } => {
                            if let UpdateStatus::Downloading {
                                downloaded: d,
                                total: t,
                                ..
                            } = &mut update_ui.status
                            {
                                *d = downloaded;
                                *t = total;
                                popover_needs_repaint = true;
                            }
                        }
                        UpdateEvent::ReadyToInstall { staged_exe, info } => {
                            finish_update_rx = true;
                            update_ui.status = UpdateStatus::Installing(info.version.clone());
                            popover_needs_repaint = true;
                            match std::env::current_exe()
                                .map_err(|e| format!("Could not resolve current exe path: {e}"))
                                .and_then(|target| launch_self_replace_and_relaunch(&staged_exe, &target))
                            {
                                Ok(()) => {
                                    running = false;
                                    PostQuitMessage(0);
                                }
                                Err(e) => {
                                    update_ui.status = UpdateStatus::Error(e);
                                }
                            }
                        }
                        UpdateEvent::Failed(e) => {
                            finish_update_rx = true;
                            update_ui.status = UpdateStatus::Error(e);
                            popover_needs_repaint = true;
                        }
                    }
                }
            }
            if finish_update_rx {
                update_rx = None;
            }

            let ui_interval = if active_power == PowerProfile::BatterySaver {
                POPOVER_BATTERY_INTERVAL
            } else {
                POPOVER_FRAME_INTERVAL
            };
            let ui_anim_needed = popover.is_visible()
                && (Instant::now() < popover_anim_until
                    || enrollment.is_some()
                    || matches!(
                        update_ui.status,
                        UpdateStatus::Checking | UpdateStatus::Downloading { .. }
                    ));

            if popover.is_visible() {
                let has_input = popover.has_pending_input();
                let anim_due = ui_anim_needed && last_popover_render.elapsed() >= ui_interval;
                if has_input || popover_needs_repaint || anim_due {
                    last_popover_render = Instant::now();
                    let enroll_progress = match &enrollment {
                        Some(col) => col.to_progress(),
                        None => EnrollmentProgress::default(),
                    };
                    let auth_locked = settings.authorized_faces_only
                        && !enrolled_faces.is_empty()
                        && mismatch_streak >= required_mismatch_strikes(primary_verified_in_session);

                    if let Some((_, at)) = &enroll_notice {
                        if at.elapsed().as_secs_f64() >= ENROLL_NOTICE_SECS {
                            enroll_notice = None;
                        }
                    }

                    let pa = popover.render(
                        &mut settings,
                        &current_output,
                        &current_faces,
                        &auth_tags,
                        &mut enrolled_faces,
                        &enroll_progress,
                        enroll_notice.as_ref().map(|(s, _)| s.as_str()),
                        &camera_status,
                        auth_locked,
                        &update_ui,
                    );
                    popover_needs_repaint = false;
                    if pa.needs_animation_repaint {
                        popover_anim_until =
                            Instant::now() + Duration::from_millis(250);
                    }
                    let vis_after = popover.is_visible();
                    let was_vis = flags.popover_visible.swap(vis_after, Ordering::Relaxed);
                    if vis_after != was_vis && !pa.settings_changed && !pa.reset_defaults {
                        apply_active_state(
                            &settings,
                            active_power,
                            vis_after,
                            enrollment.is_some(),
                            suspended,
                            demo,
                            &mut camera,
                            &mut overlay,
                            &mut engine,
                            &mut current_output,
                            &mut current_faces,
                            &mut auth_tags,
                            &mut mismatch_streak,
                            &mut last_secondary_unauthorized,
                            &flags,
                            &enrolled_faces,
                        );
                    }

                    if let Some(recording_active) = pa.hotkey_recording_active {
                        if recording_active {
                            hotkeys.unregister_all();
                        } else {
                            hotkeys.reregister(
                                &settings.hotkey_pause,
                                &settings.hotkey_recenter,
                                &settings.hotkey_unlock,
                            );
                        }
                    }
                    if pa.hotkeys_changed {
                        hotkeys.reregister(
                            &settings.hotkey_pause,
                            &settings.hotkey_recenter,
                            &settings.hotkey_unlock,
                        );
                        tray.set_hotkey_labels(
                            &settings.hotkey_pause.label,
                            &settings.hotkey_recenter.label,
                            &settings.hotkey_unlock.label,
                        );
                    }
                    if pa.check_updates {
                        update_manual_check = true;
                        update_ui.dismissed_tag = None;
                        update_ui.status = UpdateStatus::Checking;
                        update_rx = Some(spawn_check_thread());
                        popover_needs_repaint = true;
                    }
                    if pa.start_update {
                        if let UpdateStatus::Available(info) = update_ui.status.clone() {
                            update_ui.status = UpdateStatus::Downloading {
                                info: info.clone(),
                                downloaded: 0,
                                total: info.exe_size,
                            };
                            update_rx = Some(spawn_download_thread(info));
                            popover_needs_repaint = true;
                        }
                    }
                    if pa.dismiss_update {
                        if let UpdateStatus::Available(info) = &update_ui.status {
                            update_ui.dismissed_tag = Some(info.tag.clone());
                            popover_needs_repaint = true;
                        }
                    }
                    if pa.reset_defaults {
                        reset_settings_to_defaults(&mut settings, &mut engine);
                        settings.save();
                        crate::settings::sync_autostart(settings.start_with_windows);
                        overlay.set_multi_monitor(settings.multi_monitor);
                        sync_window_blur_mode(&mut popover, &mut overlay, settings.keep_window_clear);
                        hotkeys.reregister(
                            &settings.hotkey_pause,
                            &settings.hotkey_recenter,
                            &settings.hotkey_unlock,
                        );
                        tray.set_hotkey_labels(
                            &settings.hotkey_pause.label,
                            &settings.hotkey_recenter.label,
                            &settings.hotkey_unlock.label,
                        );
                        perform_emergency_unlock(
                            &mut settings,
                            &mut engine,
                            &mut overlay,
                            &tray,
                            &flags,
                            &mut enrollment,
                            &mut mismatch_streak,
                            &mut last_secondary_unauthorized,
                            &mut auth_tags,
                            &mut current_output,
                        );
                        active_power = resolve_power_profile(
                            settings.auto_battery_saver,
                            detect_power_profile(),
                        );
                        popover.set_battery_saver_active(active_power == PowerProfile::BatterySaver);
                        apply_active_state(
                            &settings,
                            active_power,
                            popover.is_visible(),
                            enrollment.is_some(),
                            suspended,
                            demo,
                            &mut camera,
                            &mut overlay,
                            &mut engine,
                            &mut current_output,
                            &mut current_faces,
                            &mut auth_tags,
                            &mut mismatch_streak,
                            &mut last_secondary_unauthorized,
                            &flags,
                            &enrolled_faces,
                        );
                        popover_needs_repaint = true;
                    }
                    if pa.multi_monitor_changed {
                        overlay.set_multi_monitor(settings.multi_monitor);
                        engine.config.monitor_span = overlay.monitor_span();
                    }
                    if pa.window_clear_changed {
                        sync_window_blur_mode(&mut popover, &mut overlay, settings.keep_window_clear);
                    }
                    if pa.autostart_changed {
                        crate::settings::sync_autostart(settings.start_with_windows);
                    }
                    if let Some(enabled) = pa.auth_toggled {
                        tray.set_authorized_faces_checked(enabled);
                        if !enabled {
                            perform_emergency_unlock(
                                &mut settings,
                                &mut engine,
                                &mut overlay,
                                &tray,
                                &flags,
                                &mut enrollment,
                                &mut mismatch_streak,
                                &mut last_secondary_unauthorized,
                                &mut auth_tags,
                                &mut current_output,
                            );
                        } else if enrolled_faces.is_empty() {
                            start_enrollment(&enrolled_faces, &mut enrollment, &flags);
                            camera.set_subsample_half(false);
                            camera.set_capture_raw(false);
                            overlay.set_target(0.0, ShieldReason::None, None);
                            current_output = ShieldOutput::CLEAR;
                        } else {
                            flags.auth_enabled.store(true, Ordering::Relaxed);
                            flags.force_embed.store(true, Ordering::Relaxed);
                        }
                    }
                    if pa.start_enrollment {
                        enroll_notice = None;
                        start_enrollment(&enrolled_faces, &mut enrollment, &flags);
                        camera.set_subsample_half(false);
                        overlay.set_target(0.0, ShieldReason::None, None);
                        current_output = ShieldOutput::CLEAR;
                    }
                    if pa.cancel_enrollment {
                        enrollment = None;
                        flags.enrolling.store(false, Ordering::Relaxed);
                        camera.set_subsample_half(!popover.is_visible());
                        camera.set_capture_raw(
                            settings.authorized_faces_only
                                && !enrolled_faces.is_empty()
                                && !popover.is_visible(),
                        );
                        if settings.authorized_faces_only && enrolled_faces.is_empty() {
                            settings.authorized_faces_only = false;
                            settings.save();
                            tray.set_authorized_faces_checked(false);
                        }
                    }
                    if let Some(id) = pa.remove_face_id {
                        enrolled_faces.retain(|f| f.id != id);
                        save_enrolled_faces(&enrolled_faces);
                        if enrolled_faces.is_empty() && settings.authorized_faces_only {
                            perform_emergency_unlock(
                                &mut settings,
                                &mut engine,
                                &mut overlay,
                                &tray,
                                &flags,
                                &mut enrollment,
                                &mut mismatch_streak,
                                &mut last_secondary_unauthorized,
                                &mut auth_tags,
                                &mut current_output,
                            );
                        } else {
                            flags.force_embed.store(true, Ordering::Relaxed);
                        }
                    }
                    if pa.clear_all_faces {
                        enrolled_faces.clear();
                        enroll_notice = None;
                        save_enrolled_faces(&enrolled_faces);
                        perform_emergency_unlock(
                            &mut settings,
                            &mut engine,
                            &mut overlay,
                            &tray,
                            &flags,
                            &mut enrollment,
                            &mut mismatch_streak,
                            &mut last_secondary_unauthorized,
                            &mut auth_tags,
                            &mut current_output,
                        );
                    }
                    if pa.faces_renamed {
                        save_enrolled_faces(&enrolled_faces);
                        flags.force_embed.store(true, Ordering::Relaxed);
                    }
                    if pa.settings_changed {
                        settings.save();
                        active_power = resolve_power_profile(
                            settings.auto_battery_saver,
                            detect_power_profile(),
                        );
                        popover.set_battery_saver_active(active_power == PowerProfile::BatterySaver);
                        apply_active_state(
                            &settings,
                            active_power,
                            popover.is_visible(),
                            enrollment.is_some(),
                            suspended,
                            demo,
                            &mut camera,
                            &mut overlay,
                            &mut engine,
                            &mut current_output,
                            &mut current_faces,
                            &mut auth_tags,
                            &mut mismatch_streak,
                            &mut last_secondary_unauthorized,
                            &flags,
                            &enrolled_faces,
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
                // Hidden state transitions are handled centrally above via `visibility_transition`.
            }

            let cam_unavailable = matches!(camera_status, CameraStatus::Unavailable(_));
            tray.set_status(TrayStatus::from_state(
                settings.enabled,
                cam_unavailable,
                current_output.reason,
            ));

            let anim_still_active = popover.is_visible()
                && (Instant::now() < popover_anim_until
                    || enrollment.is_some()
                    || matches!(
                        update_ui.status,
                        UpdateStatus::Checking | UpdateStatus::Downloading { .. }
                    ));
            let frame_period = if !overlay.is_clear() {
                Some(OVERLAY_FRAME_INTERVAL)
            } else if anim_still_active {
                Some(ui_interval)
            } else {
                None
            };
            if let Some(period) = frame_period {
                let now = Instant::now();
                if next_frame_deadline <= now {
                    next_frame_deadline = now + period;
                } else {
                    while next_frame_deadline + period <= now {
                        next_frame_deadline += period;
                    }
                }
                let wait_dur = next_frame_deadline.saturating_duration_since(now);
                let max_wait = period.as_millis().clamp(16, 80) as u32;
                let mut wait_handles = [HANDLE::default(); 2];
                let mut n_handles = 0usize;
                if let Some(ref timer) = frame_timer {
                    if timer.arm(wait_dur) {
                        wait_handles[n_handles] = timer.handle;
                        n_handles += 1;
                    }
                }
                if let Some(ref ev) = wake_event {
                    wait_handles[n_handles] = ev.0;
                    n_handles += 1;
                }
                if n_handles > 0 {
                    let _ = MsgWaitForMultipleObjectsEx(
                        Some(&wait_handles[..n_handles]),
                        max_wait,
                        QS_ALLINPUT,
                        MWMO_INPUTAVAILABLE,
                    );
                } else {
                    let _ = MsgWaitForMultipleObjectsEx(
                        None,
                        wait_dur.as_millis().clamp(1, max_wait as u128) as u32,
                        QS_ALLINPUT,
                        MWMO_INPUTAVAILABLE,
                    );
                }
                next_frame_deadline += period;
            } else if let Some(ref ev) = wake_event {
                let handles = [ev.0];
                let _ = MsgWaitForMultipleObjectsEx(
                    Some(&handles),
                    500,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                );
                next_frame_deadline = Instant::now();
            } else {
                let _ = MsgWaitForMultipleObjectsEx(None, 50, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                next_frame_deadline = Instant::now();
            }
        }

        camera.stop();
        let _ = WTSUnRegisterSessionNotification(coord_hwnd);
        let _ = DestroyWindow(coord_hwnd);
    }

    Ok(())
}

struct HighResFrameTimer {
    handle: HANDLE,
}

impl HighResFrameTimer {
    fn new() -> Option<Self> {
        unsafe {
            CreateWaitableTimerExW(
                None,
                windows::core::PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .ok()
            .map(|handle| Self { handle })
        }
    }

    fn arm(&self, dur: Duration) -> bool {
        // Negative 100-nanosecond relative due time; minimum 100 us so kernel wakes promptly.
        let ticks = -((dur.as_nanos() / 100).max(1_000) as i64);
        unsafe { SetWaitableTimer(self.handle, &ticks, 0, None, None, false).is_ok() }
    }
}

impl Drop for HighResFrameTimer {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

pub(crate) fn should_quit_on_close(keep_in_tray_on_close: bool) -> bool {
    !keep_in_tray_on_close
}

fn visibility_transition(prev_visible: bool, cur_visible: bool) -> Option<bool> {
    if prev_visible != cur_visible {
        Some(cur_visible)
    } else {
        None
    }
}

fn sync_window_blur_mode(
    popover: &mut PopoverWindow,
    overlay: &mut ShieldOverlayController,
    keep_window_clear: bool,
) {
    let active = popover.is_visible() && keep_window_clear;
    popover.apply_blur_exclusion(active);
    overlay.set_excluded_window(if active { Some(popover.hwnd()) } else { None });
}

fn reset_settings_to_defaults(settings: &mut Settings, engine: &mut ShieldEngine) {
    let span = engine.config.monitor_span;
    *settings = Settings::default();
    let mut cfg = settings.engine_config();
    cfg.monitor_span = span;
    *engine = ShieldEngine::new(cfg, None);
}

#[allow(clippy::too_many_arguments)]
fn compute_camera_cadence(
    popover_visible: bool,
    look_away_enabled: bool,
    absent_enabled: bool,
    intruder_enabled: bool,
    output_level: f64,
    calibrating: bool,
    face_count: usize,
    has_close_secondary: bool,
    deviation: f64,
    comfort_zone: f64,
    mismatch_streak: u8,
    enrolling: bool,
) -> CameraCadence {
    let look_away_fast = look_away_enabled
        && (output_level > 0.0 || calibrating || deviation > comfort_zone * 0.35);
    let absent_fast = (look_away_enabled || absent_enabled) && face_count == 0;
    let intruder_fast = intruder_enabled && (has_close_secondary || face_count > 1);

    if popover_visible
        || enrolling
        || mismatch_streak > 0
        || look_away_fast
        || absent_fast
        || intruder_fast
    {
        CameraCadence::Fast
    } else if !look_away_enabled {
        CameraCadence::Passive
    } else {
        CameraCadence::Resting
    }
}

fn should_revert_empty_auth(
    settings: &Settings,
    enrolled_faces: &[EnrolledFace],
    enrollment: &Option<EnrollmentCollector>,
) -> bool {
    settings.authorized_faces_only && enrolled_faces.is_empty() && enrollment.is_none()
}

pub(crate) fn required_mismatch_strikes(primary_verified_in_session: bool) -> u8 {
    if primary_verified_in_session {
        MISMATCH_LOCK_STRIKES_VERIFIED
    } else {
        MISMATCH_LOCK_STRIKES_UNVERIFIED
    }
}

/// Pauses mismatch strikes for head turns or shoulder tilts once the primary face is verified.
pub(crate) fn should_pause_mismatch_for_angle(
    primary_verified_in_session: bool,
    sample: &FaceSample,
    center: Option<HeadPose>,
) -> bool {
    if !primary_verified_in_session {
        return false;
    }
    let (cy, cp) = center.map(|c| (c.yaw, c.pitch)).unwrap_or((0.0, 0.0));
    let rel_yaw = (sample.yaw - cy).abs();
    let rel_pitch = (sample.pitch - cp).abs();
    rel_yaw > FACE_ID_FRONTAL_YAW_LIMIT
        || rel_pitch > FACE_ID_FRONTAL_PITCH_LIMIT
        || sample.yaw.abs() > 32.0
        || sample.pitch.abs() > 26.0
        || sample.roll.abs() > FACE_ID_FRONTAL_ROLL_LIMIT
}

/// Decides whether a sub-threshold primary embedding should be paused instead of counting
/// as a stranger strike (protects verified owners during water sips, chin rests, head tilts,
/// and brief borderline lighting dips without shielding unverified strangers).
pub(crate) fn should_pause_primary_mismatch(
    primary_verified_in_session: bool,
    score: f32,
    threshold: f32,
    sample: &FaceSample,
    center: Option<HeadPose>,
    eye_roll_deg: f64,
    occluded_or_distorted: bool,
) -> bool {
    if !primary_verified_in_session {
        return false;
    }
    if occluded_or_distorted {
        return true;
    }
    if should_pause_mismatch_for_angle(true, sample, center)
        || eye_roll_deg.abs() > FACE_ID_EYE_ROLL_LIMIT
    {
        return true;
    }
    score >= (threshold - VERIFIED_BORDERLINE_MARGIN)
}

fn average_normalized(samples: &[Vec<f32>]) -> Option<Vec<f32>> {
    let first = samples.first()?;
    let dim = first.len();
    if dim == 0 {
        return None;
    }
    let mut avg = vec![0.0f32; dim];
    let mut count = 0usize;
    for s in samples {
        if s.len() == dim {
            for (a, &b) in avg.iter_mut().zip(s.iter()) {
                *a += b;
            }
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    let inv = 1.0 / (count as f32);
    for v in &mut avg {
        *v *= inv;
    }
    l2_normalize(&mut avg);
    Some(avg)
}

fn resolve_power_profile(auto_battery_saver: bool, hw_power: PowerProfile) -> PowerProfile {
    if auto_battery_saver {
        hw_power
    } else {
        PowerProfile::AcRealtime
    }
}

fn finalize_enrollment(
    enrolled_faces: &mut Vec<EnrolledFace>,
    enrollment: &mut Option<EnrollmentCollector>,
) -> Option<Option<String>> {
    let col = enrollment.as_ref()?;
    let front_avg = average_normalized(&col.center_samples)?;
    let mut extras = Vec::new();
    for bucket in &col.octant_samples {
        if let Some(c) = average_normalized(bucket) {
            extras.push(c);
        }
    }

    let duplicate_match = best_face_match(&front_avg, enrolled_faces)
        .filter(|(_, score)| *score >= DUPLICATE_ENROLL_SIMILARITY)
        .map(|(profile, _)| (profile.id, profile.label.clone()));

    let label = col.label.clone();
    let notice = if let Some((existing_id, existing_label)) = duplicate_match {
        if let Some(existing) = enrolled_faces.iter_mut().find(|f| f.id == existing_id) {
            if existing.embedding.len() == front_avg.len() {
                for (a, &b) in existing.embedding.iter_mut().zip(front_avg.iter()) {
                    *a = 0.5 * *a + 0.5 * b;
                }
                l2_normalize(&mut existing.embedding);
            }
            if !extras.is_empty() {
                existing.extra_embeddings = extras;
            }
        }
        Some(format!("Already enrolled as {existing_label}"))
    } else {
        enrolled_faces.push(EnrolledFace {
            id: next_face_id(enrolled_faces),
            label,
            embedding: front_avg,
            extra_embeddings: extras,
        });
        None
    };
    *enrollment = None;
    Some(notice)
}

/// Drives the Face ID center-lock + 60-tick 360° head-sweep enrollment state machine.
/// Returns `Some(notice)` once all 60/60 radial sectors are filled and saved into `enrolled_faces`.
fn process_enrollment_frame(
    enrolled_faces: &mut Vec<EnrolledFace>,
    enrollment: &mut Option<EnrollmentCollector>,
    primary_sample: Option<&FaceSample>,
    emb: Option<Vec<f32>>,
    _time_secs: f64,
) -> Option<Option<String>> {
    let col = enrollment.as_mut()?;
    let Some(sample) = primary_sample else {
        col.face_present = false;
        col.smooth_dx *= 0.85;
        col.smooth_dy *= 0.85;
        return None;
    };
    col.face_present = true;

    if !col.center_locked {
        col.smooth_dx = 0.0;
        col.smooth_dy = 0.0;
        if sample.yaw.abs() <= 18.0 && sample.pitch.abs() <= 16.0 {
            if let Some(e) = emb {
                col.center_samples.push(e);
                col.base_yaw_sum += sample.yaw;
                col.base_pitch_sum += sample.pitch;
                if col.center_samples.len() >= FACE_ID_CENTER_SAMPLES {
                    let n = col.center_samples.len() as f64;
                    col.base_yaw = col.base_yaw_sum / n;
                    col.base_pitch = col.base_pitch_sum / n;
                    col.center_locked = true;
                }
            }
        }
        return None;
    }

    // Mirrored camera directions: own left (+yaw) moves negative X; down (+pitch) moves positive Y.
    let deg_dx = -(sample.yaw - col.base_yaw) as f32;
    let deg_dy = (sample.pitch - col.base_pitch) as f32;
    let raw_nx = (deg_dx / 24.0).clamp(-1.0, 1.0);
    let raw_ny = (deg_dy / 20.0).clamp(-1.0, 1.0);
    col.smooth_dx += 0.22 * (raw_nx - col.smooth_dx);
    col.smooth_dy += 0.22 * (raw_ny - col.smooth_dy);

    let radius = deg_dx.hypot(deg_dy);
    if radius >= FACE_ID_SWEEP_RADIUS_DEG {
        let angle = deg_dy.atan2(deg_dx).rem_euclid(std::f32::consts::TAU);
        let sector =
            ((angle / std::f32::consts::TAU * (FACE_ID_SECTORS as f32)).round() as usize)
                % FACE_ID_SECTORS;
        for off in [-1isize, 0, 1] {
            let s = (sector as isize + off).rem_euclid(FACE_ID_SECTORS as isize) as usize;
            col.sectors |= 1u64 << s;
        }
        // Smoothly bridge short fast sweeps along the shorter angular path.
        if let Some(prev) = col.last_sector {
            let cw = (sector + FACE_ID_SECTORS - prev) % FACE_ID_SECTORS;
            let ccw = (prev + FACE_ID_SECTORS - sector) % FACE_ID_SECTORS;
            if cw > 1 && cw <= 6 {
                for step in 1..cw {
                    col.sectors |= 1u64 << ((prev + step) % FACE_ID_SECTORS);
                }
            } else if ccw > 1 && ccw <= 6 {
                for step in 1..ccw {
                    col.sectors |= 1u64 << ((sector + step) % FACE_ID_SECTORS);
                }
            }
        }
        col.last_sector = Some(sector);

        // 8 compass octants around circle -> complete 9-angle 3D face profile
        let octant = ((angle / std::f32::consts::TAU * 8.0).round() as usize) % 8;
        if let Some(e) = emb {
            if col.octant_samples[octant].len() < 2 {
                col.octant_samples[octant].push(e);
            }
        }
    }

    if col.sectors == FACE_ID_COMPLETE_MASK {
        return finalize_enrollment(enrolled_faces, enrollment);
    }
    None
}

fn start_enrollment(
    enrolled_faces: &[EnrolledFace],
    enrollment: &mut Option<EnrollmentCollector>,
    flags: &WorkerFlags,
) {
    let label = next_face_label(enrolled_faces);
    *enrollment = Some(EnrollmentCollector::new(label));
    flags.enrolling.store(true, Ordering::Relaxed);
    flags.cadence.store(CameraCadence::Fast as u8, Ordering::Relaxed);
}

#[allow(clippy::too_many_arguments)]
fn perform_emergency_unlock(
    settings: &mut Settings,
    engine: &mut ShieldEngine,
    overlay: &mut ShieldOverlayController,
    tray: &TrayController,
    flags: &WorkerFlags,
    enrollment: &mut Option<EnrollmentCollector>,
    mismatch_streak: &mut u8,
    last_secondary_unauthorized: &mut bool,
    auth_tags: &mut Vec<FaceAuthTag>,
    current_output: &mut ShieldOutput,
) {
    settings.authorized_faces_only = false;
    settings.save();
    tray.set_authorized_faces_checked(false);
    *enrollment = None;
    flags.enrolling.store(false, Ordering::Relaxed);
    flags.auth_enabled.store(false, Ordering::Relaxed);
    flags.mismatch_active.store(false, Ordering::Relaxed);
    flags.primary_verified.store(false, Ordering::Relaxed);
    *mismatch_streak = 0;
    *last_secondary_unauthorized = false;
    auth_tags.clear();
    engine.clear_intruder_hold();
    if current_output.reason == ShieldReason::Intruder {
        *current_output = ShieldOutput::CLEAR;
        overlay.set_target(0.0, ShieldReason::None, None);
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_active_state(
    settings: &Settings,
    active_power: PowerProfile,
    popover_visible: bool,
    enrolling: bool,
    suspended: bool,
    demo: bool,
    camera: &mut CameraCapture,
    overlay: &mut ShieldOverlayController,
    engine: &mut ShieldEngine,
    current_output: &mut ShieldOutput,
    current_faces: &mut Vec<DetectedFace>,
    auth_tags: &mut Vec<FaceAuthTag>,
    mismatch_streak: &mut u8,
    last_secondary_unauthorized: &mut bool,
    flags: &WorkerFlags,
    enrolled_faces: &[EnrolledFace],
) {
    engine.config = settings.engine_config_for_power(active_power);
    engine.config.monitor_span = overlay.monitor_span();
    overlay.max_radius = settings.blur_strength;
    let is_battery = active_power == PowerProfile::BatterySaver;
    let auth_active = settings.authorized_faces_only && !enrolled_faces.is_empty();
    camera.set_battery_saver(is_battery);
    camera.set_subsample_half(!popover_visible && !enrolling);
    camera.set_capture_raw(auth_active && !popover_visible && !enrolling);
    flags.battery_saver.store(is_battery, Ordering::Relaxed);
    flags
        .look_away_enabled
        .store(settings.look_away_enabled, Ordering::Relaxed);
    flags.auth_enabled.store(auth_active, Ordering::Relaxed);
    flags
        .check_intruder_auth
        .store(settings.intruder_enabled, Ordering::Relaxed);
    flags.secondary_min_area_bits.store(
        (settings.intruder_min_area as f32).to_bits(),
        Ordering::Relaxed,
    );

    if demo {
        return;
    }

    if settings.needs_camera(popover_visible) && !suspended {
        camera.start();
    } else {
        camera.stop();
        overlay.clear();
        *current_output = ShieldOutput::CLEAR;
        current_faces.clear();
        auth_tags.clear();
        *mismatch_streak = 0;
        *last_secondary_unauthorized = false;
        flags.mismatch_active.store(false, Ordering::Relaxed);
        *engine = ShieldEngine::new(
            settings.engine_config_for_power(active_power),
            settings.saved_head_pose(),
        );
        engine.config.monitor_span = overlay.monitor_span();
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_detector_worker(
    cam_rx: Receiver<CameraEvent>,
    _cadence: Arc<AtomicU8>,
    popover_visible: Arc<AtomicBool>,
    look_away_enabled: Arc<AtomicBool>,
    auth_enabled: Arc<AtomicBool>,
    enrolling: Arc<AtomicBool>,
    force_embed: Arc<AtomicBool>,
    mismatch_active: Arc<AtomicBool>,
    primary_verified: Arc<AtomicBool>,
    check_intruder_auth: Arc<AtomicBool>,
    away_active: Arc<AtomicBool>,
    battery_saver: Arc<AtomicBool>,
    secondary_min_area_bits: Arc<AtomicU32>,
    buffer_pool: Arc<Mutex<Vec<Vec<u8>>>>,
    raw_buffer_pool: Arc<Mutex<Vec<Vec<u8>>>>,
    wake_event: Option<Arc<WakeEvent>>,
) -> Receiver<WorkerMsg> {
    let (tx, rx) = mpsc::sync_channel(4);
    thread::Builder::new()
        .name("sideeye-detector".to_string())
        .spawn(move || {
            let mut detector = match FaceDetector::new() {
                Ok(d) => Some(d),
                Err(err) => {
                    let _ = tx.send(WorkerMsg::CameraStatus(CameraStatus::Unavailable(err)));
                    if let Some(ev) = wake_event.as_ref() {
                        ev.signal();
                    }
                    None
                }
            };

            let mut prev_face_count = 0usize;
            let mut prev_primary_box: Option<[f32; 4]> = None;
            let mut last_embed_time = -10.0f64;
            let mut last_enroll_time = -10.0f64;

            while let Ok(evt) = cam_rx.recv() {
                match evt {
                    CameraEvent::Status(st) => {
                        let _ = tx.send(WorkerMsg::CameraStatus(st));
                        if let Some(ev) = wake_event.as_ref() {
                            ev.signal();
                        }
                    }
                    CameraEvent::Frame(frame) => {
                        let is_enrolling = enrolling.load(Ordering::Relaxed);
                        let is_auth = auth_enabled.load(Ordering::Relaxed);
                        let min_area = f32::from_bits(secondary_min_area_bits.load(Ordering::Relaxed)) as f64;
                        let mut faces = if let Some(det) = detector.as_mut() {
                            if !is_auth && !is_enrolling && det.has_embedder_loaded() {
                                det.unload_embedder();
                            }
                            det.detect_with_options(
                                &frame.rgb,
                                frame.width,
                                frame.height,
                                look_away_enabled.load(Ordering::Relaxed),
                                away_active.load(Ordering::Relaxed),
                                popover_visible.load(Ordering::Relaxed),
                                min_area,
                                check_intruder_auth.load(Ordering::Relaxed),
                                is_enrolling,
                                battery_saver.load(Ordering::Relaxed),
                            )
                            .unwrap_or_default()
                        } else {
                            Vec::new()
                        };

                        let primary_idx = faces
                            .iter()
                            .enumerate()
                            .max_by(|(_, a), (_, b)| a.sample.area.total_cmp(&b.sample.area))
                            .map(|(i, _)| i);

                        let mut enroll_embedding = None;
                        if is_enrolling {
                            if let (Some(pidx), Some(det)) = (primary_idx, detector.as_mut()) {
                                if frame.time_secs - last_enroll_time >= ENROLL_SAMPLE_INTERVAL_SECS
                                {
                                    last_enroll_time = frame.time_secs;
                                    enroll_embedding = det
                                        .embed_face(
                                            &frame.rgb,
                                            frame.width,
                                            frame.height,
                                            &faces[pidx].kps_norm,
                                        )
                                        .ok();
                                }
                            }
                        }

                        let mut embeddings = Vec::new();
                        if auth_enabled.load(Ordering::Relaxed) && !faces.is_empty() {
                            let is_verified = primary_verified.load(Ordering::Relaxed);
                            let in_mismatch = mismatch_active.load(Ordering::Relaxed);
                            let (shift_c, shift_w) = if is_verified && !in_mismatch {
                                (0.14, 0.10)
                            } else {
                                (0.08, 0.06)
                            };
                            let cur_box = primary_idx.map(|i| faces[i].box_norm);
                            let box_shifted = match (prev_primary_box, cur_box) {
                                (Some(a), Some(b)) => {
                                    let cx_a = a[0] + a[2] * 0.5;
                                    let cy_a = a[1] + a[3] * 0.5;
                                    let cx_b = b[0] + b[2] * 0.5;
                                    let cy_b = b[1] + b[3] * 0.5;
                                    (cx_a - cx_b).abs() > shift_c
                                        || (cy_a - cy_b).abs() > shift_c
                                        || (a[2] - b[2]).abs() > shift_w
                                }
                                _ => true,
                            };

                            let interval = if in_mismatch {
                                MISMATCH_RECHECK_SECS
                            } else {
                                EMBED_REFRESH_SECS
                            };
                            let should_embed = force_embed.swap(false, Ordering::Relaxed)
                                || prev_face_count != faces.len()
                                || box_shifted
                                || (frame.time_secs - last_embed_time >= interval);

                            if should_embed {
                                last_embed_time = frame.time_secs;
                                embeddings.resize(faces.len(), None);
                                let check_all = check_intruder_auth.load(Ordering::Relaxed);
                                if let Some(det) = detector.as_mut() {
                                    for (i, face) in faces.iter_mut().enumerate() {
                                        if Some(i) == primary_idx || check_all {
                                            embeddings[i] = match frame.raw.as_ref() {
                                                Some(raw) => det
                                                    .embed_face_from_raw(raw, &face.kps_norm)
                                                    .or_else(|_| {
                                                        det.embed_face(
                                                            &frame.rgb,
                                                            frame.width,
                                                            frame.height,
                                                            &face.kps_norm,
                                                        )
                                                    })
                                                    .ok(),
                                                None => det
                                                    .embed_face(
                                                        &frame.rgb,
                                                        frame.width,
                                                        frame.height,
                                                        &face.kps_norm,
                                                    )
                                                    .ok(),
                                            };
                                            // Populate real yaw/pitch/roll on demand while rechecking
                                            // a suspected mismatch so head turns/tilts pause strikes.
                                            if in_mismatch
                                                && Some(i) == primary_idx
                                                && face.sample.yaw == 0.0
                                                && face.sample.pitch == 0.0
                                                && face.sample.roll == 0.0
                                            {
                                                if let Some((yaw, pitch, roll)) = det
                                                    .estimate_pose_for_face(
                                                        &frame.rgb,
                                                        frame.width,
                                                        frame.height,
                                                        face.box_norm,
                                                        &face.kps_norm,
                                                    )
                                                {
                                                    face.sample = FaceSample::new(
                                                        yaw,
                                                        pitch,
                                                        face.sample.area,
                                                    )
                                                    .with_roll(roll);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            prev_primary_box = cur_box;
                        } else {
                            prev_primary_box = None;
                        }
                        if let Some(raw) = frame.raw {
                            if auth_enabled.load(Ordering::Relaxed) {
                                if let Ok(mut pool) = raw_buffer_pool.try_lock() {
                                    if pool.is_empty() {
                                        pool.push(raw.data);
                                    }
                                }
                            }
                        }
                        prev_face_count = faces.len();

                        let send_rgb = if popover_visible.load(Ordering::Relaxed) {
                            Some(frame.rgb)
                        } else {
                            if let Ok(mut pool) = buffer_pool.try_lock() {
                                if pool.len() < 3 {
                                    pool.push(frame.rgb);
                                }
                            }
                            None
                        };
                        let _ = tx.try_send(WorkerMsg::FrameResult {
                            faces,
                            embeddings,
                            enroll_embedding,
                            rgb: send_rgb,
                            width: frame.width,
                            height: frame.height,
                            time_secs: frame.time_secs,
                        });
                        if let Some(ev) = wake_event.as_ref() {
                            ev.signal();
                        }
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
            } else if id == HOTKEY_UNLOCK_ID {
                events.emergency_unlock = true;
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
            } else if wparam.0 == PBT_APMPOWERSTATUSCHANGE {
                events.power_changed = true;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enrollment_completes_5_samples_and_keeps_authorized_faces_enabled() {
        let mut settings = Settings::default();
        let mut enrolled_faces: Vec<EnrolledFace> = Vec::new();
        let mut enrollment: Option<EnrollmentCollector> = None;
        let flags = Arc::new(WorkerFlags::default());

        // Simulating the fixed toggle flow: settings turns true and start_enrollment starts.
        settings.authorized_faces_only = true;
        start_enrollment(&enrolled_faces, &mut enrollment, &flags);
        assert!(flags.enrolling.load(Ordering::Relaxed));
        assert!(
            !should_revert_empty_auth(&settings, &enrolled_faces, &enrollment),
            "should not revert authorized_faces_only while enrollment is active"
        );

        for _ in 0..(FACE_ID_CENTER_SAMPLES - 1) {
            let mut sample = vec![0.0f32; 128];
            sample[0] = 1.0;
            assert!(process_enrollment_frame(
                &mut enrolled_faces,
                &mut enrollment,
                Some(&FaceSample::new(0.0, 0.0, 0.1)),
                Some(sample),
                0.1
            )
            .is_none());
            assert!(!should_revert_empty_auth(&settings, &enrolled_faces, &enrollment));
        }

        let mut last_center = vec![0.0f32; 128];
        last_center[0] = 1.0;
        assert!(process_enrollment_frame(
            &mut enrolled_faces,
            &mut enrollment,
            Some(&FaceSample::new(0.0, 0.0, 0.1)),
            Some(last_center),
            0.3
        )
        .is_none());
        assert_eq!(finalize_enrollment(&mut enrolled_faces, &mut enrollment), Some(None));
        assert!(enrollment.is_none());
        assert_eq!(enrolled_faces.len(), 1);
        assert_eq!(enrolled_faces[0].label, "Face 1");
        assert!(!should_revert_empty_auth(&settings, &enrolled_faces, &enrollment));
        assert!(settings.authorized_faces_only);

        // Re-enrolling a very similar face (similarity >= 0.75) updates the existing profile cleanly.
        enrolled_faces[0].label = "Kishor".to_string();
        start_enrollment(&enrolled_faces, &mut enrollment, &flags);
        for i in 0..FACE_ID_CENTER_SAMPLES {
            let mut dup = vec![0.0f32; 128];
            dup[0] = 0.98;
            dup[1] = 0.2;
            l2_normalize(&mut dup);
            let _ = process_enrollment_frame(
                &mut enrolled_faces,
                &mut enrollment,
                Some(&FaceSample::new(0.0, 0.0, 0.1)),
                Some(dup),
                i as f64 * 0.1,
            );
        }
        let dup_notice = finalize_enrollment(&mut enrolled_faces, &mut enrollment);
        assert_eq!(
            dup_notice,
            Some(Some("Already enrolled as Kishor".to_string()))
        );
        assert_eq!(enrolled_faces.len(), 1, "should not create duplicate face profile");
    }

    #[test]
    fn fast_tracking_triggers_on_popover_or_35_percent_deviation() {
        // Resting (8 fps): popover closed, centered within 35% of 15 deg (5.25 deg).
        assert_eq!(
            compute_camera_cadence(false, true, true, true, 0.0, false, 1, false, 5.0, 15.0, 0, false),
            CameraCadence::Resting
        );
        // Over 35% comfort zone -> 30 fps.
        assert_eq!(
            compute_camera_cadence(false, true, true, true, 0.0, false, 1, false, 5.5, 15.0, 0, false),
            CameraCadence::Fast
        );
        // Close secondary face present -> 30 fps.
        assert_eq!(
            compute_camera_cadence(false, true, true, true, 0.0, false, 2, true, 1.0, 15.0, 0, false),
            CameraCadence::Fast
        );
        // Popover visible while centered -> 30 fps.
        assert_eq!(
            compute_camera_cadence(true, true, true, true, 0.0, false, 1, false, 1.0, 15.0, 0, false),
            CameraCadence::Fast
        );
    }

    #[test]
    fn reset_defaults_restores_config_and_clears_center_while_keeping_faces() {
        let mut settings = Settings::default();
        settings.comfort_zone = 25.0;
        settings.intruder_min_area = 0.04;
        settings.hotkey_recenter = crate::settings::HotkeyBinding::from_combo(
            crate::settings::MOD_FLAG_CTRL | crate::settings::MOD_FLAG_SHIFT,
            b'X' as u32,
        );
        settings.set_saved_head_pose(Some(sideeye_core::HeadPose::new(6.0, -3.0)));
        let mut engine = ShieldEngine::new(settings.engine_config(), settings.saved_head_pose());
        assert!(engine.center.is_some());

        reset_settings_to_defaults(&mut settings, &mut engine);
        assert_eq!(settings, Settings::default());
        assert!(settings.saved_center.is_none());
        assert!(engine.center.is_none(), "reset must clear center for fresh auto-calibration");
        assert_eq!(settings.hotkey_recenter.label, "Ctrl+Alt+C");
    }

    #[test]
    fn passive_cadence_selected_when_look_away_off_and_idle() {
        assert_eq!(
            compute_camera_cadence(
                false, // popover_visible
                false, // look_away_enabled
                true,  // absent_enabled
                true,  // intruder_enabled
                0.0,   // output_level
                false, // calibrating
                1,     // face_count
                false, // has_close_secondary
                45.0,  // large head deviation ignored when look_away_enabled == false
                15.0,
                0,
                false,
            ),
            CameraCadence::Passive
        );
        // Active close secondary still boosts to Fast for intruder confirmation.
        assert_eq!(
            compute_camera_cadence(false, false, true, true, 0.0, false, 2, true, 0.0, 15.0, 0, false),
            CameraCadence::Fast
        );
    }

    #[test]
    fn angle_aware_auth_pauses_strikes_after_session_verification() {
        let front = FaceSample::new(4.0, 2.0, 0.10);
        let steep = FaceSample::new(46.0, 3.0, 0.10);
        let tilted = FaceSample::new(2.0, 2.0, 0.10).with_roll(26.0);
        assert!(!should_pause_mismatch_for_angle(false, &steep, None));
        assert!(!should_pause_mismatch_for_angle(true, &front, None));
        assert!(should_pause_mismatch_for_angle(true, &steep, None));
        assert!(should_pause_mismatch_for_angle(true, &tilted, None));

        // Unverified cold-start: always strict even on borderline or occluded faces.
        assert!(!should_pause_primary_mismatch(false, 0.34, 0.36, &front, None, 0.0, false));
        assert!(!should_pause_primary_mismatch(false, 0.15, 0.36, &front, None, 0.0, true));
        assert_eq!(required_mismatch_strikes(false), 3);
        assert_eq!(required_mismatch_strikes(true), 5);

        // Verified owner: paused for occlusion (water/palm), eye roll tilt, and borderline dips.
        assert!(should_pause_primary_mismatch(true, 0.12, 0.36, &front, None, 0.0, true));
        assert!(should_pause_primary_mismatch(true, 0.20, 0.36, &front, None, 24.0, false));
        assert!(should_pause_primary_mismatch(true, 0.31, 0.36, &front, None, 0.0, false));

        // Verified owner replaced by a clear unobstructed frontal stranger -> counts strike!
        assert!(!should_pause_primary_mismatch(true, 0.18, 0.36, &front, None, 2.0, false));
    }

    #[test]
    fn face_id_enrollment_sweeps_360_sectors_and_saves_multi_angle_profile() {
        let mut settings = Settings::default();
        settings.authorized_faces_only = true;
        let mut enrolled_faces: Vec<EnrolledFace> = Vec::new();
        let mut enrollment: Option<EnrollmentCollector> = None;
        let flags = Arc::new(WorkerFlags::default());

        start_enrollment(&enrolled_faces, &mut enrollment, &flags);
        let mut emb_front = vec![0.0f32; 128];
        emb_front[0] = 1.0;

        // Capture center anchor samples.
        for i in 0..3 {
            let res = process_enrollment_frame(
                &mut enrolled_faces,
                &mut enrollment,
                Some(&FaceSample::new(2.0, -1.0, 0.10)),
                Some(emb_front.clone()),
                i as f64 * 0.15,
            );
            assert!(res.is_none());
        }
        assert!(enrollment.as_ref().unwrap().to_progress().center_locked);

        // Sweep around all 60 directions (turn left/down/right/up in a circle).
        let mut completed = None;
        for step in 0..=60 {
            let angle = (step as f64) * std::f64::consts::TAU / 60.0;
            // Mirrored dx = -(yaw - base_yaw), dy = pitch - base_pitch
            let dyaw = -16.0 * angle.cos();
            let dpitch = 16.0 * angle.sin();
            let mut emb_dir = vec![0.0f32; 128];
            emb_dir[0] = 0.7;
            emb_dir[1 + (step % 4)] = 0.7;
            l2_normalize(&mut emb_dir);
            completed = process_enrollment_frame(
                &mut enrolled_faces,
                &mut enrollment,
                Some(&FaceSample::new(2.0 + dyaw, -1.0 + dpitch, 0.10)),
                Some(emb_dir),
                1.0 + step as f64 * 0.2,
            );
            if completed.is_some() {
                break;
            }
        }
        assert!(completed.is_some(), "360 sweep should complete enrollment");
        assert!(enrollment.is_none());
        assert_eq!(enrolled_faces.len(), 1);
        assert!(
            !enrolled_faces[0].extra_embeddings.is_empty(),
            "side-angle centroids should be saved in extra_embeddings"
        );
    }

    #[test]
    fn visibility_edge_detects_both_restore_and_minimize() {
        assert_eq!(visibility_transition(false, true), Some(true));
        assert_eq!(visibility_transition(true, false), Some(false));
        assert_eq!(visibility_transition(true, true), None);
        assert_eq!(visibility_transition(false, false), None);
    }

    #[test]
    fn face_id_requires_all_60_ticks_and_stores_9_angle_profile() {
        let mut enrolled_faces: Vec<EnrolledFace> = Vec::new();
        let mut enrollment: Option<EnrollmentCollector> = None;
        let flags = Arc::new(WorkerFlags::default());

        start_enrollment(&enrolled_faces, &mut enrollment, &flags);
        let mut emb_front = vec![0.0f32; 128];
        emb_front[0] = 1.0;

        for i in 0..3 {
            assert!(process_enrollment_frame(
                &mut enrolled_faces,
                &mut enrollment,
                Some(&FaceSample::new(0.0, 0.0, 0.10)),
                Some(emb_front.clone()),
                i as f64 * 0.1,
            )
            .is_none());
        }

        // Half-circle sweep (0..pi): must NOT finish early.
        for step in 0..15 {
            let angle = (step as f64) * std::f64::consts::PI / 15.0;
            let dyaw = -16.0 * angle.cos();
            let dpitch = 16.0 * angle.sin();
            let mut emb_dir = vec![0.0f32; 128];
            emb_dir[1 + (step % 8)] = 1.0;
            let res = process_enrollment_frame(
                &mut enrolled_faces,
                &mut enrollment,
                Some(&FaceSample::new(dyaw, dpitch, 0.10)),
                Some(emb_dir),
                1.0 + step as f64 * 0.1,
            );
            assert!(res.is_none(), "must not complete before all 60 ticks are filled");
        }
        let mid_prog = enrollment.as_ref().unwrap().to_progress();
        assert_eq!(mid_prog.target, 60);
        assert!(mid_prog.face_id_sectors.count_ones() < 60);

        // Complete the full 360° circle across all 60 ticks.
        let mut completed = None;
        for step in 0..=60 {
            let angle = (step as f64) * std::f64::consts::TAU / 60.0;
            let dyaw = -16.0 * angle.cos();
            let dpitch = 16.0 * angle.sin();
            let mut emb_dir = vec![0.0f32; 128];
            emb_dir[1 + ((step * 8 / 60) % 8)] = 1.0;
            completed = process_enrollment_frame(
                &mut enrolled_faces,
                &mut enrollment,
                Some(&FaceSample::new(dyaw, dpitch, 0.10)),
                Some(emb_dir),
                3.0 + step as f64 * 0.1,
            );
            if completed.is_some() {
                break;
            }
        }
        assert!(completed.is_some(), "expected completion once all 60 ticks fill");
        assert!(enrollment.is_none());
        assert_eq!(enrolled_faces.len(), 1);
        assert_eq!(
            enrolled_faces[0].extra_embeddings.len(),
            8,
            "expected all 8 compass octants + 1 front anchor = 9 embeddings"
        );
    }

    #[test]
    fn power_status_update_toggles_battery_saver_config() {
        let s = Settings::default();
        assert_eq!(resolve_power_profile(false, PowerProfile::BatterySaver), PowerProfile::AcRealtime);
        assert_eq!(resolve_power_profile(true, PowerProfile::BatterySaver), PowerProfile::BatterySaver);
        let cfg = s.engine_config_for_power(PowerProfile::BatterySaver);
        assert_eq!(cfg.smoothing_min_cutoff, 1.8);
        assert!(!should_quit_on_close(true));
        assert!(should_quit_on_close(false));
    }
}
