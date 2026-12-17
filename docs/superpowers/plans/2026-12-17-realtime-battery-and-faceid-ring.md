# Real-Time Optimization, Auto Battery Saver & Apple Face ID Ring Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Cut head-turn-to-blur latency to real time, minimize CPU/RAM/GPU with automatic battery-saver switching when unplugged, and upgrade Face ID enrollment to pause blurs and display a dark circular lens with 60 dense ticks, smooth twin 3D semicircular ribbons, and complete 9-angle capture.

**Architecture:** `sideeye-core` accelerates `ShieldState` easing constants; `camera.rs` eliminates per-frame allocation and throttles capture pre-decode with adaptive background 2×2 decimation; `detector.rs` lazy-loads `mobilefacenet.onnx`; `overlay/renderer.rs` + `blur.hlsl` move Gaussian blur to quarter-resolution; `settings.rs` adds `PowerProfile` + `auto_battery_saver`; `app.rs` adds Win32 event wakeup, battery switching, blur-paused 60-tick / 9-centroid enrollment; and `ui/popover.rs` renders the dark vignette mask, 60 dense ticks, and smoothed twin convex glowing arcs.

**Tech Stack:** Rust, `sideeye-core`, `sideeye-win` (Win32 `GetSystemPowerStatus`, `CreateEventW`/`SetEvent`, Media Foundation, `ort`, D3D11/HLSL, `egui`).

**Spec:** `docs/superpowers/specs/2026-12-17-realtime-battery-and-faceid-ring-design.md`

## Global Constraints
- `ShieldConfig::default()` must keep reference defaults (`smoothing_min_cutoff = 1.2`, `smoothing_beta = 0.06`) so `shield_config_defaults_match_reference` remains intact; real-time tuning lives in `Settings::engine_config_for_power(PowerProfile)`.
- Switching between `640×480` UI preview and `320×240` background monitoring must happen by subsampling in software without reopening the webcam device handle (zero LED blink).
- `mobilefacenet.onnx` session is `None` whenever `!auth_enabled && !enrolling`.
- Enrollment must pause all blur overlays while active and auto-complete **only** when `face_id_sectors == (1u64 << 60) - 1` (all 60/60 ticks captured), storing up to 8 octant centroids alongside the front embedding.

## Review Focus
- Rapid head shake or unplugging laptop while overlay is animating must smoothly settle or switch without deadlock, dropped wakeups, or stuck blurs.
- Turning off *Authorized faces only* unloads `mobilefacenet` (`embedder = None`) while cancelling mid-enrollment cleans up and re-enables monitoring immediately.
- Toggling power cord repeatedly (`PBT_APMPOWERSTATUSCHANGE`) updates `CameraCadence` and `ShieldConfig` without resetting calibrated head `center`.
- Quarter-resolution blur (`blur_radius * 0.0625`) produces identical perceived blur strength across `16..=90` without edge clipping or dark borders.
- 60-tick Face ID mask and twin convex ribbons stay strictly clipped/centered regardless of Settings window width resize.

---

### Task 1: Core Fast Attack/Sweep Easing & Quarter-Res Blur Shader (`sideeye-core`, `overlay/`)

**Files:**
- Modify: `crates/sideeye-core/src/shield_state.rs`
- Modify: `crates/sideeye-win/src/overlay/blur.hlsl`
- Modify: `crates/sideeye-win/src/overlay/renderer.rs`

**Interfaces:**
- Consumes: `ShieldState::tick`, `OverlayRenderer::new`, `BlurParams`
- Produces:
  - `ShieldState::ATTACK_TAU = 0.015`, `RELEASE_TAU = 0.032`, `TURN_TAU = 0.045`
  - `OverlayRenderer` using `(width / 4).max(1) × (height / 4).max(1)` targets (`blur_rt_size(w, h) -> (u32, u32)`) and `blur.hlsl` step scale `0.0625`.

- [ ] **Step 1: Write failing tests**
  - In `crates/sideeye-core/tests/shield_state_tests.rs`: `realtime_attack_reaches_majority_within_35ms` — command `set_target(1.0, ShieldReason::LookingAway, Some(left))` and `tick(1.0 / 60.0)` twice (~33ms) -> assert `s.hiddenness() >= 0.85`.
  - In `crates/sideeye-win/src/overlay/renderer.rs`: `blur_rt_size_uses_quarter_resolution` -> assert `blur_rt_size(1920, 1080) == (480, 270)` and `blur_rt_size(2, 2) == (1, 1)`.

- [ ] **Step 2: Run tests to verify RED**
  - Run: `cargo test -p sideeye-core --test shield_state_tests` and `cargo test -p sideeye-win blur_rt_size` -> Expected: FAIL.

- [ ] **Step 3: Implement snappy `ShieldState` taus and quarter-res `OverlayRenderer` / `blur.hlsl`**
  - Update constants in `shield_state.rs`.
  - Extract `pub(crate) fn blur_rt_size(width: u32, height: u32) -> (u32, u32)` returning `((width / 4).max(1), (height / 4).max(1))` in `renderer.rs` and update `ps_blur` in `blur.hlsl` to `blur_radius * 0.0625`.

