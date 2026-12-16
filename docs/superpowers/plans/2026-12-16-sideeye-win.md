# SideEye Windows (`sideeye-win`) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the single-portable-`.exe` Windows 11 SideEye application in `crates/sideeye-win`, integrating embedded ONNX face/head-pose inference (`YuNet` + `WHENet`), Media Foundation webcam capture, DXGI Desktop Duplication + D3D11/DirectComposition directional Gaussian blur + D2D badge, and a system tray + 320px dark `egui`+`d3d11` popover UI.

**Architecture:** `sideeye-win` links against `sideeye-core` for all tracking, calibration, drift, comfort-zone, and easing math. A Win32 message loop owns tray events, global hotkeys, session lock/sleep notifications, the `egui-directx11` popover window, and a 60 Hz overlay render/easing loop, while a dedicated capture+inference worker thread runs Media Foundation + `ort` (DirectML with CPU fallback) and posts `DetectedFace` frames over a channel.

**Tech Stack:** Rust (`edition = "2021"`), `windows = "0.62.2"`, `ort = "2.0.0-rc.15"` (`download-binaries`, `directml`, `ndarray`), `egui = "0.35.0"`, `egui-directx11 = "0.13.0+egui-0.35.0"`, `tray-icon = "0.28.0"`, `serde` / `serde_json`, `winresource`.

**Spec:** [2026-12-16-sideeye-windows-design.md](../specs/2026-12-16-sideeye-windows-design.md)

## Global Constraints

- Single portable `.exe` (`target/release/sideeye.exe`): embed `assets/yunet.onnx` (232 KB) and `assets/whenet.onnx` (17.3 MB) via `include_bytes!`; statically link `ort` (`directml` + CPU fallback, no external `onnxruntime.dll`).
- Releasing the camera completely (`IMFSourceReader` dropped) when paused (`Ctrl+Alt+S` or master toggle off), locked (`WM_WTSSESSION_CHANGE`), or asleep (`WM_POWERBROADCAST`).
- Overlay windows use `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` and `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`.
- `frontMask` directional sweep blends blurred desktop over transparent readable region using Perlin smootherstep (`6t^5 - 15t^4 + 10t^3`).

---

### Task 1: Crate Scaffold, Manifest/Icon Resource, `settings.rs`, and `hotkeys.rs`

**Files:**
- Modify: `Cargo.toml`
- Create: `crates/sideeye-win/Cargo.toml`
- Create: `crates/sideeye-win/build.rs`
- Create: `crates/sideeye-win/app.manifest`
- Create: `crates/sideeye-win/src/settings.rs`
- Create: `crates/sideeye-win/src/hotkeys.rs`
- Create: `crates/sideeye-win/src/main.rs` (minimal entry stub for compiling)

**Interfaces:**
- Produces: `Settings` (`load_from_path`, `save_to_path`, `engine_config`, `sync_autostart`), `HotKeys` (`register_defaults`, `ID_PAUSE`, `ID_RECENTER`).

- [ ] **Step 1:** Update workspace `Cargo.toml` and create `crates/sideeye-win/Cargo.toml`, `build.rs`, `app.manifest`.
- [ ] **Step 2:** Write unit tests in `settings.rs` for default values (`comfort_zone=15`, `fade_distance=35`, `blur_strength=48`, `multi_monitor=true`, `start_with_windows=false`), `engine_config().full_angle == 50.0`, and JSON round-trip with `saved_center`.
- [ ] **Step 3:** Implement `settings.rs` (JSON persistence + `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` registry helper) and `hotkeys.rs` (`RegisterHotKey` for `Ctrl+Alt+S` and `Ctrl+Alt+C`).
- [ ] **Step 4:** Run `cargo test -p sideeye-win settings` and verify PASS.

---

### Task 2: Two-Stage Embedded ONNX Detector (`detector.rs`)

**Files:**
- Create: `crates/sideeye-win/src/detector.rs`
- Assets: `crates/sideeye-win/assets/yunet.onnx`, `crates/sideeye-win/assets/whenet.onnx`

**Interfaces:**
- Produces: `DetectedFace { sample: FaceSample, box_norm: [f32; 4] }`, `FaceDetector::new()`, `FaceDetector::detect(&mut self, rgb: &[u8], width: u32, height: u32) -> Result<Vec<DetectedFace>>`.

- [ ] **Step 1:** Write unit tests in `detector.rs` verifying:
  1) embedded `yunet.onnx` and `whenet.onnx` load via `ort` and match expected input/output tensor metadata,
  2) `YuNet` decoder + NMS filters low confidence (`< 0.5`) and suppresses overlapping boxes,
  3) `WHENet` sign conversion maps `+whenet_yaw -> -sideeye_yaw`, `+whenet_pitch -> -sideeye_pitch`,
  4) end-to-end `detect` runs cleanly on a synthetic `640x480` image buffer.
