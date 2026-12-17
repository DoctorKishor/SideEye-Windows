# Face ID Multi-Angle Enrollment, Keep Window Clear & Extreme-Turn Fixes Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Eliminate false intruder alerts on extreme head turns (via angle-aware auth gating, profile ghost-box merging, and an Apple Face ID-style 360° head-sweep enrollment UI) and add a strictly conditional toggle keeping the SideEye window unblurred and excluded from blur capture.

**Architecture:** `detector.rs` gains `force_primary_pose` support and profile-angle duplicate suppression; `settings.rs` adds `EnrolledFace::extra_embeddings` and `Settings::keep_window_clear`; `app.rs` hosts the Face ID 16-sector enrollment state machine and continuous-session angle-aware auth gate; `ui/popover.rs` renders the live Face ID ring + ghost arrow overlay on the camera preview plus the toggle; and `overlay/mod.rs` inserts overlays beneath the SideEye window only when `keep_window_clear` is active.

**Tech Stack:** Rust, `sideeye-win` (`egui` + D3D11 + Direct2D/DirectComposition + Win32 `SetWindowDisplayAffinity` / `SetWindowPos`), YuNet + WHENet + MobileFaceNet via `ort`.

**Spec:** `docs/superpowers/specs/2026-12-17-popup-blur-and-extreme-turn-design.md`

## Global Constraints
- `WDA_EXCLUDEFROMCAPTURE` and `HWND_TOPMOST` on `PopoverWindow` MUST be active only when `settings.keep_window_clear == true`; toggling OFF must immediately restore `WDA_NONE` and `HWND_NOTOPMOST` so Windows screen capture works normally.
- Old `authorized_faces.json` entries without `extra_embeddings` must deserialize cleanly (`#[serde(default)]`).
- All existing and new workspace tests (`cargo test --workspace`) must pass with zero warnings.
- Release builds must compile `sideeye-win` before `sideeye-setup` (since `sideeye-setup` embeds `target/release/sideeye.exe`).

## Review Focus
- Steep profile turn (`|yaw| > 32°`) after prior verification must never accumulate `mismatch_streak` locks, while an unrecognized face arriving fresh (unverified session) at any angle still locks on schedule.
- Moving head quickly off-axis and leaving for `> 1.5s` resets `primary_verified_in_session` so a returning different person cannot inherit the previous user's session.
- Toggling `keep_window_clear` OFF while an overlay blur is active must immediately revert `WDA_NONE` + `HWND_NOTOPMOST` and let the overlay cover the SideEye window.
- Cancelling or clicking "Finish Now" (when front anchor is already captured) or clicking Cancel before front lock cleans up cleanly without leaving empty `EnrolledFace` entries or dangling `enrolling` flags.
- Turning left on screen (mirrored webcam) moves the Face ID ghost arrow toward the left of the preview ring (`dx < 0`), matching natural mirror intuition.

---

### Task 1: Profile Ghost-Box Merging & Enrollment Pose Flag (`detector.rs` + worker call site)

**Files:**
- Modify: `crates/sideeye-win/src/detector.rs`
- Modify: `crates/sideeye-win/src/app.rs` (`spawn_detector_worker`)

**Interfaces:**
- Consumes: `FaceDetector::detect_with_options`, `same_head_overlap`
- Produces:
  - `pub fn suppress_profile_ghost_secondaries(faces: Vec<DetectedFace>, primary_yaw_deg: f64) -> Vec<DetectedFace>` (or integrated in `detect_with_options` with unit test on extracted helper `filter_profile_split_faces`)
  - Updated `FaceDetector::detect_with_options(..., force_primary_pose: bool)` so enrollment always computes primary `(yaw, pitch, roll)` even when `look_away_enabled` is false.

- [ ] **Step 1: Write the failing tests** in `crates/sideeye-win/src/detector.rs` (`#[cfg(test)] mod tests`):
  - `filter_profile_split_faces_merges_partial_cheek_box_on_steep_turn`: primary face at `box_norm = [0.25, 0.20, 0.30, 0.42]`, `yaw = 48.0`, secondary overlapping cheek/jaw box at `[0.46, 0.24, 0.16, 0.28]` (`center_dx < 0.78 * primary_w`, `center_dy < 0.55 * primary_h`) -> assert only 1 face kept; whereas a genuine secondary person clearly outside (`[0.75, 0.20, 0.18, 0.24]`) is retained.
  - Assert `detect_with_options` signature compiles with `force_primary_pose: bool`.

