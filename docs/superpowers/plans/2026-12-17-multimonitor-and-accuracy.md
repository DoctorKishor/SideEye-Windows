# Multi-Monitor Focus & Accuracy/Resource Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Eliminate hand/head-turn false intruder detections, eliminate wasted AI/camera work when detection toggles are disabled, widen Comfort Zone to `60°`, and project Approach 1's progressive directional blur across all connected Windows monitors as one continuous virtual desktop focus space.

**Architecture:** `sideeye-core` gains `DesktopLayout` directional angle scaling, `ShieldEngine` calibration gating when `!look_away_enabled`, and global-to-local per-monitor mask clipping helpers. `sideeye-win` upgrades YuNet plausibility + `IoM` NMS in `detector.rs`, adds 3-tier camera cadence + trigger-aware camera shutdown in `camera.rs`/`app.rs`, projects per-monitor blur masks with per-monitor GPU/DXGI idle culling in `overlay/mod.rs`/`renderer.rs`, and widens the Comfort Zone slider in `popover.rs`.

**Tech Stack:** Rust (`sideeye-core`, `sideeye-win`), `ort` (YuNet + WHENet + MobileFaceNet), Win32 `EnumDisplayMonitors` / Media Foundation / Direct3D 11 / DirectComposition.

**Spec:** [`docs/superpowers/specs/2026-12-17-multimonitor-and-accuracy-design.md`](../specs/2026-12-17-multimonitor-and-accuracy-design.md)

## Global Constraints

- Follow strict TDD (`test-driven-development`): write failing test -> verify RED -> implement minimal fix -> verify GREEN -> commit per task.
- Keep `sideeye-core` 100% pure Rust with zero OS/Win32 dependencies.
- Keep `with_arena_allocator(false)` and `with_memory_pattern(false)` on all ONNX sessions.
- With single monitor or `multi_monitor == false`, blur geometry and thresholds must remain backward-compatible with existing tests.
- Keep `cargo test --workspace` green with zero warnings.

## Review Focus

- Inverted/upside-down landmarks or narrow tall skin crops (arms/hands) must be rejected by `is_plausible_face_px` without false negatives on `±45°` tilted faces.
- Nested multi-stride YuNet boxes on a turned head (`IoM > 0.45`) must collapse to 1 face, while two side-by-side non-overlapping faces remain 2 faces.
- When `look_away_enabled == false`, `ShieldEngine::process` must return `calibrating == false` and `reason != LookingAway`, and `FaceDetector` must never invoke `whenet` on the primary face.
- On `[Left] [Main] [Right]` monitors when turning right toward `[Right]`, blur must cover `[Left]` first while `[Right]` stays clear (`max_corner_mask < 0.004`, overlay hidden); on vertical `[Above]/[Below]`, `+y up` Win32 coordinate conversion must not invert top vs bottom!
- When all 4 triggers (`look_away`, `absent`, `intruder`, `authorized_faces_only`) are OFF and the settings window closes, camera capture must stop (`!camera.is_running()`).

---

### Task 1: Tighten YuNet Face Plausibility, Secondary Confidence & Anti-Duplicate NMS (`detector.rs`)

**Files:**
- Modify: `crates/sideeye-win/src/detector.rs:10-327,688-790,912-1101`

**Interfaces:**
- Produces:
  - `pub const MIN_CONFIDENCE: f32 = 0.62;`
  - `pub const SECONDARY_MIN_CONFIDENCE: f32 = 0.70;`
  - `pub fn is_plausible_face_px(x1: f32, y1: f32, x2: f32, y2: f32, kps: &[[f32; 2]; 5]) -> bool`
  - Updated `nms_into`: suppresses if `iou > 0.30 || iom > 0.45 || center_close`.
  - Updated `detect_with_options(..., look_away_enabled: bool)`: skips primary `whenet` if `!look_away_enabled`, and filters secondary detections with `score >= SECONDARY_MIN_CONFIDENCE`.

- [ ] **Step 1: Write failing tests in `crates/sideeye-win/src/detector.rs`**
  - `plausible_face_rejects_hands_inverted_kps_and_extreme_aspect_ratios`: verifies extreme aspect (`0.3` / `2.4`), collapsed `eye_dist`, upside-down mouth-above-eyes, and out-of-box keypoints return `false`, while upright and `35°`-tilted faces return `true`.
  - `nms_suppresses_nested_and_shifted_same_head_boxes`: verifies two nested stride boxes (`IoU ~0.24`, `IoM ~0.70`) and shifted cheek/face pair collapse to 1 detection, while two distinct side-by-side faces stay 2 detections.