- [ ] **Step 2:** Implement `FaceDetector` (`ort` DirectML EP with automatic CPU fallback, `YuNet` resize/BGR tensor + multi-stride `8/16/32` decode + NMS, `WHENet` 224×224 RGB `[0..255]` NCHW crop inference).
- [ ] **Step 3:** Run `cargo test -p sideeye-win detector` and verify PASS (and confirm `onnxruntime.dll` is statically linked, not required externally).

---

### Task 3: Media Foundation Webcam Capture (`camera.rs`)

**Files:**
- Create: `crates/sideeye-win/src/camera.rs`

**Interfaces:**
- Produces: `CameraStatus`, `CameraFrame { rgb: Vec<u8>, width: u32, height: u32, time_secs: f64 }`, `CameraCapture` (`start`, `stop`, `set_fast_tracking`, `status`).

- [ ] **Step 1:** Implement Media Foundation webcam enumerator + `IMFSourceReader` (`640x480`, converting `RGB32`/`YUY2`/`NV12` to tightly packed RGB24), adaptive interval throttling (`0.025s` active / `0.09s` resting), and full handle release on `stop()`.
- [ ] **Step 2:** Write unit tests in `camera.rs` for YUY2/NV12/BGRA->RGB24 conversion and adaptive interval math.
- [ ] **Step 3:** Run `cargo test -p sideeye-win camera` and verify PASS.

---

### Task 4: Per-Monitor DXGI + D3D11 + DirectComposition Overlay (`overlay/`)

**Files:**
- Create: `crates/sideeye-win/src/overlay/mod.rs`
- Create: `crates/sideeye-win/src/overlay/duplicator.rs`
- Create: `crates/sideeye-win/src/overlay/renderer.rs`
- Create: `crates/sideeye-win/src/overlay/blur.hlsl`

**Interfaces:**
- Consumes: `sideeye_core::{ShieldState, ShieldReason, SweepDirection, badge_visibility}`.
- Produces: `ShieldOverlayController` (`new`, `set_multi_monitor`, `set_blur_strength`, `set_target`, `tick`, `clear`, `rebuild_monitors`).

- [ ] **Step 1:** Implement `duplicator.rs`: per-`HMONITOR` `IDXGIOutputDuplication` wrapper copying the latest desktop frame into a GPU `ID3D11Texture2D` (handling `ACCESS_LOST` and `WAIT_TIMEOUT`).
- [ ] **Step 2:** Implement `blur.hlsl` + `renderer.rs`: D3D11 device, DirectComposition visual tree (`DXGI_ALPHA_MODE_PREMULTIPLIED`), two-pass separable Gaussian blur shader scaled by `blur_strength * strength`, directional `frontMask` smootherstep blend (transparent where readable, blurred+tinted where covered), and D2D/DirectWrite centered `ShieldBadge` card.
- [ ] **Step 3:** Implement `overlay/mod.rs`: `EnumDisplayMonitors`, click-through `WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` windows with `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`, driving `ShieldState` at 60 Hz.
- [ ] **Step 4:** Verify `cargo check -p sideeye-win` compiles with zero errors.

---

### Task 5: System Tray, 320px `egui`+`d3d11` Popover, App Coordinator & Entry (`ui/`, `app.rs`, `main.rs`)

**Files:**
- Create: `crates/sideeye-win/src/ui/mod.rs`
- Create: `crates/sideeye-win/src/ui/tray.rs`
- Create: `crates/sideeye-win/src/ui/popover.rs`
- Create: `crates/sideeye-win/src/app.rs`
- Modify: `crates/sideeye-win/src/main.rs`

**Interfaces:**
- Consumes: `sideeye_core::*`, `settings`, `camera`, `detector`, `overlay`, `hotkeys`.
- Produces: Complete Windows tray application with docked 320px rounded dark `egui`+`d3d11` popover, live 4:3 mirrored webcam texture + green/red face boxes, `YawGauge`, all switches & sliders, `Recenter`/`Pause`/`Quit`, `--demo` and `--log` flags, and session lock/sleep handling.

- [ ] **Step 1:** Implement `ui/tray.rs` (procedural crisp 32×32 RGBA tray icons per status + `tray-icon` menu/click events).
- [ ] **Step 2:** Implement `ui/popover.rs` (borderless `egui-directx11` Win32 popup docked above tray work area, `DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND`, all widgets matching macOS + Multi-monitor & Start with Windows toggles).
- [ ] **Step 3:** Implement `app.rs` & `main.rs` (single-instance mutex, `WTSRegisterSessionNotification`, `WM_WTSSESSION_CHANGE`, `WM_POWERBROADCAST`, `--demo`, `--log`, `Ctrl+Alt+S`/`Ctrl+Alt+C`, 60 Hz overlay + popover loop).

---

### Task 6: Release Build & Verification

- [ ] **Step 1:** Run `cargo test --workspace`.
- [ ] **Step 2:** Run `cargo build --release -p sideeye-win`.
- [ ] **Step 3:** Verify `target/release/sideeye.exe` exists, inspect PE imports (`dumpbin /dependents` or PE parser) to confirm zero non-inbox DLL dependencies (`onnxruntime.dll` is NOT imported), and commit clean history.