- [ ] **Step 4: Run tests to verify PASS**
  - Run: `cargo test -p sideeye-core` and `cargo test -p sideeye-win renderer` -> Expected: PASS.

- [ ] **Step 5: Commit**
  - `git add crates/sideeye-core/src/shield_state.rs crates/sideeye-core/tests/shield_state_tests.rs crates/sideeye-win/src/overlay/blur.hlsl crates/sideeye-win/src/overlay/renderer.rs`
  - `git commit -m "perf(core,overlay): speed up blur attack easing and use quarter-res blur targets"`

---

### Task 2: Power Profile Auto-Switch, Zero-Alloc Camera & Lazy Embedder (`settings.rs`, `camera.rs`, `detector.rs`)

**Files:**
- Modify: `crates/sideeye-win/src/settings.rs`
- Modify: `crates/sideeye-win/src/camera.rs`
- Modify: `crates/sideeye-win/src/detector.rs`

**Interfaces:**
- Consumes: `CameraCadence`, `FaceDetector`, `Settings`
- Produces:
  - `PowerProfile { AcRealtime, BatterySaver }`, `Settings::auto_battery_saver: bool` (default `true`), `Settings::engine_config_for_power(&self, power: PowerProfile) -> ShieldConfig`, `detect_power_profile() -> PowerProfile`
  - `CameraCadence` timings scaled by `power_profile: AtomicU8` or `min_frame_interval_for_power(cadence, battery_saver)` (`AcRealtime`: `0.022s / 0.066s / 0.250s`; `BatterySaver`: `0.066s / 0.180s / 0.320s`), `CameraCapture::set_battery_saver(bool)` & `set_subsample_half(bool)`, zero-allocation `extract_rgb_into` + 2×2 background subsampling without hardware reopen
  - `FaceDetector::embedder: Option<Session>` lazy-loaded via `ensure_embedder()` and unloaded via `unload_embedder()` + slightly wider `horiz_ratio < 0.22` when `battery_saver` active.

- [ ] **Step 1: Write failing tests**
  - `settings::tests::battery_saver_and_ac_realtime_tune_engine_configs`: AC sets `smoothing_min_cutoff = 2.6, smoothing_beta = 0.20`; Battery sets `1.8, 0.08`; `Settings::default().auto_battery_saver == true`.
  - `camera::tests::power_aware_intervals_and_half_res_rgb`: verifies `min_frame_interval_for_power(Fast, true) == 0.066` vs `0.022` on AC, and `bgra_to_rgb_into` subsampling `640×480 -> 320×240` writes exact `320 * 240 * 3` bytes reusing buffer capacity.
  - `detector::tests::lazy_embedder_unloads_and_reloads_on_demand`: `FaceDetector::new()` starts with `!det.has_embedder_loaded()`, calling `embed_face` loads it (`has_embedder_loaded() == true`), and `unload_embedder()` frees it back to `false`.

- [ ] **Step 2: Run tests to verify RED**
  - Run: `cargo test -p sideeye-win -- settings camera detector` -> Expected: FAIL.

- [ ] **Step 3: Implement `PowerProfile` + camera pre-decode sleep/buffer-reuse + lazy embedder**
  - Add `PowerProfile` & `auto_battery_saver` in `settings.rs`.
  - Update `camera.rs` to sleep for remaining interval before `ReadSample` decode when needed, reuse a scratch RGB buffer + 2×2 half-res mode via `AtomicBool`, and return `min_frame_interval_for_power`.
  - Update `detector.rs` to hold `embedder: Option<Session>` loaded lazily on `embed_face` / unloaded on `unload_embedder`, plus `battery_saver: bool` option on `detect_with_options`.

- [ ] **Step 4: Run tests to verify PASS**
  - Run: `cargo test -p sideeye-win -- settings camera detector` -> Expected: PASS.

- [ ] **Step 5: Commit**
  - `git add crates/sideeye-win/src/settings.rs crates/sideeye-win/src/camera.rs crates/sideeye-win/src/detector.rs`
  - `git commit -m "perf(win): add battery-saver tuning, zero-alloc camera loop, and lazy embedder"`

---

### Task 3: Win32 Event Wakeup, Blur-Paused 60-Tick / 9-Angle Enrollment & Battery Hook (`app.rs`, `ui/popover.rs`)

**Files:**
- Modify: `crates/sideeye-win/src/app.rs`
- Modify: `crates/sideeye-win/src/ui/popover.rs` (`EnrollmentProgress` & `PopoverActions` updates)

