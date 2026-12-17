<div align="center">

<img src="docs/assets/icon.png" alt="SideEye for Windows icon" width="144" height="144" />

# SideEye for Windows

**A lightweight, native Windows 11 privacy shield powered by the webcam you already have.**

*Your screen automatically frosted-blurs the moment you look away, step away, or someone peeks over your shoulder — with 100% on-device AI.*

<p>
  <a href="https://github.com/DoctorKishor/SideEye-Windows/releases/latest">
    <img src="https://img.shields.io/github/v/release/DoctorKishor/SideEye-Windows?style=for-the-badge&color=2e7ddc&label=Release" alt="Latest Release" />
  </a>
  <img src="https://img.shields.io/badge/Platform-Windows%2011%20x64-0078D4?style=for-the-badge&logo=windows11&logoColor=white" alt="Windows 11" />
  <img src="https://img.shields.io/badge/Built%20with-Rust%20%2B%20D3D11-f74c00?style=for-the-badge&logo=rust&logoColor=white" alt="Built with Rust" />
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-MIT-34c759?style=for-the-badge" alt="MIT License" />
  </a>
</p>

<p>
  <a href="https://github.com/DoctorKishor/SideEye-Windows/releases/latest/download/sideeye-setup.exe"><strong>Download Setup Wizard (<code>sideeye-setup.exe</code>)</strong></a>
  &nbsp;&bull;&nbsp;
  <a href="https://github.com/DoctorKishor/SideEye-Windows/releases/latest/download/sideeye.exe"><strong>Download Portable (<code>sideeye.exe</code>)</strong></a>
  &nbsp;&bull;&nbsp;
  <a href="https://github.com/ishmael07/SideEye">Inspired by macOS SideEye</a>
</p>

</div>

---

## Why SideEye?

Working in coffee shops, open offices, trains, or flights shouldn't mean constantly tilting your laptop away from curious eyes. **SideEye for Windows** brings the clean, effortless privacy experience of [ishmael07/SideEye](https://github.com/ishmael07/SideEye) to native **Windows 11** in Rust.

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>Directional Frosted Sweep</h3>
      A smooth <strong>Direct3D 11 + DirectComposition</strong> frosted glass blur sweeps across from the side you turn away from — keeping the half you're still glancing at crisp and readable (<em>Blur sweeps in as I turn</em>).
    </td>
    <td width="50%" valign="top">
      <h3>Smart Passerby Filtering</h3>
      Detects when someone walks up behind your screen, while filtering out tiny background faces, sideways walkers, and brief foot traffic using configurable <strong>proximity</strong>, <strong>3D gaze cone</strong>, and <strong>dwell delay</strong> controls.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>Authorized Faces Only</h3>
      Optionally enroll trusted profiles locally using <strong>MobileFaceNet</strong> embeddings. Unknown viewers lock the screen automatically, with a 3-frame grace buffer and instant <code>Ctrl+Alt+U</code> emergency unlock.
    </td>
    <td width="50%" valign="top">
      <h3>Walk-Away Lock &amp; Hardware Release</h3>
      Blurs the full display when you step away, and completely releases your webcam hardware (LED turns off) when paused, minimized from protection, or when Windows locks (<code>Win+L</code>).
    </td>
  </tr>
</table>

---

## Install

Requires **Windows 11 (64-bit)** and a webcam. No accounts, no subscriptions, and zero external runtimes.

### Option A — Setup Wizard *(Recommended)*

