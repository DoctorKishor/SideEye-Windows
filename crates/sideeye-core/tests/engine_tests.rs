use sideeye_core::{FaceSample, HeadPose, ShieldConfig, ShieldEngine, ShieldOutput, ShieldReason};

const FPS: f64 = 15.0;

fn run(
    engine: &mut ShieldEngine,
    clock: &mut f64,
    faces: &[FaceSample],
    seconds: f64,
) -> ShieldOutput {
    let mut out = engine.process(faces, *clock);
    let frames = (seconds * FPS).round() as usize;
    for _ in 0..frames {
        *clock += 1.0 / FPS;
        out = engine.process(faces, *clock);
    }
    out
}

fn calibrated() -> ShieldEngine {
    ShieldEngine::new(ShieldConfig::default(), Some(HeadPose::new(0.0, 0.0)))
}

fn me(yaw: f64, pitch: f64) -> FaceSample {
    FaceSample::new(yaw, pitch, 0.12)
}

// --- LookAway ---

#[test]
fn facing_screen_is_clear() {
    let mut e = calibrated();
    let mut t = 0.0;
    let out = run(&mut e, &mut t, &[me(0.0, 0.0)], 1.0);
    assert_eq!(out.level, 0.0);
    assert_eq!(out.reason, ShieldReason::None);
}

#[test]
fn inside_comfort_zone_is_clear() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    let out = run(&mut e, &mut t, &[me(12.0, 0.0)], 1.0);
    assert_eq!(out.level, 0.0);
}

#[test]
fn past_full_angle_is_fully_shielded() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    let out = run(&mut e, &mut t, &[me(-40.0, 0.0)], 1.0);
    assert_eq!(out.level, 1.0);
    assert_eq!(out.reason, ShieldReason::LookingAway);
}

#[test]
fn ramp_is_progressive() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    // Default comfort 15°, full 30°, hysteresis 2° -> active ramp spans 13..30.
    let out = run(&mut e, &mut t, &[me(21.5, 0.0)], 2.0);
    assert!((out.level - 0.5).abs() < 0.02, "expected ~0.5, got {}", out.level);
}

#[test]
fn hysteresis_holds_just_inside_comfort_zone() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    run(&mut e, &mut t, &[me(25.0, 0.0)], 1.0);
    let held = run(&mut e, &mut t, &[me(14.0, 0.0)], 2.0);
    assert!(held.level > 0.0);
    let cleared = run(&mut e, &mut t, &[me(10.0, 0.0)], 2.0);
    assert_eq!(cleared.level, 0.0);
    // Having cleared, 14° is inside the comfort zone again.
    let again = run(&mut e, &mut t, &[me(14.0, 0.0)], 2.0);
    assert_eq!(again.level, 0.0);
}

#[test]
fn single_frame_spike_does_not_fully_shield() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    t += 1.0 / FPS;
    let spike = e.process(&[me(60.0, 0.0)], t);
    assert!(spike.level < 1.0);
}

#[test]
fn pitch_counts_more_than_yaw() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    let glance = run(&mut e, &mut t, &[me(0.0, 10.0)], 1.0);
    assert_eq!(glance.level, 0.0); // 10° * 1.3 = 13° < 15°
    let chin_to_chest = run(&mut e, &mut t, &[me(0.0, 35.0)], 1.0);
    assert_eq!(chin_to_chest.level, 1.0);
}

#[test]
fn tilting_toward_a_shoulder_is_not_looking_away() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    let tilted = FaceSample::new(-28.0, 0.0, 0.12).with_roll(24.0);
    let out = run(&mut e, &mut t, &[tilted], 1.0);
    assert_eq!(out.level, 0.0);
}

#[test]
fn a_real_turn_with_incidental_roll_still_shields() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    let turned = FaceSample::new(-50.0, 0.0, 0.12).with_roll(8.0);
    let out = run(&mut e, &mut t, &[turned], 1.0);
    assert_eq!(out.level, 1.0);
}

#[test]
fn recenter_adopts_current_pose() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    let before = run(&mut e, &mut t, &[me(35.0, 0.0)], 1.0);
    assert_eq!(before.level, 1.0);
    e.recenter();
    let after = run(&mut e, &mut t, &[me(35.0, 0.0)], 0.5);
    assert_eq!(after.level, 0.0);
    let back = run(&mut e, &mut t, &[me(0.0, 0.0)], 1.0);
    assert_eq!(back.level, 1.0);
}