**Interfaces:**
- Consumes: `PowerProfile`, `detect_power_profile`, `CameraCapture::set_battery_saver`, `FaceDetector::unload_embedder`
- Produces:
  - `WakeEvent` Win32 auto-reset event waking `MsgWaitForMultipleObjectsEx` in `< 1 ms` when AI finishes a frame (idle timeout `500 ms`)
  - `PBT_APMPOWERSTATUSCHANGE` handling in `coord_wndproc` + live switching
  - `EnrollmentCollector` with `sectors: u64` (`FACE_ID_SECTORS = 60`, `FACE_ID_COMPLETE_MASK = (1u64 << 60) - 1`), smoothed `smooth_dx / smooth_dy` (`alpha = 0.22`), `octant_samples: [Vec<Vec<f32>>; 8]` storing Front + 8 compass centroids (9 total)
  - `EnrollmentProgress` updated to `face_id_sectors: u64`, `smooth_dx: f32`, `smooth_dy: f32` (removing `can_finish_early` / `finish_enrollment`)
  - Pauses all blurs (`overlay.set_target(0.0, ShieldReason::None, None)` and skips `engine.process`) whenever `enrollment.is_some()`.

- [ ] **Step 1: Write failing tests** in `app.rs`:
  - `app::tests::face_id_requires_all_60_ticks_and_stores_9_angle_profile`: sweeps partial ring -> asserts enrollment stays active (`None`) even at 59 ticks; fills final 60th tick -> completes and produces 1 front + 8 octant `extra_embeddings`; confirms `smooth_dx`/`smooth_dy` converge smoothly toward target without sudden spikes.
  - `app::tests::power_status_update_toggles_battery_saver_config`: `apply_active_state` respects `PowerProfile::BatterySaver` vs `AcRealtime` while keeping `engine.center` intact.

- [ ] **Step 2: Run tests to verify RED**
  - Run: `cargo test -p sideeye-win app::tests` -> Expected: FAIL.

- [ ] **Step 3: Implement `WakeEvent`, `PBT_APMPOWERSTATUSCHANGE`, blur-pause during enrollment, and 60-tick / 9-centroid `EnrollmentCollector`**
  - Update `EnrollmentProgress` in `ui/popover.rs` (`face_id_sectors: u64`, `smooth_dx: f32`, `smooth_dy: f32`, remove `can_finish_early` & `finish_enrollment`) cleanly alongside `app.rs`.

- [ ] **Step 4: Run tests to verify PASS**
  - Run: `cargo test -p sideeye-win app::tests` -> Expected: PASS.

- [ ] **Step 5: Commit**
  - `git add crates/sideeye-win/src/app.rs crates/sideeye-win/src/ui/popover.rs`
  - `git commit -m "perf,feat(app): add event-driven wakeup, battery auto-switch, and 60-tick 9-angle enrollment"`

---

### Task 4: Apple Face ID Dark Circular Vignette, 60 Dense Ticks & Twin Convex Ribbons (`ui/popover.rs`)

**Files:**
- Modify: `crates/sideeye-win/src/ui/popover.rs`

**Interfaces:**
- Consumes: `EnrollmentProgress` (`face_id_sectors: u64`, `smooth_dx: f32`, `smooth_dy: f32`), `Settings::auto_battery_saver`, `PowerProfile`
- Produces:
  - `draw_face_id_overlay` rendering: (a) dark annulus mask (`egui::Mesh` cutout dimming `rect` outside circular face lens), (b) 60 rounded dense radial ticks (short gray uncaptured vs elongated bright Apple green `#30D158` captured), and (c) two smooth intersecting convex cyan/white 3D semicircular glowing ribbons curving with `(smooth_dx, smooth_dy)`—without any jittery arrow pointer or early `"Finish"` button.
  - `"Auto energy saver on battery"` switch in Settings + subtle `"Battery Saver"` badge in footer when active on battery power.

- [ ] **Step 1: Write failing UI test** in `ui/popover.rs`:
  - `face_id_circular_mask_60_ticks_and_battery_toggle`: renders `draw_popover_ui` with active `EnrollmentProgress { face_id_sectors: (1u64 << 30) - 1, target: 60, collected: 30, smooth_dx: 0.45, smooth_dy: -0.20, .. }`, asserts annulus dark `Mesh` shape renders, prompt pill renders, `"Finish"` is NOT present, `"Auto energy saver on battery"` switch renders & toggles `settings.auto_battery_saver`, and `"Battery Saver"` indicator shows when unplugged.

- [ ] **Step 2: Run test to verify RED**
  - Run: `cargo test -p sideeye-win popover` -> Expected: FAIL.

- [ ] **Step 3: Implement annulus mask, 60-tick ring, twin convex 3D arcs & battery saver toggle**
  - Build crisp `egui::Mesh` circular hole overlay + 60 capsule-stroke ticks + two Bezier/multi-segment convex cyan/white glowing arcs (`PathShape` / line strip) tracking `smooth_dx / smooth_dy`.
  - Add `"Auto energy saver on battery"` switch and battery badge in `draw_popover_ui`.

- [ ] **Step 4: Verify full workspace & release binaries**
  - Run: `cargo test --workspace` -> Expected: PASS (0 failures, 0 warnings).
  - Run: `cargo build --release -p sideeye-win` and `cargo build --release -p sideeye-setup` -> Expected: PASS.

- [ ] **Step 5: Commit**
  - `git add crates/sideeye-win/src/ui/popover.rs`
  - `git commit -m "feat(ui): render iPhone Face ID dark circular mask, 60 ticks, twin 3D arcs, and battery toggle"`