Download **[`sideeye-setup.exe`](https://github.com/DoctorKishor/SideEye-Windows/releases/latest/download/sideeye-setup.exe)** and choose how you'd like to install:

- **Regular Install:** Installs per-user to `%LOCALAPPDATA%\Programs\SideEye` (no Administrator prompt), creates a **Start Menu** shortcut, optional **Desktop** shortcut, optional **Start with Windows**, and integrates cleanly into **Windows Settings → Apps → Installed apps** for one-click uninstalling.
- **Portable Install:** Extracts a single standalone `sideeye.exe` into any folder or USB drive you choose — zero changes to menus, startup, or the registry.

### Option B — Standalone Portable `.exe`

Download **[`sideeye.exe`](https://github.com/DoctorKishor/SideEye-Windows/releases/latest/download/sideeye.exe)** directly, move it to any permanent folder (e.g. `C:\Tools\SideEye\sideeye.exe`), and double-click to launch into the system tray.

- Built-in **Updates** notifies you inside the window with expandable **What's New** release notes, verifies downloads against `SHA256SUMS.txt`, and updates in one click. Turn off **Check for updates on startup** for strict offline use.

> [!NOTE]
> **Windows Defender SmartScreen notice:** Before code-signing certificates / SignPath clearance are finalized, Windows may prompt *"Windows protected your PC"* on the first run of a newly downloaded `.exe`. Click **More info → Run anyway** (or right-click the file → **Properties → Unblock**). Every release includes verifiable hashes in `SHA256SUMS.txt`.

---

## Controls & Shortcuts

| Control / Shortcut | Default | What it does |
|---|---|---|
| **Tray Icon (Left-click)** | — | Opens, restores, or hides the SideEye control window |
| **Tray Icon (Right-click)** | — | Quick toggle for Pause/Resume, Recenter, Authorized Faces Only, Quit |
| **Window Close (`X`)** | — | Hides to the tray (0 fps UI idle) while privacy protection keeps running |
| **Recenter** | `Ctrl+Alt+C` | Adopts your current sitting angle immediately |
| **Pause / Release Camera** | `Ctrl+Alt+S` | Pauses protection and releases the webcam handle |
| **Emergency Unlock** | `Ctrl+Alt+U` | Immediately turns off *Authorized faces only* and clears lockout |
| **Shortcuts Panel** | Click to record | Remap any global shortcut (`Esc` cancels recording) |
| **Reset Defaults** | Footer button | Restores default toggles, sliders, and shortcuts (keeps enrolled faces) |

### Tuning Public-Space Sensitivity

Expand **Shoulder-surf sensitivity** beneath *Someone else looks* to customize how busy environments are handled:

- **Min proximity** (`0.5%` – `5.0%`, default `Close ~1.8% of frame`): Minimum face size required to trigger.
- **Gaze angle cone** (`±15°` – `±65°`, default `±32° Direct`): Uses local 3D head pose (`WHENet`); sideways passersby render as muted gray `Passerby` boxes and won't blur your screen.
- **Dwell delay** (`0.1s` – `2.5s`, default `0.8s Quick`): Time someone must remain looking inside the gaze cone before blurring.

---

## Privacy & Architecture

- **100% On-Device AI:** Runs embedded `YuNet` (`320x320` landmark-gated), `WHENet` 3D head pose, and `MobileFaceNet` embeddings strictly on local CPU via ONNX Runtime — zero frames ever touch disk or network. See [PRIVACY.md](PRIVACY.md).
- **Numeric Face Profiles Only:** Enrolled profiles save L2-normalized vectors in `%LOCALAPPDATA%\SideEye\authorized_faces.json` — never photos.
- **Self-Excluding Capture:** Uses `WDA_EXCLUDEFROMCAPTURE` + DXGI Desktop Duplication so the frosted overlay never feeds back into itself, with zero screen capture work performed when the shield is clear.
- **Optional Update Check Only:** When enabled, checks GitHub Releases over HTTPS (`WinHTTP`) and verifies SHA-256 checksums (`BCrypt`). Zero telemetry or analytics; toggle off anytime in **Updates**.

| Crate | Purpose |
|---|---|
| [`crates/sideeye-core`](crates/sideeye-core) | Deterministic shield engine: 1-Euro & median-3 smoothing, comfort zone + hysteresis, auto-calibration, posture drift, passerby filtering, smootherstep directional mask math |
| [`crates/sideeye-win`](crates/sideeye-win) | Native Windows 11 app: Media Foundation webcam, embedded ONNX pipeline, D3D11/DirectComposition frosted overlay, resizable dark `egui` UI, tray controller, `WinHTTP` + `BCrypt` updater |
| [`crates/sideeye-setup`](crates/sideeye-setup) | Dark-mode Windows Setup & Uninstall wizard embedding `sideeye.exe` for **Regular** and **Portable** installs |

---

## Code Signing Policy

Free code signing provided by [SignPath.io](https://signpath.io), certificate by [SignPath Foundation](https://signpath.org) *(application pending approval; unsigned releases include verifiable `SHA256SUMS.txt` checksums until approved)*.

- **Team Roles:** Author / Committer / Reviewer / Release Approver — [`@DoctorKishor`](https://github.com/DoctorKishor)
- **Governance & Policies:** [Privacy Policy](PRIVACY.md) &bull; [Security & Signing Policy](SECURITY.md) &bull; [Code of Conduct](CODE_OF_CONDUCT.md) &bull; [Contributing](CONTRIBUTING.md)

---

## Build from Source

Requires the **Rust toolchain (`msvc`)** and **Visual Studio Build Tools / Windows 11 SDK**:

```powershell
# Run full workspace unit & integration tests
cargo test --workspace

# Build release executable and Setup Wizard (build sideeye-win first)
cargo build --release -p sideeye-win
cargo build --release -p sideeye-setup
# Outputs: target\release\sideeye.exe and target\release\sideeye-setup.exe
```

Useful development flags for `sideeye.exe`:
- `--popover` — open the control window immediately on launch
- `--demo` — replay a scripted 20-second sweep and intruder sequence
- `--log` — write frame tracking metrics to `%LOCALAPPDATA%\SideEye\tracking.log`

---

<div align="center">
  <sub>Inspired by <a href="https://github.com/ishmael07/SideEye">ishmael07/SideEye</a> &bull; Built for Windows 11 &bull; <a href="LICENSE">MIT License</a> &bull; <a href="PRIVACY.md">Privacy Policy</a> &bull; <a href="CODE_OF_CONDUCT.md">Code of Conduct</a></sub>
</div>