#[test]
fn disabled_trigger_never_shields() {
    let mut e = calibrated();
    let mut t = 0.0;
    e.config.look_away_enabled = false;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    let out = run(&mut e, &mut t, &[me(50.0, 0.0)], 1.0);
    assert_eq!(out.level, 0.0);
}

// --- Absence ---

#[test]
fn leaving_shields_after_delay() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    let grace = run(&mut e, &mut t, &[], 0.2);
    assert_eq!(grace.level, 0.0);
    let gone = run(&mut e, &mut t, &[], 0.5);
    assert_eq!(gone.level, 1.0);
    assert_eq!(gone.reason, ShieldReason::Absent);
}

#[test]
fn grace_window_holds_look_away_level() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    run(&mut e, &mut t, &[me(40.0, 0.0)], 1.0);
    t += 1.0 / FPS;
    let lost = e.process(&[], t);
    assert_eq!(lost.level, 1.0);
}

#[test]
fn returning_clears_immediately() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    run(&mut e, &mut t, &[], 3.0);
    let back = run(&mut e, &mut t, &[me(0.0, 0.0)], 0.2);
    assert_eq!(back.level, 0.0);
}

#[test]
fn no_face_at_launch_shields() {
    let mut e = calibrated();
    let mut t = 0.0;
    let out = run(&mut e, &mut t, &[], 1.0);
    assert_eq!(out.level, 1.0);
    assert_eq!(out.reason, ShieldReason::Absent);
}

#[test]
fn disabled_absence_stays_clear() {
    let mut e = calibrated();
    let mut t = 0.0;
    e.config.absent_enabled = false;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    let out = run(&mut e, &mut t, &[], 3.0);
    assert_eq!(out.level, 0.0);
}

// --- Intruder ---

fn lurker() -> FaceSample {
    FaceSample::new(5.0, 0.0, 0.02)
}

#[test]
fn second_face_shields_after_confirmation() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    t += 1.0 / FPS;
    let first_frame = e.process(&[me(0.0, 0.0), lurker()], t);
    assert_eq!(first_frame.level, 0.0);
    let confirmed = run(&mut e, &mut t, &[me(0.0, 0.0), lurker()], 0.4);
    assert_eq!(confirmed.level, 1.0);
    assert_eq!(confirmed.reason, ShieldReason::Intruder);
}

#[test]
fn shield_holds_after_intruder_leaves() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0), lurker()], 1.0);
    let just_left = run(&mut e, &mut t, &[me(0.0, 0.0)], 1.0);
    assert_eq!(just_left.level, 1.0);
    let later = run(&mut e, &mut t, &[me(0.0, 0.0)], 1.0);
    assert_eq!(later.level, 0.0);
}

#[test]
fn tiny_background_face_is_ignored() {
    let mut e = calibrated();
    let mut t = 0.0;
    let poster = FaceSample::new(0.0, 0.0, 0.0005);
    let out = run(&mut e, &mut t, &[me(0.0, 0.0), poster], 2.0);
    assert_eq!(out.level, 0.0);
}

#[test]
fn passerby_looking_sideways_or_down_is_ignored() {
    let mut e = calibrated();
    e.config.intruder_min_area = 0.018;
    e.config.intruder_max_gaze_deg = 32.0;
    e.config.intruder_confirm = 0.8;
    let mut t = 0.0;

    // Close person walking past sideways (yaw = 48°) should be ignored.
    let walking_past = FaceSample::new(48.0, 4.0, 0.03);
    let out_yaw = run(&mut e, &mut t, &[me(0.0, 0.0), walking_past], 1.5);
    assert_eq!(out_yaw.level, 0.0);

    // Close person looking down at a phone (pitch = 40°) should be ignored.
    let phone_gaze = FaceSample::new(5.0, 40.0, 0.03);
    let out_pitch = run(&mut e, &mut t, &[me(0.0, 0.0), phone_gaze], 1.5);
    assert_eq!(out_pitch.level, 0.0);

    // Brief shoulder surfer shorter than dwell delay (0.8s) stays clear.
    let surfer = FaceSample::new(10.0, 5.0, 0.03);
    let brief = run(&mut e, &mut t, &[me(0.0, 0.0), surfer], 0.4);
    assert_eq!(brief.level, 0.0);

    // Sustained close gaze past dwell delay triggers Intruder.
    let confirmed = run(&mut e, &mut t, &[me(0.0, 0.0), surfer], 0.6);
    assert_eq!(confirmed.reason, ShieldReason::Intruder);
    assert_eq!(confirmed.level, 1.0);
}