- [ ] **Step 2: Run test to verify failure**
  - Run: `cargo test -p sideeye-win detector` -> Expected: FAIL (`is_plausible_face_px` not defined / nested boxes not suppressed).
- [ ] **Step 3: Implement `is_plausible_face_px`, `SECONDARY_MIN_CONFIDENCE`, enhanced `nms_into`, and `look_away_enabled` parameter on `detect_with_options`**
- [ ] **Step 4: Run test to verify pass & commit**
  - Run: `cargo test -p sideeye-win detector` -> Expected: PASS (0 warnings).
  - Commit: `fix(detector): reject non-face hands, raise secondary confidence, and merge nested head-turn boxes`.

---

### Task 2: Resource-Aware Gating in `sideeye-core`, `camera.rs` & `app.rs`

**Files:**
- Modify: `crates/sideeye-core/src/engine.rs:90-219`
- Modify: `crates/sideeye-win/src/settings.rs` (`Settings::needs_camera`)
- Modify: `crates/sideeye-win/src/camera.rs:21-85,155-220` (`CameraCadence::{Fast, Resting, Passive}`)
- Modify: `crates/sideeye-win/src/app.rs` (`WorkerFlags::look_away_enabled`, `should_camera_run`, `camera_cadence`, `apply_active_state`)

**Interfaces:**
- Consumes: `detector::FaceDetector::detect_with_options(..., look_away_enabled, ...)`
- Produces:
  - `Settings::needs_camera(&self, popover_visible: bool) -> bool`
  - `camera::CameraCadence::{Fast, Resting, Passive}` (`0.033s` / `0.125s` / `0.250s`)
  - `app::compute_camera_cadence(...) -> CameraCadence`

- [ ] **Step 1: Write failing tests in `engine_tests.rs`, `settings.rs`, `camera.rs` & `app.rs`**
  - `engine_tests.rs`: `disabled_look_away_skips_calibration_and_returns_not_calibrating` (with `center: None` and `look_away_enabled: false`, `process()` outputs `calibrating == false` and keeps `center.is_none()`).
  - `settings.rs`: `needs_camera_stops_when_all_triggers_off_and_popover_closed`.
  - `camera.rs` & `app.rs`: `passive_cadence_selected_when_look_away_off_and_idle` (asserts `CameraCadence::Passive` = `0.25s`, and `should_fast_track` ignores head turn deviation when `look_away_enabled == false`).
- [ ] **Step 2: Run tests to verify failure**
  - Run: `cargo test --workspace` -> Expected: FAIL.
- [ ] **Step 3: Implement `engine.rs` calibration skip, `Settings::needs_camera`, `CameraCadence`, `WorkerFlags::look_away_enabled`, and `app.rs` dynamic camera start/stop on popover open/close & toggle changes**
- [ ] **Step 4: Run tests to verify pass & commit**
  - Run: `cargo test --workspace` -> Expected: PASS.
  - Commit: `perf(core,win): skip 3D pose, fast polling, and camera capture when triggers are disabled`.

---

### Task 3: Virtual-Desktop Progressive Gaze Sweep & Monitor Mask Projection (`sideeye-core`)

**Files:**
- Modify: `crates/sideeye-core/src/types.rs` (`DesktopRect`, `MonitorSpan`, `ShieldConfig::monitor_span`)
- Modify: `crates/sideeye-core/src/engine.rs` (directional `full_angle` scaling using `config.monitor_span`)
- Modify: `crates/sideeye-core/src/shield_state.rs` (`front_mask_geometry_for_monitor`, `monitor_mask_bounds`)
- Modify: `crates/sideeye-core/src/lib.rs` (re-exports)
- Test: `crates/sideeye-core/tests/engine_tests.rs`, `crates/sideeye-core/tests/shield_state_tests.rs`