- [ ] **Step 2: Run test to verify it fails**
  - Run: `cargo test -p sideeye-win detector` -> Expected: FAIL (`filter_profile_split_faces` missing).

- [ ] **Step 3: Implement `filter_profile_split_faces` and `force_primary_pose` in `detector.rs` & update `app.rs` worker call**
  - In `detector.rs`: add `pub(crate) fn filter_profile_split_faces(dets: &mut Vec<RawDetection>, primary_yaw: f64)` called when `primary_yaw.abs() >= 35.0` right after primary pose is known, removing secondary detections whose center falls within `0.78 * primary_w` horizontally and `0.55 * primary_h` vertically of the primary face box. Update `detect_with_options` to accept `force_primary_pose: bool` (`let need_whenet = (look_away_enabled && (...)) || force_primary_pose;`).
  - Update `app.rs` `spawn_detector_worker` to pass `is_enrolling` for `force_primary_pose`.

- [ ] **Step 4: Run test to verify it passes**
  - Run: `cargo test -p sideeye-win detector` -> Expected: PASS.

- [ ] **Step 5: Commit**
  - `git add crates/sideeye-win/src/detector.rs crates/sideeye-win/src/app.rs`
  - `git commit -m "fix(detector): merge profile split faces on steep head turns and expose enrollment pose"`

---

### Task 2: Multi-Angle `EnrolledFace`, Angle-Aware Auth Gate, and Face ID Enrollment State Machine

**Files:**
- Modify: `crates/sideeye-win/src/settings.rs`
- Modify: `crates/sideeye-win/src/app.rs`

**Interfaces:**
- Consumes: `DetectedFace`, `best_face_match`, `l2_normalize`
- Produces:
  - `EnrolledFace::extra_embeddings: Vec<Vec<f32>>` (`#[serde(default)]`) & updated `best_face_match` checking `[embedding] + extra_embeddings`
  - `Settings::keep_window_clear: bool` (default `true`)
  - `pub(crate) fn should_pause_mismatch_for_angle(primary_verified_in_session: bool, sample: &FaceSample) -> bool`
  - `pub(crate) struct FaceIdEnrollment` with `FACE_ID_SECTORS = 16`, mirror-aligned `gaze_vector_mirrored(yaw_offset, pitch_offset) -> (f32, f32)`, `advance(&mut self, face: &FaceSample, emb: Option<Vec<f32>>, time_secs: f64)`, `to_progress(&self) -> EnrollmentProgress`, and `finalize(self) -> Vec<Vec<f32>>`.
  - `pub struct EnrollmentProgress` gains `face_id_sectors: u16` (16-bit bitmask), `pointer_angle_rad: f32`, `pointer_magnitude: f32`, `target_angle_rad: Option<f32>`, `prompt: String`, `can_finish_early: bool`, `center_locked: bool`.

- [ ] **Step 1: Write the failing tests** in `settings.rs` & `app.rs`:
  - `settings::tests::enrolled_faces_backwards_compat_and_multi_angle_match`: JSON without `extra_embeddings` deserializes cleanly; profile with front + left `extra_embeddings` matches left-angle probe vector even if front similarity is low.
  - `settings::tests::settings_default_keeps_window_clear`: `Settings::default().keep_window_clear == true`.
  - `app::tests::angle_aware_auth_pauses_strikes_after_session_verification`: when `primary_verified_in_session == true` and `yaw = 45.0` (`|yaw| > 32.0`), mismatch strike is paused; when `primary_verified_in_session == false` and `yaw = 45.0`, mismatch still counts; absence `> 1.5s` resets `primary_verified_in_session` to `false`.
  - `app::tests::face_id_enrollment_sweeps_360_sectors_and_saves_multi_angle_profile`: simulates front center samples -> turning left/up/right/down around the 16-sector circle -> verifies `face_id_sectors` fills all 4 quadrants + circle completion, ghost `pointer_angle_rad` points left (`cos < 0`) on mirrored left turn, and saves `extra_embeddings` onto `EnrolledFace`.

