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
use crate::detector::{l2_normalize, DetectedFace, FaceDetector};
use crate::hotkeys::{HotKeys, HOTKEY_PAUSE_ID, HOTKEY_RECENTER_ID, HOTKEY_UNLOCK_ID};
use crate::overlay::ShieldOverlayController;
use crate::settings::{
    best_face_match, load_enrolled_faces, next_face_id, next_face_label, save_enrolled_faces,
    EnrolledFace, Settings,
};
use crate::ui::popover::{EnrollmentProgress, FaceAuthTag, PopoverWindow};
use crate::ui::tray::{TrayAction, TrayController, TrayStatus};

const WTS_SESSION_LOCK: usize = 0x7;
const WTS_SESSION_UNLOCK: usize = 0x8;
const PBT_APMSUSPEND: usize = 0x4;
const PBT_APMRESUMESUSPEND: usize = 0x7;
const PBT_APMRESUMEAUTOMATIC: usize = 0x12;

/// Cap popover UI repaints to ~25 fps while open.
const POPOVER_FRAME_INTERVAL: Duration = Duration::from_millis(40);
/// Normal periodic embedding refresh while a face stays present.
const EMBED_REFRESH_SECS: f64 = 1.5;
/// Faster recheck interval while verifying a consecutive mismatch streak (~1.2s for 3 strikes).
const MISMATCH_RECHECK_SECS: f64 = 0.4;
/// Minimum interval between enrollment samples (~0.5s total for 5 samples).
const ENROLL_SAMPLE_INTERVAL_SECS: f64 = 0.10;
const ENROLL_TARGET_SAMPLES: usize = 5;
const MISMATCH_LOCK_STRIKES: u8 = 3;

#[derive(Default)]
struct WorkerFlags {
    fast_tracking: Arc<AtomicBool>,
    popover_visible: Arc<AtomicBool>,
    auth_enabled: Arc<AtomicBool>,
    enrolling: Arc<AtomicBool>,
    force_embed: Arc<AtomicBool>,
    mismatch_active: Arc<AtomicBool>,
    check_intruder_auth: Arc<AtomicBool>,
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
    samples: Vec<Vec<f32>>,
}

#[derive(Default)]
struct CoordEvents {
    toggle_pause: bool,
    recenter: bool,
    emergency_unlock: bool,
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
    let mut enrolled_faces = load_enrolled_faces();

    // Zero-profile failsafe: never enforce authorization if no profiles exist.
    if settings.authorized_faces_only && enrolled_faces.is_empty() {
        settings.authorized_faces_only = false;
        settings.save();
    }

    let mut engine = ShieldEngine::new(settings.engine_config(), settings.saved_head_pose());
    let mut overlay = ShieldOverlayController::new(settings.blur_strength, settings.multi_monitor);
    overlay.rebuild_monitors();

    let mut coord_events = Box::new(CoordEvents::default());
    let coord_hwnd = create_coord_hwnd(&mut *coord_events)?;
    let _hotkeys = HotKeys::register_defaults(coord_hwnd);
    unsafe {
        let _ = WTSRegisterSessionNotification(coord_hwnd, NOTIFY_FOR_THIS_SESSION);
    }

    let mut tray = TrayController::new(
        TrayStatus::from_state(settings.enabled, false, ShieldReason::None),
        settings.authorized_faces_only,
    )?;
    let mut popover = PopoverWindow::new(start_instant)?;
    if open_popover {
        popover.show();
    }

    let (mut camera, cam_rx) = CameraCapture::new(start_instant);
    let flags = WorkerFlags {
        fast_tracking: camera.fast_tracking_flag(),
        popover_visible: Arc::new(AtomicBool::new(popover.is_visible())),
        auth_enabled: Arc::new(AtomicBool::new(
            settings.authorized_faces_only && !enrolled_faces.is_empty(),
        )),
        enrolling: Arc::new(AtomicBool::new(false)),
        force_embed: Arc::new(AtomicBool::new(false)),
        mismatch_active: Arc::new(AtomicBool::new(false)),
        check_intruder_auth: Arc::new(AtomicBool::new(settings.intruder_enabled)),
    };

    let worker_rx = spawn_detector_worker(
        cam_rx,
        Arc::clone(&flags.fast_tracking),
        Arc::clone(&flags.popover_visible),
        Arc::clone(&flags.auth_enabled),
        Arc::clone(&flags.enrolling),
        Arc::clone(&flags.force_embed),
        Arc::clone(&flags.mismatch_active),
        Arc::clone(&flags.check_intruder_auth),
    );
    if !demo && settings.enabled {
        camera.start();
    }

