# Privacy Policy — SideEye for Windows

**Effective Date:** December 16, 2026  
**Repository:** [DoctorKishor/SideEye-Windows](https://github.com/DoctorKishor/SideEye-Windows)  
**Maintainer:** Kishor Anbazhakan (`@DoctorKishor`)

SideEye for Windows is designed to protect your visual privacy while keeping your personal biometric and camera data strictly under your control.

---

## 1. Webcam & Video Frame Processing

- **100% On-Device Processing:** All webcam frames captured by SideEye are processed strictly locally in memory on your PC's CPU using embedded ONNX models (`YuNet`, `WHENet`, and `MobileFaceNet`).
- **Zero Recording or Uploads:** Raw camera frames and video streams are never written to disk, logged, shared with third parties, or transmitted over any network.
- **Immediate Hardware Release:** When you pause SideEye (`Ctrl+Alt+S` or the Pause toggle), turn protection off, or lock/sleep Windows (`Win+L`), the Media Foundation camera handle is closed immediately so the camera LED turns off.

---

## 2. Screen Capture & Blur Overlay

- When protection activates, SideEye captures screen frames via Windows DXGI Desktop Duplication strictly inside local GPU/D3D11 textures to render the frosted blur overlay.
- Screen images are never saved to disk or transmitted externally. When the screen is clear, desktop frame acquisition is paused completely.

---

## 3. Local Data Stored on Your PC

SideEye stores only minimal configuration and optional biometric templates inside your local Windows user profile folder (`%LOCALAPPDATA%\SideEye\`):

| File | Purpose | Contents |
|---|---|---|
| `config.json` | App preferences | Comfort zone, fade distance, blur strength, hotkeys, and feature toggles (including `auto_check_updates`) |
| `authorized_faces.json` | Optional *Authorized faces only* | Display labels (e.g., `Face 1`) and 128-D L2-normalized numeric embedding vectors — **never photos or raw face images** |
| `tracking.log` *(optional)* | Diagnostics only when launched with `--log` | Numeric head-pose angles and shield states — never images or frames |

You can remove `authorized_faces.json` anytime using **Clear All** inside the app, or remove all local settings and profiles using **Uninstall** in Windows Settings (`sideeye-uninstall.exe --uninstall`) by checking the option to delete user preferences.

---

## 4. Network Requests (Optional Update Checker)

Starting in `v0.2.0`, SideEye includes an optional in-app update checker using Windows `WinHTTP`:

- **What it connects to:** Read-only HTTPS `GET` requests to `https://api.github.com/repos/DoctorKishor/SideEye-Windows/releases/latest` and GitHub Release asset URLs (`sideeye.exe`, `SHA256SUMS.txt`).
- **What is sent:** Standard HTTP headers only (`User-Agent: SideEye-Windows/<version>`). **No telemetry, analytics, crash dumps, identifiers, camera data, or usage statistics are collected or sent.**
- **How to disable completely:** Turn off **Check for updates on startup** under the **Updates** section (sets `auto_check_updates: false` in `config.json`). When disabled, SideEye performs zero background network connections.

---

## 5. Questions & Contact

If you have questions about this Privacy Policy, please open an issue or review the source code at [github.com/DoctorKishor/SideEye-Windows](https://github.com/DoctorKishor/SideEye-Windows). For security concerns, see [SECURITY.md](SECURITY.md).
