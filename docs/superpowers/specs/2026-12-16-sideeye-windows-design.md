# SideEye for Windows 11 — Design Specification

**Date:** 2026-12-16
**Reference Blueprint:** `reference_mac/` (`https://github.com/ishmael07/SideEye`)
**Target Platform:** Windows 11 (`x86_64-pc-windows-msvc`), compiled to a single portable `.exe` (`sideeye.exe`, ~15–40 MB).

---

## 1. Intent & Scope

Port SideEye to native Windows 11 as a lightweight, zero-installer, 100% on-device privacy screen utility. All webcam inference and screen blurring happen locally with zero network code, zero telemetry, and no external model or runtime DLL files required alongside the executable.

### Goals
- Exact behavioral parity with macOS `SideEyeCore` (`ShieldEngine`) and `ShieldController` smoothing/easing/masking.
- Single portable `.exe` embedding the ONNX models via `include_bytes!` and statically linking ONNX Runtime (`ort`) with inbox `DirectML.dll` GPU acceleration and automatic CPU fallback.
- True directional progressive blur ("Blur sweeps in as I turn") via DXGI Desktop Duplication + `WDA_EXCLUDEFROMCAPTURE` + D3D11/DirectComposition Gaussian blur shader with the exact smootherstep `frontMask` gradient, falling back to uniform blur for directional-off, absence, and intruder states.
- Native tray popover matching the macOS layout, plus Windows-specific controls (**Multi-monitor** toggle and **Start with Windows** toggle).

### Non-Goals
- Cloud inference, analytics, auto-updaters, or installer wizards (MSIX/MSI).
- Windows 10 < 1903 or 32-bit x86 support.

---

## 2. Crate & File Architecture

Cargo workspace at repository root:

```text
Cargo.toml
crates/
  sideeye-core/                 # Pure Rust logic & unit tests (zero OS/GPU deps)
    src/
      lib.rs
      types.rs                  # FaceSample, HeadPose, ShieldConfig, ShieldReason, SweepDirection, ShieldOutput
      filter.rs                 # OneEuroFilter, median3
      engine.rs                 # ShieldEngine (tracking, calibration, drift, hysteresis, comfort/fade, timers)
      shield_state.rs           # 60 Hz easing state machine (coverage, strength, toward) + frontMask math
    tests/
      engine_tests.rs           # 1:1 port of reference_mac/Tests/SideEyeCoreTests/ShieldEngineTests.swift
      shield_state_tests.rs     # Tests for easing, direction pull-back, smootherstep frontMask
  sideeye-win/                  # Portable single-binary Windows 11 app
    build.rs                    # Per-Monitor V2 DPI manifest + embedded .ico resources
    assets/                     # Embedded ONNX models + tray icons (include_bytes!)
    src/
      main.rs                   # Single-instance mutex, CLI flags (--demo, --log), Win32 message loop
      app.rs                    # AppModel coordinator, adaptive cadence, lock/sleep handling
      settings.rs               # %LOCALAPPDATA%\SideEye\config.json + HKCU\...\Run autostart
      camera.rs                 # Media Foundation 640x480 capture + adaptive frame interval
      detector.rs               # ort ONNX two-stage YuNet + 6DRepNet/WHENet pose inference
      hotkeys.rs                # RegisterHotKey (Ctrl+Alt+S pause/resume, Ctrl+Alt+C recenter)
      overlay/
        mod.rs                  # Per-monitor click-through overlay windows (WDA_EXCLUDEFROMCAPTURE)
        duplicator.rs           # DXGI IDXGIOutputDuplication per monitor
        renderer.rs             # D3D11 + DirectComposition separable Gaussian blur + frontMask + D2D badge
      ui/
        tray.rs                 # System tray icon with dynamic reason/paused states
        popover.rs              # egui + d3d11 dark rounded tray popup (320px wide)
```

---

## 3. Core Logic Specification (`sideeye-core`)

