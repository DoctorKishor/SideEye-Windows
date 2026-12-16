# SideEye Core (`sideeye-core`) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the pure-Rust `sideeye-core` crate with 1:1 behavioral parity to macOS `SideEyeCore/ShieldEngine.swift` and `ShieldController.swift`'s easing/mask math, verified by all unit tests from `ShieldEngineTests.swift` plus easing/mask tests.

**Architecture:** Zero-dependency Rust library crate inside a root Cargo workspace. Modules split cleanly into `types.rs` (data models and config defaults), `filter.rs` (`median3` and `OneEuroFilter`), `engine.rs` (`ShieldEngine` tracking, calibration, drift, hysteresis, sweep, absence/intruder priority), and `shield_state.rs` (60 Hz target easing state machine, `frontMask` geometry, smootherstep/smoothstep curves).

**Tech Stack:** Rust (`edition = "2021"`, `std` only, zero external crate dependencies).

**Spec:** [2026-12-16-sideeye-windows-design.md](../specs/2026-12-16-sideeye-windows-design.md)

## Global Constraints

- Exact parity with `reference_mac/Sources/SideEyeCore/ShieldEngine.swift`, `ShieldController.swift`, and `ShieldBadgeView.swift`.
- `sideeye-core` has zero Windows/OS/GUI dependencies so tests run fast anywhere.
- Follow strict TDD: write failing tests first, verify failure, implement minimal code, verify pass.
- Notice `ShieldConfig::default().full_angle` is `30.0` (matching `ShieldConfig` in Swift), while the Windows/macOS app passes `comfort_zone + fade_distance` (`15.0 + 35.0 = 50.0`) from `Settings`.

## Review Focus

- `dt == 0.0` or non-monotonic timestamps (`time < last_time`): `dt` clamped to `>= 0.0`, filters do not divide by zero.
- NaN/empty face list edge cases: `calibration_samples` never panics; `area` sorting handles floats cleanly (`total_cmp`).
- Sweep reversal pull-back (`coverage < 0.98 && dot(toward, sweep_toward) < 0.0`) pulls `target_coverage` to `0.0` instead of snapping across the screen.
- Holding `away_level` and `away_sweep` during the `< 0.4s` absence grace window so losing tracking on a >60° turn never flashes the screen clear.
- Roll deadband (`6.0°`) and roll-to-yaw compensation (`1.0`) preserve head tilt toward a shoulder while still catching real turns.

---

### Task 1: Workspace Scaffold & Core Types (`types.rs`)

**Files:**
- Create: `Cargo.toml`
- Create: `crates/sideeye-core/Cargo.toml`
- Create: `crates/sideeye-core/src/lib.rs`
- Create: `crates/sideeye-core/src/types.rs`

**Interfaces:**
- Produces: `FaceSample`, `HeadPose`, `ShieldConfig`, `ShieldReason`, `SweepDirection`, `ShieldOutput`.

- [ ] **Step 1: Create workspace `Cargo.toml`, `crates/sideeye-core/Cargo.toml`, `lib.rs`, and `types.rs` with default/struct unit tests**
- [ ] **Step 2: Run `cargo test -p sideeye-core` to verify workspace compiles and type default tests pass**
- [ ] **Step 3: Commit workspace scaffold and types**

---

### Task 2: Signal Filtering (`filter.rs`: `median3` & `OneEuroFilter`)

**Files:**
- Create: `crates/sideeye-core/src/filter.rs`
- Modify: `crates/sideeye-core/src/lib.rs`

**Interfaces:**
- Produces: `pub fn median3(recent: &mut Vec<f64>, value: f64) -> f64`, `pub struct OneEuroFilter` with `new()`, `reset()`, `filter(&mut self, x: f64, dt: f64, min_cutoff: f64, beta: f64) -> f64`.

- [ ] **Step 1: Write failing tests in `filter.rs` (`median3_rejects_single_frame_spike`, `one_euro_first_sample_passthrough`, `one_euro_attenuates_jitter_and_tracks_step`)**
- [ ] **Step 2: Run `cargo test -p sideeye-core filter` to verify RED**
- [ ] **Step 3: Implement `median3` and `OneEuroFilter` in `crates/sideeye-core/src/filter.rs`**
- [ ] **Step 4: Run `cargo test -p sideeye-core filter` to verify GREEN**
- [ ] **Step 5: Commit `filter.rs`**

---

### Task 3: `ShieldEngine` (`engine.rs`) & Full `ShieldEngineTests` Port

**Files:**
- Create: `crates/sideeye-core/src/engine.rs`
- Create: `crates/sideeye-core/tests/engine_tests.rs`
- Modify: `crates/sideeye-core/src/lib.rs`

**Interfaces:**
- Consumes: `types::*`, `filter::{median3, OneEuroFilter}`.
- Produces: `pub struct ShieldEngine` (`new`, `recenter`, `process`, `config`, `config_mut`, `center`, `LEFT_TURN_YAW_SIGN`, `DOWN_TILT_PITCH_SIGN`).

- [ ] **Step 1: Write all 28 tests ported from `ShieldEngineTests.swift` in `crates/sideeye-core/tests/engine_tests.rs` (plus edge-case tests for non-monotonic time)**
- [ ] **Step 2: Run `cargo test -p sideeye-core --test engine_tests` to verify RED (stub `ShieldEngine`)**
- [ ] **Step 3: Implement `ShieldEngine` in `crates/sideeye-core/src/engine.rs`**
- [ ] **Step 4: Run `cargo test -p sideeye-core --test engine_tests` to verify all 29 tests GREEN**
- [ ] **Step 5: Commit `engine.rs` and `engine_tests.rs`**

---

### Task 4: Shield Animation State & Front Mask (`shield_state.rs`)

**Files:**
- Create: `crates/sideeye-core/src/shield_state.rs`
- Create: `crates/sideeye-core/tests/shield_state_tests.rs`
- Modify: `crates/sideeye-core/src/lib.rs`

**Interfaces:**
- Consumes: `types::{ShieldReason, SweepDirection}`.
- Produces: `pub struct ShieldState` (`new`, `set_target`, `tick`, `clear`, `hiddenness`, `coverage`, `strength`, `toward`, `reason`, `is_animating`, `front_mask_geometry(width, height)`), `pub fn smootherstep(t: f64) -> f64`, `pub fn smoothstep(x: f64, from: f64, to: f64) -> f64`, `pub fn badge_visibility(hiddenness: f64) -> f64`.

- [ ] **Step 1: Write failing tests in `crates/sideeye-core/tests/shield_state_tests.rs` covering attack/release easing, reversal pull-back (`dot < 0` when `coverage < 0.98`), `clear()`, `front_mask_geometry`, `smootherstep`, and `badge_visibility`**
- [ ] **Step 2: Run `cargo test -p sideeye-core --test shield_state_tests` to verify RED**
- [ ] **Step 3: Implement `shield_state.rs`**
- [ ] **Step 4: Run `cargo test -p sideeye-core` to verify the entire `sideeye-core` suite is GREEN**
- [ ] **Step 5: Commit `shield_state.rs` and `shield_state_tests.rs`**