- [ ] **Step 2: Run tests to verify RED**
  - Run: `cargo test -p sideeye-win settings` and `cargo test -p sideeye-win app::tests` -> Expected: FAIL.

- [ ] **Step 3: Implement `settings.rs` extensions, Angle-Aware Auth Gate, and `FaceIdEnrollment` in `app.rs`**
  - Implement `extra_embeddings` on `EnrolledFace` and `keep_window_clear` on `Settings`.
  - Add `FaceIdEnrollment` in `app.rs` (collecting 3 front anchor samples when centered `|yaw| <= 18° && |pitch| <= 16°` to establish `base_yaw`/`base_pitch`, then tracking 16 circular sectors at radius `>= 11.5°` around `(dyaw, dpitch)`, recording normalized quadrant centroids across `[Left, Up, Right, Down]` + oblique ring coverage until `cardinal_mask == 0b1111 && sectors.count_ones() >= 12` or `finish_early` when `center_locked`).
  - Wire `primary_verified_in_session` + `last_primary_seen_time` into `app.rs` frame handler (`> 1.5s` resets verified flag; `should_pause_mismatch_for_angle` skips `mismatch_streak` increment on steep verified turns).

- [ ] **Step 4: Run tests to verify PASS**
  - Run: `cargo test -p sideeye-win settings` and `cargo test -p sideeye-win app::tests` -> Expected: PASS.

- [ ] **Step 5: Commit**
  - `git add crates/sideeye-win/src/settings.rs crates/sideeye-win/src/app.rs`
  - `git commit -m "feat(auth): add Face ID 360 multi-angle enrollment and steep-angle auth gating"`

---

### Task 3: Apple Face ID Visual Ring & Rotating Ghost Arrow Overlay (`ui/popover.rs`)

**Files:**
- Modify: `crates/sideeye-win/src/ui/popover.rs`

**Interfaces:**
- Consumes: `EnrollmentProgress` (16-bit sector bitmask, `pointer_angle_rad`, `pointer_magnitude`, `target_angle_rad`, `prompt`, `center_locked`, `can_finish_early`)
- Produces:
  - `draw_face_id_overlay(p: &egui::Painter, rect: Rect, enrollment: &EnrollmentProgress, time_secs: f64)` drawn on top of the camera preview while `enrollment.active == true`
  - Updated `draw_authorized_faces_panel` showing current Face ID prompt, tick count (`e.g. 10/16 angles`), `"Finish"` (when `can_finish_early`), and `"Cancel"`
  - `"Keep SideEye window clear"` toggle under *Multi-monitor* setting `actions.window_clear_changed = true`.

- [ ] **Step 1: Write the failing UI test** in `crates/sideeye-win/src/ui/popover.rs`:
  - `face_id_overlay_renders_sector_ticks_and_window_clear_toggle`: constructs `EnrollmentProgress` with active Face ID sweep (`face_id_sectors = 0x000F`, `pointer_angle_rad = std::f32::consts::PI`, `pointer_magnitude = 0.85`, `target_angle_rad = Some(0.0)`, `prompt = "Turn slowly right".into()`), renders `PopoverWindow` / `draw_popover_ui`, asserts `"Turn slowly right"` and `"Keep SideEye window clear"` appear cleanly and clicking the toggle sets `actions.window_clear_changed == true`.

- [ ] **Step 2: Run test to verify RED**
  - Run: `cargo test -p sideeye-win popover` -> Expected: FAIL.

- [ ] **Step 3: Implement `draw_face_id_overlay`, updated enrollment controls, and `"Keep SideEye window clear"` switch**
  - Render the 16 radial ticks in a crisp ring inside the camera preview (`#34C759` green for captured sectors, translucent gray for uncaptured, pulsing cyan/blue highlight arc at `target_angle_rad`), a smooth rotating translucent **ghost arrow/chevron** pointing at `pointer_angle_rad` scaled by `pointer_magnitude`, and a centered bottom instruction pill (`enrollment.prompt`).
  - Wire `PopoverActions::finish_enrollment` and `PopoverActions::window_clear_changed`.