#[test]
fn intruder_outranks_looking_away() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);
    let out = run(&mut e, &mut t, &[me(40.0, 0.0), lurker()], 1.0);
    assert_eq!(out.reason, ShieldReason::Intruder);
}

#[test]
fn primary_is_largest_face_regardless_of_order() {
    let mut e = calibrated();
    let mut t = 0.0;
    e.config.intruder_enabled = false;
    let far_turned = FaceSample::new(50.0, 0.0, 0.02);
    let out = run(&mut e, &mut t, &[far_turned, me(0.0, 0.0)], 1.0);
    assert_eq!(out.level, 0.0);
    assert_eq!(out.face_count, 2);
}

#[test]
fn disabled_intruder_stays_clear() {
    let mut e = calibrated();
    let mut t = 0.0;
    e.config.intruder_enabled = false;
    let out = run(&mut e, &mut t, &[me(0.0, 0.0), lurker()], 2.0);
    assert_eq!(out.level, 0.0);
}

// --- Calibration ---

#[test]
fn bad_first_frames_do_not_become_center() {
    let mut e = ShieldEngine::default();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(37.0, 20.0)], 0.3);
    let settled = run(&mut e, &mut t, &[me(3.0, 18.0)], 2.5);
    assert_eq!(settled.level, 0.0);
    assert!(!settled.calibrating);
    let center = e.center.expect("center should be calibrated");
    assert!((center.yaw - 3.0).abs() < 1.0);
    assert!((center.pitch - 18.0).abs() < 1.0);
}

#[test]
fn never_shields_for_looking_away_while_calibrating() {
    let mut e = ShieldEngine::default();
    let mut t = 0.0;
    let out = run(&mut e, &mut t, &[me(37.0, 0.0)], 0.5);
    assert_eq!(out.level, 0.0);
    assert!(out.calibrating);
}

#[test]
fn steady_off_axis_pose_is_not_adopted() {
    let mut e = ShieldEngine::default();
    let mut t = 0.0;
    let out = run(&mut e, &mut t, &[me(45.0, 0.0)], 3.0);
    assert!(e.center.is_none());
    assert!(out.calibrating);
}

#[test]
fn moving_head_is_not_adopted() {
    let mut e = ShieldEngine::default();
    let mut t = 0.0;
    for i in 0..45 {
        t += 1.0 / FPS;
        let yaw = if i % 2 == 0 { -15.0 } else { 15.0 };
        let _ = e.process(&[me(yaw, 0.0)], t);
    }
    assert!(e.center.is_none());
}

#[test]
fn absence_still_shields_while_uncalibrated() {
    let mut e = ShieldEngine::default();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.3);
    let out = run(&mut e, &mut t, &[], 1.0);
    assert_eq!(out.reason, ShieldReason::Absent);
}

#[test]
fn recenter_overrides_auto_calibration() {
    let mut e = ShieldEngine::default();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(45.0, 0.0)], 1.0);
    e.recenter();
    let out = run(&mut e, &mut t, &[me(45.0, 0.0)], 0.5);
    assert!(!out.calibrating);
    assert_eq!(out.level, 0.0);
}

// --- Sweep ---

#[test]
fn turning_left_keeps_the_left_side_readable() {
    let mut e = calibrated();
    let mut t = 0.0;
    let out = run(&mut e, &mut t, &[me(ShieldEngine::LEFT_TURN_YAW_SIGN * 22.0, 0.0)], 1.0);
    assert!(out.level > 0.0 && out.level < 1.0);
    let toward = out.sweep_toward.expect("expected sweep_toward");
    assert!(toward.dx < -0.99);
    assert!(toward.dy.abs() < 0.01);
}

#[test]
fn turning_right_keeps_the_right_side_readable() {
    let mut e = calibrated();
    let mut t = 0.0;
    let out = run(&mut e, &mut t, &[me(ShieldEngine::LEFT_TURN_YAW_SIGN * -22.0, 0.0)], 1.0);
    let toward = out.sweep_toward.expect("expected sweep_toward");
    assert!(toward.dx > 0.99);
}

#[test]
fn looking_down_keeps_the_bottom_readable() {
    let mut e = calibrated();
    let mut t = 0.0;
    let out = run(&mut e, &mut t, &[me(0.0, ShieldEngine::DOWN_TILT_PITCH_SIGN * 25.0)], 1.0);
    assert!(out.level > 0.0);
    let toward = out.sweep_toward.expect("expected sweep_toward");
    assert!(toward.dy < -0.99);
    assert!(toward.dx.abs() < 0.01);
}

