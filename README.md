# SideEye for Windows 👀

**A lightweight, native Windows 11 privacy screen that uses the webcam you already have.** Built in Rust as a single portable `.exe`, inspired by the original macOS app **[ishmael07/SideEye](https://github.com/ishmael07/SideEye)**.

Your screen blurs automatically when:

- **You look away:** A Direct3D 11 / DirectComposition frosted blur sweeps in from the side you turned away from, keeping the half you are still looking at readable (`Blur sweeps in as I turn`).
- **You walk away:** No face in frame, full screen shield.
- **Someone else looks:** Detects shoulder-surfers behind you, with configurable proximity, gaze angle cone, and dwell-delay filters so casual passersby in public spaces are ignored.
- **Authorized faces only (optional):** Enroll one or more authorized face profiles locally (`MobileFaceNet`) so unknown viewers lock the screen, with `Ctrl+Alt+U` emergency unlock and automatic failsafes.

No account, no subscription, no internet access. Free and open source (MIT).

**[Download Latest Release](https://github.com/DoctorKishor/SideEye-Windows/releases/latest)**

---

## Install

Requires **Windows 11** (64-bit) with a webcam. Works as a **single portable `.exe`** — no installer required.

1. Download [`sideeye.exe`](https://github.com/DoctorKishor/SideEye-Windows/releases/latest/download/sideeye.exe).
2. Move it to a permanent folder (for example `C:\Tools\SideEye\sideeye.exe`).
3. Double-click `sideeye.exe` to launch:
   - SideEye appears in the **system tray** (eye icon). Left-click the tray icon to open or restore the control window.
   - Inside the settings window, turn on **Start with Windows** if you want it to launch quietly in the system tray at Windows sign-in (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, no admin rights needed).
   - If you move `sideeye.exe` to another folder later, toggle **Start with Windows** off and back on once to update the saved path.

> [!NOTE]
> **SmartScreen notice on unsigned builds:** Until releases are code-signed via SignPath Foundation / WDSI clearance, Windows Defender SmartScreen may show *"Windows protected your PC"* on the first launch of a browser download. Click **More info → Run anyway** (or right-click `sideeye.exe` → **Properties → Unblock**).

---

## Use & Controls

| Action / Control | Default | Description |
|---|---|---|
| **System tray icon (Left-click)** | — | Open, restore, or hide the SideEye window |
| **System tray icon (Right-click)** | — | Quick menu: Pause/Resume, Recenter, Authorized Faces Only, Quit |
| **Window close (`X`)** | — | Hides to the system tray (0 fps UI idle) while protection stays active |
| **Recenter** | `Ctrl+Alt+C` | Look straight at your screen and press to adopt current pose |
| **Pause / Release Camera** | `Ctrl+Alt+S` | Pauses protection and releases the webcam handle (LED turns off) |
| **Emergency Unlock** | `Ctrl+Alt+U` | Immediately disables *Authorized faces only* and clears lockout |
| **Shortcuts panel** | Click to record | Remap any of the 3 global shortcuts (`Esc` cancels recording) |
| **Reset Defaults button** | — | Restores all toggles, sliders, and shortcuts (preserves enrolled faces) |

SideEye calibrates automatically during the first second you face the screen, and slowly adapts to gradual posture shifts while you stay within your comfort zone.

### Shoulder-Surf Sensitivity (Passerby Filtering)

Expand **Shoulder-surf sensitivity** under *Someone else looks* to tune public-space filtering:

- **Min proximity (`0.5%` – `5.0%` of frame, default `Close ~1.8%`):** Ignores small distant background faces.
- **Gaze angle cone (`±15°` – `±65°`, default `±32° Direct`):** Uses 3D head pose (`WHENet`) on close secondary faces; people walking past sideways or looking down at a phone are marked as muted gray `"Passerby"` boxes instead of triggering the shield.
- **Dwell delay (`0.1s` – `2.5s`, default `0.8s Quick`):** Requires sustained presence within the gaze cone before blurring.

---

## Privacy

- **100% on-device AI:** Runs embedded ONNX models locally on CPU (`YuNet` + `WHENet` + `MobileFaceNet` via ONNX Runtime).
- **Zero telemetry or network code:** Camera frames live briefly in RAM and are never written to disk or sent anywhere.
- **Numeric face embeddings only:** Enrolled profiles save L2-normalized 128-D vectors in `%LOCALAPPDATA%\SideEye\authorized_faces.json` — never raw photos.
- **Camera hardware release:** Pausing, locking Windows (`Win+L`), or system sleep stops Media Foundation capture cleanly so your webcam LED turns off.
- **Self-excluding blur overlay:** Uses `WDA_EXCLUDEFROMCAPTURE` + DXGI Desktop Duplication so the blurred overlay itself never causes capture feedback.

---

## Architecture

- [`crates/sideeye-core`](crates/sideeye-core): Pure, deterministic Rust state machine (`ShieldEngine`, `ShieldState`, 1-Euro & median-3 smoothing, comfort zone + hysteresis, auto-calibration, posture drift, passerby cone & dwell logic, directional smootherstep mask math) with unit & integration tests.
- [`crates/sideeye-win`](crates/sideeye-win): Native Windows 11 application:
  - Media Foundation (`640x480`) capture with adaptive cadence (`30 fps` active / `8 fps` centered idle)
  - Embedded ONNX pipeline (`YuNet 320x320` + landmark-gated `WHENet` 3D pose + `MobileFaceNet` alignment/embeddings) with zero-arena CPU execution
  - Per-monitor click-through D3D11 + DirectComposition Gaussian blur & Direct2D Shield Badge with zero-work idle cutoff
  - DPI-aware resizable dark-mode Windows UI (`egui` + `egui-directx11`) + system tray + customizable `RegisterHotKey` manager

---

## Build from Source

Requires the Rust toolchain (`msvc` target) and **Visual Studio Build Tools / Windows 11 SDK**:

```powershell
# Run all workspace unit & integration tests
cargo test --workspace

# Build standalone portable release executable
cargo build --release -p sideeye-win
# Output: target\release\sideeye.exe
```

Useful CLI flags during testing:

- `--popover` — open the control window immediately on launch
- `--demo` — sweep the directional blur & shield states without accessing the camera
- `--log` — append per-frame pose and shield level diagnostics to `%LOCALAPPDATA%\SideEye\SideEye.log`

---

## Code Signing Policy

Free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/) *(application in progress for official releases built strictly via GitHub Actions on GitHub-hosted runners)*. See [SECURITY.md](SECURITY.md) for verification and security reporting details.

---

## Credits and License

- Inspired by **[ishmael07/SideEye](https://github.com/ishmael07/SideEye)** (the original open-source macOS app by `@ishmael07` whose UX, state machine, and directional blur design served as the blueprint for this native Windows port).
- Licensed under the **MIT License** — see [LICENSE](LICENSE).
- Embedded ONNX models: `YuNet` (OpenCV Zoo), `WHENet` (3D head-pose estimation), and `MobileFaceNet` (Qualcomm AI Hub).
