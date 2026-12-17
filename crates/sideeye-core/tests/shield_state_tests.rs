use sideeye_core::{
    badge_visibility, smootherstep, smoothstep, ShieldReason, ShieldState, SweepDirection,
};

#[test]
fn smootherstep_endpoints_and_midpoint() {
    assert_eq!(smootherstep(-0.5), 0.0);
    assert_eq!(smootherstep(0.0), 0.0);
    assert!((smootherstep(0.5) - 0.5).abs() < 1e-12);
    assert_eq!(smootherstep(1.0), 1.0);
    assert_eq!(smootherstep(1.5), 1.0);
}

#[test]
fn smoothstep_and_badge_visibility_thresholds() {
    assert_eq!(smoothstep(0.5, 0.8, 0.98), 0.0);
    assert_eq!(badge_visibility(0.8), 0.0);
    let mid = badge_visibility(0.89);
    assert!((mid - 0.5).abs() < 1e-12);
    assert_eq!(badge_visibility(0.98), 1.0);
    assert_eq!(badge_visibility(1.0), 1.0);
}

#[test]
fn uniform_blur_eases_strength_at_full_coverage() {
    let mut s = ShieldState::new();
    s.set_target(1.0, ShieldReason::Absent, None);
    assert!(s.is_animating());
    assert_eq!(s.coverage(), 1.0);
    assert!(!s.is_sweeping());
    assert_eq!(s.reason(), ShieldReason::Absent);

    for _ in 0..30 {
        s.tick(1.0 / 60.0);
    }
    assert!((s.hiddenness() - 1.0).abs() < 1e-6);
    assert!(!s.is_animating());

    s.set_target(0.0, ShieldReason::None, None);
    for _ in 0..40 {
        s.tick(1.0 / 60.0);
    }
    assert_eq!(s.hiddenness(), 0.0);
    assert!(!s.is_animating());
}

#[test]
fn directional_sweep_reverses_by_pulling_back_when_mid_screen() {
    let mut s = ShieldState::new();
    let left = SweepDirection::new(-1.0, 0.0);
    let right = SweepDirection::new(1.0, 0.0);

    s.set_target(0.5, ShieldReason::LookingAway, Some(left));
    assert_eq!(s.strength(), 1.0);
    assert_eq!(s.toward(), left);
    for _ in 0..20 {
        s.tick(1.0 / 60.0);
    }
    assert!((s.coverage() - 0.5).abs() < 0.02);

    // Opposite direction while coverage < 0.98 should command target_coverage -> 0 first.
    s.set_target(0.6, ShieldReason::LookingAway, Some(right));
    let before = s.coverage();
    s.tick(1.0 / 60.0);
    assert!(s.coverage() < before);
}

#[test]
fn clear_resets_immediately() {
    let mut s = ShieldState::new();
    s.set_target(1.0, ShieldReason::Intruder, None);
    s.tick(0.05);
    assert!(s.hiddenness() > 0.0);
    s.clear();
    assert_eq!(s.hiddenness(), 0.0);
    assert!(!s.is_animating());
}

#[test]
fn front_mask_geometry_matches_reference_bounds() {
    let mut s = ShieldState::new();
    // Looking left: readable side is left (-1, 0), blur enters from right (+1, 0).
    s.set_target(0.0, ShieldReason::LookingAway, None);
    s.set_target(0.5, ShieldReason::LookingAway, Some(SweepDirection::new(-1.0, 0.0)));
    for _ in 0..30 {
        s.tick(1.0 / 60.0);
    }
    let g = s.front_mask_geometry(256.0, 144.0);
    // At coverage = 0.5 with horizontal away=(1,0), extent=128, band=0.45*256=115.2,
    // start = 128 - 0.5*(256 + 115.2) = -57.6, start_x = 128 - 57.6 = 70.4, end_x = 185.6.
    assert!((g.start_x - 70.4).abs() < 0.5);
    assert!((g.end_x - 185.6).abs() < 0.5);
    assert!((g.start_y - 72.0).abs() < 1e-6);
    assert!((g.end_y - 72.0).abs() < 1e-6);
}

#[test]
fn triple_horizontal_monitor_right_turn_blurs_left_edge_while_right_monitor_stays_clear() {
    let mut s = ShieldState::new();
    // Turning right -> readable side is right (+1, 0), blur enters from leftmost edge of Left monitor.
    s.set_target(0.0, ShieldReason::LookingAway, None);
    s.set_target(0.35, ShieldReason::LookingAway, Some(SweepDirection::new(1.0, 0.0)));
    for _ in 0..30 {
        s.tick(1.0 / 60.0);
    }

    let left_mon = sideeye_core::DesktopRect::new(-1920.0, 0.0, 0.0, 1080.0);
    let main_mon = sideeye_core::DesktopRect::new(0.0, 0.0, 1920.0, 1080.0);
    let right_mon = sideeye_core::DesktopRect::new(1920.0, 0.0, 3840.0, 1080.0);
    let union = sideeye_core::DesktopRect::new(-1920.0, 0.0, 3840.0, 1080.0);

    let g_left = s.front_mask_geometry_for_monitor(union, left_mon, main_mon.width(), main_mon.height());
    let (_, left_max, _) = s.monitor_mask_range(g_left, left_mon.width(), left_mon.height());

    let g_right = s.front_mask_geometry_for_monitor(union, right_mon, main_mon.width(), main_mon.height());
    let (_, right_max, _) = s.monitor_mask_range(g_right, right_mon.width(), right_mon.height());

    assert!(left_max > 0.5, "expected Left monitor leftmost edge to blur first, got {left_max}");
    assert!(right_max < 0.004, "expected Right monitor being viewed to remain clear, got {right_max}");
}

#[test]
fn vertical_above_monitor_upward_look_blurs_below_edge_only() {
    let mut s = ShieldState::new();
    // Looking up -> readable side is top (0, +1), blur enters from bottom of Main monitor.
    s.set_target(0.0, ShieldReason::LookingAway, None);
    s.set_target(0.30, ShieldReason::LookingAway, Some(SweepDirection::new(0.0, 1.0)));
    for _ in 0..30 {
        s.tick(1.0 / 60.0);
    }

    let above_mon = sideeye_core::DesktopRect::new(0.0, -1080.0, 1920.0, 0.0);
    let main_mon = sideeye_core::DesktopRect::new(0.0, 0.0, 1920.0, 1080.0);
    let union = sideeye_core::DesktopRect::new(0.0, -1080.0, 1920.0, 1080.0);

    let g_main = s.front_mask_geometry_for_monitor(union, main_mon, main_mon.width(), main_mon.height());
    let (_, main_max, _) = s.monitor_mask_range(g_main, main_mon.width(), main_mon.height());

    let g_above = s.front_mask_geometry_for_monitor(union, above_mon, main_mon.width(), main_mon.height());
    let (_, above_max, _) = s.monitor_mask_range(g_above, above_mon.width(), above_mon.height());

    assert!(main_max > 0.5, "expected bottom edge of Main monitor to blur first, got {main_max}");
    assert!(above_max < 0.004, "expected Above monitor being viewed to remain clear, got {above_max}");
}

#[test]
fn realtime_attack_reaches_majority_within_35ms() {
    let mut s = ShieldState::new();
    s.set_target(1.0, ShieldReason::LookingAway, Some(SweepDirection::new(-1.0, 0.0)));
    s.tick(1.0 / 60.0);
    s.tick(1.0 / 60.0);
    assert!(
        s.hiddenness() >= 0.85,
        "expected >= 0.85 coverage in 2 frames (~33ms), got {}",
        s.hiddenness()
    );
}