#[test]
fn looking_up_keeps_the_top_readable() {
    let mut e = calibrated();
    let mut t = 0.0;
    let out = run(&mut e, &mut t, &[me(0.0, ShieldEngine::DOWN_TILT_PITCH_SIGN * -25.0)], 1.0);
    let toward = out.sweep_toward.expect("expected sweep_toward");
    assert!(toward.dy > 0.99);
}

#[test]
fn diagonal_glance_sweeps_diagonally() {
    let mut e = calibrated();
    let mut t = 0.0;
    let out = run(
        &mut e,
        &mut t,
        &[me(
            ShieldEngine::LEFT_TURN_YAW_SIGN * 30.0,
            ShieldEngine::DOWN_TILT_PITCH_SIGN * 25.0,
        )],
        1.0,
    );
    let toward = out.sweep_toward.expect("expected sweep_toward");
    assert!(toward.dx < -0.3 && toward.dy < -0.3);
    assert!((toward.dx * toward.dx + toward.dy * toward.dy - 1.0).abs() < 1e-9);
}

#[test]
fn small_off_axis_wobble_does_not_tilt_the_sweep() {
    let mut e = calibrated();
    let mut t = 0.0;
    let out = run(&mut e, &mut t, &[me(ShieldEngine::LEFT_TURN_YAW_SIGN * 25.0, 5.0)], 1.0);
    let toward = out.sweep_toward.expect("expected sweep_toward");
    assert_eq!(toward.dy, 0.0);
}

#[test]
fn clear_screen_has_no_sweep() {
    let mut e = calibrated();
    let mut t = 0.0;
    let out = run(&mut e, &mut t, &[me(5.0, 0.0)], 1.0);
    assert!(out.sweep_toward.is_none());
}

#[test]
fn intruder_and_absence_blur_uniformly() {
    let mut e = calibrated();
    let mut t = 0.0;
    let lurker = FaceSample::new(0.0, 0.0, 0.02);
    let intruder = run(&mut e, &mut t, &[me(22.0, 0.0), lurker], 1.0);
    assert!(intruder.sweep_toward.is_none());
    let gone = run(&mut e, &mut t, &[], 3.0);
    assert!(gone.sweep_toward.is_none());
}

#[test]
fn losing_the_face_mid_turn_keeps_the_sweep() {
    let mut e = calibrated();
    let mut t = 0.0;
    let turned = run(&mut e, &mut t, &[me(22.0, 0.0)], 1.0);
    t += 1.0 / FPS;
    let lost = e.process(&[], t);
    assert_eq!(lost.level, turned.level);
    assert_eq!(lost.sweep_toward, turned.sweep_toward);
    assert!(lost.sweep_toward.is_some());
}

#[test]
fn disabled_sweep_blurs_uniformly() {
    let mut e = calibrated();
    let mut t = 0.0;
    e.config.directional_enabled = false;
    let out = run(&mut e, &mut t, &[me(22.0, 0.0)], 1.0);
    assert!(out.level > 0.0);
    assert!(out.sweep_toward.is_none());
}

// --- Smoothing ---

#[test]
fn tracking_jitter_barely_moves_the_blur() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(22.0, 0.0)], 1.0);
    let mut levels = Vec::new();
    for i in 0..30 {
        t += 1.0 / FPS;
        let yaw = if i % 2 == 0 { 20.0 } else { 24.0 };
        levels.push(e.process(&[me(yaw, 0.0)], t).level);
    }
    let max = levels.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min = levels.iter().copied().fold(f64::INFINITY, f64::min);
    assert!(max - min < 0.08, "expected jitter span < 0.08, got {}", max - min);
}

#[test]
fn a_real_turn_is_followed_quickly() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 1.0);
    let out = run(&mut e, &mut t, &[me(45.0, 0.0)], 0.35);
    assert_eq!(out.level, 1.0);
}

// --- Drift ---

#[test]
fn center_follows_slow_posture_change() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(9.0, 8.0)], 300.0);
    let center = e.center.expect("expected calibrated center");
    assert!((center.yaw - 9.0).abs() < 1.0);
    assert!((center.pitch - 8.0).abs() < 1.0);
}

#[test]
fn a_glance_barely_moves_the_center() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(12.0, 0.0)], 3.0);
    let center = e.center.expect("expected calibrated center");
    assert!(center.yaw.abs() < 1.0);
}