    let mut log_file = if log_enabled { open_log_file() } else { None };
    let mut camera_status = CameraStatus::Unknown;
    let mut current_output = ShieldOutput::CLEAR;
    let mut current_faces: Vec<DetectedFace> = Vec::new();
    let mut auth_tags: Vec<FaceAuthTag> = Vec::new();
    let mut mismatch_streak: u8 = 0;
    let mut last_secondary_unauthorized = false;
    let mut enrollment: Option<EnrollmentCollector> = None;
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
                        flags.popover_visible.store(popover.is_visible(), Ordering::Relaxed);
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
                            if !popover.is_visible() {
                                popover.show();
                                flags.popover_visible.store(true, Ordering::Relaxed);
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

                        // Handle enrollment capture samples
                        if let Some(emb) = enroll_embedding {
                            if enrollment.is_some() {
                                popover_needs_repaint = true;
                            }
                            if process_enrollment_sample(
                                &mut enrolled_faces,
                                &mut enrollment,
                                emb,
                            ) {
                                save_enrolled_faces(&enrolled_faces);
                                flags.enrolling.store(false, Ordering::Relaxed);
                                mismatch_streak = 0;
                                last_secondary_unauthorized = false;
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

                            let primary_idx = faces
                                .iter()
                                .enumerate()
                                .max_by(|(_, a), (_, b)| a.sample.area.total_cmp(&b.sample.area))
                                .map(|(i, _)| i);

                            if auth_active {
                                if faces.is_empty() {
                                    auth_tags.clear();
                                    mismatch_streak = 0;
                                    last_secondary_unauthorized = false;
                                    flags.mismatch_active.store(false, Ordering::Relaxed);
                                    engine.set_unauthorized_primary(false);
                                } else {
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
                                            match auth_tags.get(pidx) {
                                                Some(FaceAuthTag::Authorized { .. }) => {
                                                    mismatch_streak = 0;
                                                    flags
                                                        .mismatch_active
                                                        .store(false, Ordering::Relaxed);
                                                }
                                                Some(FaceAuthTag::Unknown { .. }) => {
                                                    mismatch_streak =
                                                        mismatch_streak.saturating_add(1);
                                                    flags
                                                        .mismatch_active
                                                        .store(true, Ordering::Relaxed);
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
                                    engine.set_unauthorized_primary(
                                        mismatch_streak >= MISMATCH_LOCK_STRIKES,
                                    );
                                }
                            } else {
                                auth_tags.clear();
                                mismatch_streak = 0;
                                last_secondary_unauthorized = false;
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
                                && current_faces.len() == 1
                                && deviation <= settings.comfort_zone * 0.5
                                && mismatch_streak == 0
                                && enrollment.is_none();
                            camera.set_fast_tracking(!current_faces.is_empty() && !resting);

                            if let Some(file) = log_file.as_mut() {
                                write_log_line(file, time_secs, &output, &current_faces);
                            }

                            overlay.set_target(output.level, output.reason, output.sweep_toward);
                        }
                    }
                }
            }

            if !overlay.is_clear() {
                overlay.tick();
            }

            if popover.is_visible() {
                let has_input = popover.has_pending_input();
                let due = last_popover_render.elapsed() >= POPOVER_FRAME_INTERVAL;
                if has_input || (popover_needs_repaint && due) || due {
                    let enroll_progress = match &enrollment {
                        Some(col) => EnrollmentProgress {
                            active: true,
                            label: col.label.clone(),
                            collected: col.samples.len(),
                            target: ENROLL_TARGET_SAMPLES,
                        },
                        None => EnrollmentProgress::default(),
                    };
                    let auth_locked = settings.authorized_faces_only
                        && !enrolled_faces.is_empty()
                        && mismatch_streak >= MISMATCH_LOCK_STRIKES;

                    let pa = popover.render(
                        &mut settings,
                        &current_output,
                        &current_faces,
                        &auth_tags,
                        &mut enrolled_faces,
                        &enroll_progress,
                        &camera_status,
                        auth_locked,
                    );
                    last_popover_render = Instant::now();
                    popover_needs_repaint = false;
                    flags.popover_visible.store(popover.is_visible(), Ordering::Relaxed);

                    if pa.multi_monitor_changed {
                        overlay.set_multi_monitor(settings.multi_monitor);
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
                        } else {
                            flags.auth_enabled.store(true, Ordering::Relaxed);
                            flags.force_embed.store(true, Ordering::Relaxed);
                        }
                    }
                    if pa.start_enrollment {
                        start_enrollment(&enrolled_faces, &mut enrollment, &flags);
                    }
                    if pa.cancel_enrollment {
                        enrollment = None;
                        flags.enrolling.store(false, Ordering::Relaxed);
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
                        apply_active_state(
                            &settings,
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
                flags.popover_visible.store(false, Ordering::Relaxed);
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

fn should_revert_empty_auth(
    settings: &Settings,
    enrolled_faces: &[EnrolledFace],
    enrollment: &Option<EnrollmentCollector>,
) -> bool {
    settings.authorized_faces_only && enrolled_faces.is_empty() && enrollment.is_none()
}

fn process_enrollment_sample(
    enrolled_faces: &mut Vec<EnrolledFace>,
    enrollment: &mut Option<EnrollmentCollector>,
    emb: Vec<f32>,
) -> bool {
    let Some(col) = enrollment.as_mut() else {
        return false;
    };
    col.samples.push(emb);
    if col.samples.len() < ENROLL_TARGET_SAMPLES {
        return false;
    }
    let dim = col.samples[0].len();
    let mut avg = vec![0.0f32; dim];
    for s in &col.samples {
        for (a, &b) in avg.iter_mut().zip(s.iter()) {
            *a += b;
        }
    }
    let n = col.samples.len() as f32;
    for v in &mut avg {
        *v /= n;
    }
    l2_normalize(&mut avg);
    enrolled_faces.push(EnrolledFace {
        id: next_face_id(enrolled_faces),
        label: col.label.clone(),
        embedding: avg,
    });
    *enrollment = None;
    true
}

fn start_enrollment(
    enrolled_faces: &[EnrolledFace],
    enrollment: &mut Option<EnrollmentCollector>,
    flags: &WorkerFlags,
) {
    let label = next_face_label(enrolled_faces);
    *enrollment = Some(EnrollmentCollector {
        label,
        samples: Vec::with_capacity(ENROLL_TARGET_SAMPLES),
    });
    flags.enrolling.store(true, Ordering::Relaxed);
    flags.fast_tracking.store(true, Ordering::Relaxed);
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
    engine.config = settings.engine_config();
    overlay.max_radius = settings.blur_strength;
    flags.auth_enabled.store(
        settings.authorized_faces_only && !enrolled_faces.is_empty(),
        Ordering::Relaxed,
    );
    flags
        .check_intruder_auth
        .store(settings.intruder_enabled, Ordering::Relaxed);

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
        auth_tags.clear();
        *mismatch_streak = 0;
        *last_secondary_unauthorized = false;
        flags.mismatch_active.store(false, Ordering::Relaxed);
        *engine = ShieldEngine::new(settings.engine_config(), settings.saved_head_pose());
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_detector_worker(
    cam_rx: Receiver<CameraEvent>,
    fast_tracking: Arc<AtomicBool>,
    popover_visible: Arc<AtomicBool>,
    auth_enabled: Arc<AtomicBool>,
    enrolling: Arc<AtomicBool>,
    force_embed: Arc<AtomicBool>,
    mismatch_active: Arc<AtomicBool>,
    check_intruder_auth: Arc<AtomicBool>,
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

            let mut prev_face_count = 0usize;
            let mut prev_primary_box: Option<[f32; 4]> = None;
            let mut last_embed_time = -10.0f64;
            let mut last_enroll_time = -10.0f64;

            while let Ok(evt) = cam_rx.recv() {
                match evt {
                    CameraEvent::Status(st) => {
                        let _ = tx.send(WorkerMsg::CameraStatus(st));
                    }
                    CameraEvent::Frame(frame) => {
                        let is_enrolling = enrolling.load(Ordering::Relaxed);
                        let resting = !is_enrolling && !fast_tracking.load(Ordering::Relaxed);
                        let faces = if let Some(det) = detector.as_mut() {
                            det.detect(&frame.rgb, frame.width, frame.height, resting)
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
                            let cur_box = primary_idx.map(|i| faces[i].box_norm);
                            let box_shifted = match (prev_primary_box, cur_box) {
                                (Some(a), Some(b)) => {
                                    let cx_a = a[0] + a[2] * 0.5;
                                    let cy_a = a[1] + a[3] * 0.5;
                                    let cx_b = b[0] + b[2] * 0.5;
                                    let cy_b = b[1] + b[3] * 0.5;
                                    (cx_a - cx_b).abs() > 0.08
                                        || (cy_a - cy_b).abs() > 0.08
                                        || (a[2] - b[2]).abs() > 0.06
                                }
                                _ => true,
                            };

                            let interval = if mismatch_active.load(Ordering::Relaxed) {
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
                                    for (i, face) in faces.iter().enumerate() {
                                        if Some(i) == primary_idx || check_all {
                                            embeddings[i] = det
                                                .embed_face(
                                                    &frame.rgb,
                                                    frame.width,
                                                    frame.height,
                                                    &face.kps_norm,
                                                )
                                                .ok();
                                        }
                                    }
                                }
                            }
                            prev_primary_box = cur_box;
                        } else {
                            prev_primary_box = None;
                        }
                        prev_face_count = faces.len();

                        let send_rgb = if popover_visible.load(Ordering::Relaxed) {
                            Some(frame.rgb)
                        } else {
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

        for _ in 0..(ENROLL_TARGET_SAMPLES - 1) {
            let mut sample = vec![0.0f32; 128];
            sample[0] = 1.0;
            assert!(!process_enrollment_sample(&mut enrolled_faces, &mut enrollment, sample));
            assert!(!should_revert_empty_auth(&settings, &enrolled_faces, &enrollment));
        }

        let mut last_sample = vec![0.0f32; 128];
        last_sample[0] = 1.0;
        assert!(process_enrollment_sample(&mut enrolled_faces, &mut enrollment, last_sample));
        assert!(enrollment.is_none());
        assert_eq!(enrolled_faces.len(), 1);
        assert_eq!(enrolled_faces[0].label, "Face 1");
        assert!(!should_revert_empty_auth(&settings, &enrolled_faces, &enrollment));
        assert!(settings.authorized_faces_only);
    }
}