### 3.1 Types & Defaults
- `FaceSample { yaw: f64, pitch: f64, area: f64, roll: f64 }` (angles in degrees, `area` in `0.0..=1.0`, `roll` defaults to `0.0`).
- `HeadPose { yaw: f64, pitch: f64 }`.
- `ShieldReason`: `None`, `LookingAway`, `Absent`, `Intruder`.
- `SweepDirection { dx: f64, dy: f64 }` (unit vector in screen space: `+x` right, `+y` up).
- `ShieldConfig` defaults:
  - `comfort_zone = 15.0` (UI range `5..30`)
  - `full_angle = 30.0` (UI overrides with `comfort_zone + fade_distance`, where `fade_distance` defaults to `35.0`, UI range `5..60`, making effective app default `full_angle = 50.0`)
  - `hysteresis = 2.0`, `pitch_weight = 1.3`
  - `roll_yaw_compensation = 1.0`, `roll_deadband = 6.0`
  - `smoothing_min_cutoff = 1.2`, `smoothing_beta = 0.06`
  - `sweep_axis_deadband = 8.0`
  - `look_away_enabled = true`, `directional_enabled = true`
  - `absent_enabled = true`, `absent_delay = 0.4`
  - `intruder_enabled = true`, `intruder_min_area = 0.003`, `intruder_confirm = 0.2`, `intruder_hold = 1.5`
  - `calibration_window = 1.0`, `calibration_max_yaw_range = 6.0`, `calibration_max_pitch_range = 10.0`, `calibration_max_yaw = 20.0`
  - `drift_tau = 60.0`
  - `stale_gap = 0.5`
  - Sign constants: `LEFT_TURN_YAW_SIGN = 1.0`, `DOWN_TILT_PITCH_SIGN = 1.0`.

### 3.2 Signal Processing & Engine Rules
1. **Primary Face**: Sort faces descending by `area`; `faces[0]` is primary, `faces[1..]` are intruder candidates.
2. **Stale Reset**: If `last_seen` is `None` or `time - last_seen > 0.5`, clear `recent_yaw`, `recent_pitch`, and reset both `OneEuroFilter` instances (`derivative_cutoff = 1.0`).
3. **Roll Compensation & Filtering**:
   - `tilt = if roll < 0.0 { (roll + roll_deadband).min(0.0) } else { (roll - roll_deadband).max(0.0) }`
   - `yaw_comp = yaw + roll_yaw_compensation * tilt`
   - Pass `median3(yaw_comp)` and `median3(pitch)` into separate `OneEuroFilter`s (`alpha(fc, dt) = 1.0 / (1.0 + (1.0 / (2 * PI * fc)) / dt)`).
4. **Auto-Calibration**:
   - While `center.is_none()`, append `(time, pose)` and retain samples within `time - calibration_window`.
   - Once span `time - first.time >= calibration_window * 0.9`, adopt `(mean_yaw, mean_pitch)` iff `yaw_range <= calibration_max_yaw_range`, `pitch_range <= calibration_max_pitch_range`, and `mean_yaw.abs() <= calibration_max_yaw`.
   - If no faces are present, clear `calibration_samples`.
5. **Deviation, Comfort Zone, Hysteresis & Drift**:
   - `yaw_offset = pose.yaw - center.yaw`, `pitch_offset = pose.pitch - center.pitch`
   - `deviation = yaw_offset.abs().max(pitch_offset.abs() * pitch_weight)`
   - `threshold = if away_active { comfort_zone - hysteresis } else { comfort_zone }`
   - `span = (full_angle - threshold).max(0.1)`
   - `away_level = ((deviation - threshold) / span).clamp(0.0, 1.0)`, `away_active = away_level > 0.0`
   - When `!away_active && drift_tau > 0.0`: `alpha = 1.0 - (-dt / drift_tau).exp()`, `center += alpha * offset`.
6. **Sweep Direction**:
   - When `away_active`, apply `sweep_axis_deadband` independently to `yaw_offset` and `pitch_offset * pitch_weight`, negate with sign constants, normalize if `length > 0.0` (else preserve previous `away_sweep`).
7. **Absence & Intruder Priority**:
   - Absence: when no primary face, `missing_for = time - last_seen.or(first_time).unwrap_or(time)`; `absent = absent_enabled && missing_for >= absent_delay`. Hold `away_level`/`away_sweep` during grace period.
   - Intruder: any secondary face with `area >= intruder_min_area` sustained continuously for `>= intruder_confirm` sets `intruder_until = time + intruder_hold`. Active while `time < intruder_until`.
   - Priority: `Intruder (1.0)` > `Absent (1.0)` > `LookingAway (away_level)` > `None (0.0)`.
   - `sweep_toward` is `Some(dir)` iff `reason == LookingAway && directional_enabled`.