#[test]
fn looking_away_never_drags_the_center() {
    let mut e = calibrated();
    let mut t = 0.0;
    let out = run(&mut e, &mut t, &[me(40.0, 0.0)], 300.0);
    assert_eq!(e.center, Some(HeadPose::new(0.0, 0.0)));
    assert_eq!(out.level, 1.0);
}

// --- Review Focus Edge Cases ---

#[test]
fn non_monotonic_timestamp_does_not_panic_or_corrupt_filter() {
    let mut e = calibrated();
    let out1 = e.process(&[me(0.0, 0.0)], 10.0);
    let out2 = e.process(&[me(0.0, 0.0)], 9.5);
    assert_eq!(out1.level, 0.0);
    assert_eq!(out2.level, 0.0);
    assert!(!out2.yaw_offset.unwrap().is_nan());
}

#[test]
fn unauthorized_primary_shields_immediately_and_unlocks_on_clear() {
    let mut e = calibrated();
    let mut t = 0.0;
    run(&mut e, &mut t, &[me(0.0, 0.0)], 0.5);

    e.set_unauthorized_primary(true);
    t += 1.0 / FPS;
    let locked = e.process(&[me(0.0, 0.0)], t);
    assert_eq!(locked.level, 1.0);
    assert_eq!(locked.reason, ShieldReason::Intruder);
    assert!(locked.sweep_toward.is_none());

    e.set_unauthorized_primary(false);
    t += 1.0 / FPS;
    let unlocked = e.process(&[me(0.0, 0.0)], t);
    assert_eq!(unlocked.level, 0.0);
    assert_eq!(unlocked.reason, ShieldReason::None);
}

#[test]
fn clear_intruder_hold_drops_active_hold_immediately() {
    let mut e = calibrated();
    let mut t = 0.0;
    let locked = run(&mut e, &mut t, &[me(0.0, 0.0), lurker()], 0.5);
    assert_eq!(locked.reason, ShieldReason::Intruder);

    e.clear_intruder_hold();
    t += 1.0 / FPS;
    let cleared = e.process(&[me(0.0, 0.0)], t);
    assert_eq!(cleared.level, 0.0);
    assert_eq!(cleared.reason, ShieldReason::None);
}

#[test]
fn disabled_look_away_skips_calibration_and_returns_not_calibrating() {
    let mut cfg = ShieldConfig::default();
    cfg.look_away_enabled = false;
    let mut e = ShieldEngine::new(cfg, None);
    let mut t = 0.0;
    let out = run(&mut e, &mut t, &[me(2.0, 0.0)], 1.5);
    assert!(
        !out.calibrating,
        "engine must not report calibrating when look_away_enabled is false"
    );
    assert!(
        e.center.is_none(),
        "engine should skip calibration work when look_away_enabled is false"
    );
    assert_eq!(out.level, 0.0);
    assert_eq!(out.reason, ShieldReason::None);
}

#[test]
fn multi_monitor_span_scales_fade_toward_connected_displays() {
    let mut cfg = ShieldConfig::default();
    cfg.comfort_zone = 15.0;
    cfg.full_angle = 50.0;
    // [Left -1920..0] [Main 0..1920] [Right 1920..3840]
    let union = sideeye_core::DesktopRect::new(-1920.0, 0.0, 3840.0, 1080.0);
    let primary = sideeye_core::DesktopRect::new(0.0, 0.0, 1920.0, 1080.0);
    cfg.monitor_span = sideeye_core::MonitorSpan::from_desktop(union, primary);
    assert_eq!(cfg.monitor_span.extra_left, 1.0);
    assert_eq!(cfg.monitor_span.extra_right, 1.0);

    let mut single_cfg = ShieldConfig::default();
    single_cfg.comfort_zone = 15.0;
    single_cfg.full_angle = 50.0;

    let mut multi_e = ShieldEngine::new(cfg, Some(HeadPose::new(0.0, 0.0)));
    let mut single_e = ShieldEngine::new(single_cfg, Some(HeadPose::new(0.0, 0.0)));

    let mut t1 = 0.0;
    let mut t2 = 0.0;
    // Turning 35 deg right toward Right monitor: blur starts progressively (lower level than single monitor)
    let multi_out = run(&mut multi_e, &mut t1, &[me(-35.0, 0.0)], 0.5);
    let single_out = run(&mut single_e, &mut t2, &[me(-35.0, 0.0)], 0.5);
    assert!(multi_out.level > 0.0 && multi_out.level < single_out.level);
    assert_eq!(multi_out.reason, ShieldReason::LookingAway);
}