**Interfaces:**
- Produces:
  - `pub struct DesktopRect { pub left: f64, pub top: f64, pub right: f64, pub bottom: f64 }` (Win32 screen pixels, `+y` down)
  - `pub struct MonitorSpan { pub extra_left: f64, pub extra_right: f64, pub extra_above: f64, pub extra_below: f64 }` (`from_desktop(union, primary)`)
  - `pub fn ShieldState::front_mask_geometry_for_monitor(&self, union: DesktopRect, monitor: DesktopRect, primary_w: f64, primary_h: f64) -> FrontMaskGeometry`
  - `pub fn ShieldState::monitor_mask_range(&self, geom: FrontMaskGeometry, mon_w: f64, mon_h: f64) -> (f64, f64, f64)` -> `(min_mask, max_mask, center_mask)` in `[0.0, 1.0]` using `smootherstep`.

- [ ] **Step 1: Write failing tests in `engine_tests.rs` & `shield_state_tests.rs`**
  - `triple_horizontal_monitor_right_turn_blurs_left_edge_while_right_monitor_stays_clear`: models `[Left -1920..0][Main 0..1920][Right 1920..3840]`; turns right by `35°`; asserts `Right` monitor `max_mask < 0.004`, `Left` monitor `max_mask > 0.50` (with leftmost pixels blurred first), and turning right `75°` blurs `Right` monitor too.
  - `vertical_above_monitor_upward_look_blurs_below_edge_only`: models `[Above y:-1080..0]` over `[Main y:0..1080]`; verifies `+y up` Win32 conversion blurs bottom of `Main` when looking up into `Above` while `Above` remains clear (`max_mask < 0.004`).
- [ ] **Step 2: Run test to verify failure**
  - Run: `cargo test -p sideeye-core` -> Expected: FAIL.
- [ ] **Step 3: Implement `DesktopRect`, `MonitorSpan`, directional span scaling in `ShieldEngine::track`, and `front_mask_geometry_for_monitor` / `monitor_mask_range` in `ShieldState`**
- [ ] **Step 4: Run test to verify pass & commit**
  - Run: `cargo test -p sideeye-core` -> Expected: PASS.
  - Commit: `feat(core): support virtual-desktop progressive directional blur across multi-monitor layouts`.

---

### Task 4: Wire Multi-Monitor Virtual Layout, Per-Monitor Culling & 60° Comfort Zone (`sideeye-win`)

**Files:**
- Modify: `crates/sideeye-win/src/overlay/mod.rs` (store `MonitorInfo.rect`, compute `DesktopRect` union + `MonitorSpan`, compute per-monitor `FrontMaskGeometry` & `(min_mask, max_mask, center_mask)`, hide/pause DXGI on monitors where `max_mask < 0.004`, pass custom `FrontMaskGeometry` + `badge_alpha` to `OverlayRenderer::render_with_mask`)
- Modify: `crates/sideeye-win/src/overlay/renderer.rs` (accept pre-projected `FrontMaskGeometry` and `center_mask` for badge visibility)
- Modify: `crates/sideeye-win/src/app.rs` (sync `overlay.monitor_span()` into `engine.config.monitor_span` on startup, `WM_DISPLAYCHANGE`, and `multi_monitor` toggle; apply `should_camera_run`)
- Modify: `crates/sideeye-win/src/ui/popover.rs:790-805` (widen `Comfort zone` slider range to `5.0..=60.0`)

- [ ] **Step 1: Write failing tests in `overlay/mod.rs` and `ui/popover.rs`**
  - `overlay::tests::computes_monitor_span_from_win32_rects`: asserts `[Left][Main][Right]` yields `extra_left = 1.0, extra_right = 1.0, extra_above = 0.0, extra_below = 0.0` and L-shaped vertical layout matches expectations.
  - `popover::tests::comfort_zone_slider_accepts_up_to_60_degrees`.
- [ ] **Step 2: Run test to verify failure**
  - Run: `cargo test -p sideeye-win` -> Expected: FAIL.
- [ ] **Step 3: Implement multi-monitor `DesktopRect` projection, per-monitor DXGI/window idle culling, `WM_DISPLAYCHANGE` sync in `app.rs`, and `5.0..=60.0` slider in `popover.rs`**
- [ ] **Step 4: Run full workspace tests, build `sideeye-win` then `sideeye-setup`, and commit**
  - Run: `cargo test --workspace` -> Expected: PASS (0 warnings).
  - Run: `cargo build --release -p sideeye-win; cargo build --release -p sideeye-setup` -> Expected: both binaries compile cleanly.
  - Commit each logical piece cleanly or Task 4 commit: `feat(win): project progressive multi-monitor gaze sweep and widen comfort zone to 60 deg`.