### 3.3 Shield Animation & Front Mask (`shield_state.rs`)
- Constants: `attack_tau = 0.04`, `release_tau = 0.07`, `turn_tau = 0.1`, `front_width = 0.45`, `full_tint = 0.35`, `snap_eps = 0.003`.
- Target state machine (`set_target(level, reason, sweep_toward)`):
  - `hidden = coverage * strength < 0.004`.
  - On `level == 0`: retreat along active mode (`target_coverage = 0` if `sweeping`, else `target_strength = 0`).
  - On directional sweep: `sweeping = true`, `target_strength = 1`; if `hidden`, snap `(toward, target_toward)` and `(coverage=0, strength=1)`; if `coverage < 0.98 && dot(toward, sweep_toward) < 0`, set `target_coverage = 0` first to pull back before reversing.
  - On uniform blur: `sweeping = false`; if `hidden`, snap `(coverage=1, strength=0)`; `target_coverage = 1`, `target_strength = level`.
- `front_mask` gradient geometry:
  - `away = (-toward.dx, -toward.dy)`
  - `extent = |away.x| * (width / 2.0) + |away.y| * (height / 2.0)`
  - `band = front_width * 2.0 * extent`
  - `start = extent - coverage * (2.0 * extent + band)`
  - Smootherstep along `[start, start + band]`: `t^3 * (t * (6t - 15) + 10)`.
- `ShieldBadge` visibility: `smoothstep(coverage * strength, 0.8, 0.98)` using `t^2 * (3 - 2t)`.

---

## 4. Windows 11 Platform Subsystems (`sideeye-win`)

### 4.1 Camera & Two-Stage ONNX Inference
- Capture: Media Foundation 640×480 @ 30 fps, adaptive processing throttle (`0.025` s active, `0.09` s resting/empty).
- Stage 1 (`YuNet` ONNX): detects all faces, confidence `>= 0.5`, bounding box area fraction, 5 facial landmarks.
- Stage 2 (`6DRepNet` or `WHENet` ONNX): crops each face box and infers continuous `yaw`, `pitch`, `roll` normalized to SideEye's coordinate convention (`+yaw` = viewer turning left, `+pitch` = viewer tilting down).
- `ort` statically linked (`download-binaries` / static CRT), using inbox `DirectML.dll` Execution Provider with CPU fallback. Models embedded via `include_bytes!`.

### 4.2 Directional Blur Overlay
- One borderless, topmost, click-through overlay window per active monitor (or primary-only when **Multi-monitor** is disabled).
- `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` prevents the overlay from capturing itself during `IDXGIOutputDuplication::AcquireNextFrame`.
- Direct3D 11 compute/pixel shader performs a separable Gaussian blur scaled by `blur_strength * strength` (UI slider `16..90`, default `48`), composites the darker tint (`0.35 * strength`), and blends against the sharp desktop frame using the `frontMask` smootherstep gradient in screen space.
- Direct2D/DirectWrite renders the crisp centered `ShieldBadge` card when `visibility > 0`.

### 4.3 Tray, Popover UI, Hotkeys & Lifecycle
- **Popover**: Borderless rounded dark `egui` + `d3d11` window (`320px` wide) docked cleanly above the Windows taskbar/system tray area, closing on focus loss.
  - Header: Eye icon, "SideEye", live status subtitle, master switch.
  - Camera preview: 4:3 mirrored feed + green (primary) / red (intruder) face boxes + face count pill, or camera-denied guidance button opening Windows Camera Privacy settings (`ms-settings:privacy-webcam`).
  - `YawGauge`: Red/amber/green capsule showing `comfort_zone` and `comfort_zone + fade_distance` over `±60°` with live mirrored needle.
  - Trigger switches: "I look away", "I step away", "Someone else looks".
  - Blur switches & sliders: "Blur sweeps in as I turn", "Multi-monitor", "Start with Windows", Comfort zone (`5..30°`), Fade distance (`5..60°`), Blur strength (`16..90`).
  - Footer: `Recenter`, hotkey hint (`Ctrl+Alt+C · Ctrl+Alt+S`), `Quit`.
- **System lifecycle**: `WTSRegisterSessionNotification` (`WM_WTSSESSION_CHANGE` lock/unlock) and `WM_POWERBROADCAST` (`PBT_APMSUSPEND` / `PBT_APMRESUMEAUTOMATIC`) stop the camera, clear the shield, and reset `ShieldEngine` with `(config, saved_center)` exactly like macOS `AppModel.suspended`.
- **Persistence**: `%LOCALAPPDATA%\SideEye\config.json` for settings + manual `savedCenter`; `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` for "Start with Windows".