- [ ] **Step 4: Run test to verify PASS**
  - Run: `cargo test -p sideeye-win popover` -> Expected: PASS.

- [ ] **Step 5: Commit**
  - `git add crates/sideeye-win/src/ui/popover.rs`
  - `git commit -m "feat(ui): render Apple Face ID circular sweep overlay and clear-window toggle"`

---

### Task 4: Conditional Window Blur Exclusion & Z-Order Layering (`overlay/mod.rs`, `ui/popover.rs`, `app.rs`)

**Files:**
- Modify: `crates/sideeye-win/src/ui/popover.rs`
- Modify: `crates/sideeye-win/src/overlay/mod.rs`
- Modify: `crates/sideeye-win/src/app.rs`

**Interfaces:**
- Consumes: `Settings::keep_window_clear`, `PopoverWindow::hwnd`
- Produces:
  - `PopoverWindow::apply_blur_exclusion(&self, keep_clear: bool)` (applies `WDA_EXCLUDEFROMCAPTURE` + `HWND_TOPMOST` when `keep_clear`, or `WDA_NONE` + `HWND_NOTOPMOST` when `!keep_clear`)
  - `ShieldOverlayController::set_excluded_window(&mut self, hwnd: Option<HWND>)` + helper `overlay_z_insert_after(excluded: Option<HWND>, excluded_visible: bool) -> HWND`
  - Live synchronization in `app.rs` whenever `popover.show()`, `popover.hide()`, `pa.window_clear_changed`, `pa.reset_defaults`, or `overlay.rebuild_monitors()` runs.

- [ ] **Step 1: Write the failing test** in `crates/sideeye-win/src/overlay/mod.rs`:
  - `overlay_z_order_places_shield_below_excluded_window_only_when_active_and_visible`: tests pure helper `resolve_overlay_insert_after(excluded_hwnd_raw: Option<isize>, excluded_visible: bool)` returning `excluded_hwnd` when `Some(h)` and `visible == true`, and `HWND_TOPMOST` otherwise; plus test asserting `ShieldOverlayController` clears `excluded_window` when disabled.

- [ ] **Step 2: Run test to verify RED**
  - Run: `cargo test -p sideeye-win overlay` -> Expected: FAIL.

- [ ] **Step 3: Implement conditional `WDA_EXCLUDEFROMCAPTURE` + Z-order layering across `popover.rs`, `overlay/mod.rs`, and `app.rs`**
  - Implement `PopoverWindow::apply_blur_exclusion(keep_clear: bool)` calling `SetWindowDisplayAffinity` (`WDA_EXCLUDEFROMCAPTURE` vs `WDA_NONE`) and `SetWindowPos` (`HWND_TOPMOST` vs `HWND_NOTOPMOST`), ensuring `hide()` also reverts `WDA_NONE` / `HWND_NOTOPMOST` cleanly.
  - Update `ShieldOverlayController::apply` to pass `insert_after` (`popover_hwnd` when excluded and visible, else `HWND_TOPMOST`) into `SetWindowPos` and apply it every time `apply()` shows or updates overlays.
  - Sync `popover.apply_blur_exclusion(settings.keep_window_clear)` and `overlay.set_excluded_window(...)` in `app.rs` on startup, show/hide, `window_clear_changed`, `reset_defaults`, and `finish_enrollment`.

- [ ] **Step 4: Run full verification & build release binaries**
  - Run: `cargo test --workspace` -> Expected: PASS (0 failures, 0 warnings).
  - Run: `cargo build --release -p sideeye-win` and `cargo build --release -p sideeye-setup` -> Expected: PASS.

- [ ] **Step 5: Commit**
  - `git add crates/sideeye-win/src/overlay/mod.rs crates/sideeye-win/src/ui/popover.rs crates/sideeye-win/src/app.rs`
  - `git commit -m "feat(overlay): exclude SideEye window from blur and capture only when toggle is enabled"`
