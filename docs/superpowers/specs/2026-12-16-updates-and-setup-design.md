# SideEye Windows: Live Resize Fix, In-App Updater & Windows Setup Wizard Design

**Date:** 2026-12-16  
**Status:** Draft (pending user approval)  
**Target Repo:** https://github.com/DoctorKishor/SideEye-Windows

---

## 1. Intent & Why

Non-technical Windows users expect three things that currently need polish or don't exist yet:
1. **Smooth window resizing:** Dragging a window border currently freezes the UI until mouse release and leaves double-headed resize arrows lingering across a wide interior region.
2. **Hassle-free updates inside the app:** Users shouldn't have to visit GitHub, figure out which file to download, or manually overwrite `sideeye.exe`. SideEye should check GitHub Releases cleanly, display **What's New** release notes, and let them click **Update Now** to download, verify, replace, and relaunch automatically.
3. **A familiar Windows Setup installer (`sideeye-setup.exe`):** A dark-mode graphical wizard that asks in plain English for **Regular Install** (no UAC admin prompt, Start Menu + optional Desktop shortcut + Windows Settings uninstaller) or **Portable Install** (unpacks cleanly into any folder they choose).

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
- Fix `SideEye` window freeze during resize/move modal loops and fix wide/stuck resize cursor behavior.
- Add silent startup update checks (with an explicit **Check automatically for updates** toggle for strict offline privacy) plus a manual **Check for Updates** button.
- Parse GitHub Releases (`api.github.com/repos/DoctorKishor/SideEye-Windows/releases/latest`), compare semantic versions (`semver`), display changelog/What's New text cleanly, verify downloaded `sideeye.exe` SHA-256 against `SHA256SUMS.txt` when present, and atomically swap & relaunch via a tiny self-cleaning Windows helper batch/restart flow.
- Create `crates/sideeye-setup` producing `sideeye-setup.exe`, supporting **Regular Install**, **Portable Install**, Browse Folder dialog, shortcuts, optional **Start with Windows**, finish-screen **Launch SideEye**, and full **Windows Settings → Apps → Installed apps** uninstaller (`sideeye-setup.exe --uninstall`).
- Update CI/CD (`.github/workflows/release.yml` and `docs/signpath-artifact-configuration.xml`) so releases build and SignPath-sign both `sideeye.exe` and `sideeye-setup.exe`.

### Non-Goals
- No telemetry, crash reporting, analytics, or non-GitHub endpoints.
- No elevated `C:\Program Files` UAC installer in v0.2 (per user choice: per-user Regular Install in `%LOCALAPPDATA%\Programs\SideEye`).
- No MSIX Store packaging yet.

### Anti-Goals
- Never break strict offline mode when automatic update checks are turned off.
- Never replace `sideeye.exe` without verifying PE header + SHA-256 checksum (when `SHA256SUMS.txt` is published).
- Portable Install must leave **zero** Start Menu shortcuts, Desktop shortcuts, Run registry entries, or Uninstall registry entries.

---

## 3. Chosen Approaches & Alternatives Considered

- **Setup Installer Approach:**
  - *Chosen:* Native Rust dark-mode GUI wizard crate (`crates/sideeye-setup`) using `egui` + `egui-directx11` + `windows` WinHTTP/COM `ShellLink`/`FileOpenDialog`, embedding release `sideeye.exe`. Matches SideEye's dark look, requires zero external Inno/NSIS dependencies locally or in GitHub Actions, and builds natively in Cargo workspaces.
  - *Alternative rejected:* Inno Setup / NSIS scripts (generic legacy look, requires separate build tooling, awkward dual Regular+Portable switching).
- **Networking & Hashing Approach:**
  - *Chosen:* Windows inbox `WinHTTP` (`Win32_Networking_WinHttp`) + Windows CNG SHA-256 (`Win32_Security_Cryptography` `BCryptHash`), plus `serde_json` (already in workspace). Adds ~0 KB binary overhead, honors Windows system proxy settings automatically, and adds zero extra TLS/crypto crates to audit.
  - *Alternative rejected:* `reqwest` / `ureq` + `rustls` (~1.5–2 MB extra binary size, redundant TLS stack).

---

## 4. Architecture & Component Design

### Component 1: Smooth Live Resize & Clean Cursor (`crates/sideeye-win/src/ui/popover.rs`)
- **Root Causes Confirmed:**
  1. `WNDCLASSW` left `hCursor` as `NULL` and didn't handle `WM_SETCURSOR`, causing Windows to keep the edge `<->` resize cursor stuck across client areas after crossing the border.
  2. `DefWindowProcW` enters a modal loop during `WM_ENTERSIZEMOVE`..`WM_EXITSIZEMOVE`, pausing `app.rs`'s outer loop until mouse release.
- **Fix:**
  - Initialize `WNDCLASSW::hCursor` with `LoadCursorW(None, IDC_ARROW)`.
  - Map `egui` `platform_output.cursor_icon` (`Default`, `PointingHand`, `Text`, etc.) to `HCURSOR` inside `SharedInput`, and handle `WM_SETCURSOR`: when `(lparam.0 & 0xFFFF) as u32 == HTCLIENT`, call `SetCursor(client_cursor)` and return `LRESULT(1)` so cursor always snaps back immediately when leaving the window border; otherwise delegate to `DefWindowProcW`.
  - Cache the latest UI `RenderSnapshot` on `PopoverWindow`, store a safe single-threaded UI-thread pointer on `SharedInput` (cleared on `Drop`), start a `16ms` timer in `WM_ENTERSIZEMOVE` (stopped in `WM_EXITSIZEMOVE`), and redraw immediately on `WM_SIZE` / `WM_TIMER(RESIZE_TIMER_ID)` directly inside the modal resize loop for smooth 60 fps resizing without freezing.

### Component 2: In-App GitHub Updater (`crates/sideeye-win/src/updater.rs`, `settings.rs`, `popover.rs`, `app.rs`)
- **Settings (`settings.rs`):**
  - Add `pub auto_check_updates: bool` (`default = true`, toggleable inside UI under **Updates** for users wanting strict offline behavior).
- **Updater Worker (`updater.rs`):**
  - Pure non-blocking background thread launched at startup (once, ~2s after boot if `auto_check_updates == true`) or when user clicks **Check for Updates**.
  - Fetches `https://api.github.com/repos/DoctorKishor/SideEye-Windows/releases/latest` via `WinHTTP` with `User-Agent: SideEye-Windows/<version>`.
  - Parses JSON fields: `tag_name`, `body` (What's New notes), `html_url`, and `assets` (`sideeye.exe`, `SHA256SUMS.txt`).
  - `semver` comparison (`parse_semver("v0.2.0") > parse_semver(env!("CARGO_PKG_VERSION"))`) cleanly supports `MAJOR.MINOR.PATCH`.
  - Download + Apply flow when user clicks **Update Now**:
    1. Downloads new `sideeye.exe` into `%TEMP%\sideeye-update-<ver>.exe` with live progress percentage.
    2. Downloads `SHA256SUMS.txt` (if present in release assets) and verifies matching SHA-256 via `BCrypt`; rejects file and shows plain-English error if mismatched or not a valid PE (`MZ` header, >1 MB).
    3. Releases mutex & camera cleanly, launches a small silent PowerShell/cmd updater trampoline (`Wait-Process` / retry move old `sideeye.exe` -> `.old` or delete, move `%TEMP%\sideeye-update-<ver>.exe` -> current `sideeye.exe` path, relaunch `sideeye.exe --popover`, delete temp `.old`), and exits current process cleanly via `PostQuitMessage(0)`.
- **UI (`popover.rs`):**
  - **Top Update Banner (only shown when update available or downloading):** Clean accent card showing `"Update available: vX.Y.Z"`, `"What's New"` expandable release notes, and `"Update Now"` / `"Dismiss"` buttons (plus live download progress bar while fetching).
  - **Bottom "Updates" Collapsible / Row:** Shows current version (`v0.1.0`), status (`"Up to date"`, `"Checking..."`, `"vX.Y.Z available"`, or error), **"Check for Updates"** button, expandable **"What's New"** viewer, and toggle **"Check for updates on startup"**.

### Component 3: Windows Setup Wizard (`crates/sideeye-setup/`)
- **Deliverable:** Standalone portable GUI executable `sideeye-setup.exe` (`# [windows_subsystem = "windows"]`), dark-mode `egui` + `egui-directx11` matching SideEye, plus `--uninstall` CLI mode used by Windows **Settings → Apps → Installed apps**.
- **Embedding `sideeye.exe` (`crates/sideeye-setup/build.rs`):**
  - Copies `target/release/sideeye.exe` (or `SIDEEYE_BIN_PATH`) into `OUT_DIR/embedded_sideeye.bin` when present; generates a minimal sentinel stub when absent (so `cargo test --workspace` on clean checkouts compiles cleanly without circular pre-builds) and rejects unbuilt stubs at install runtime cleanly.
- **Wizard Screens (plain, friendly English):**
  1. **Choose Install Type:**
     - **Regular Install (Recommended):** Installs into `%LOCALAPPDATA%\Programs\SideEye\sideeye.exe` + stores copy of uninstaller `%LOCALAPPDATA%\Programs\SideEye\sideeye-uninstall.exe`, creates Start Menu shortcut (`SideEye.lnk`), optional Desktop shortcut, optional **Start SideEye when Windows starts** (`HKCU\...\Run`), and registers `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\SideEye` (`DisplayName`, `DisplayVersion`, `Publisher`, `UninstallString`, `EstimatedSize`).
     - **Portable Install:** Lets user pick or browse (`IFileOpenDialog` + `FOS_PICKFOLDERS`) any destination folder (defaults to `%USERPROFILE%\Desktop\SideEye`), drops only `sideeye.exe` with zero Start Menu / Desktop / Uninstall registry writes.
  2. **Installing Screen:** Stops any running `sideeye.exe` cleanly (using existing single-instance mutex/process shutdown), writes `sideeye.exe`, verifies extracted hash/size, creates chosen shortcuts/registry entries (for Regular mode), reports clear plain-English error if folder isn't writable.
  3. **Finish Screen:** Checkbox **Launch SideEye now** (`--popover` on first launch so user sees camera & setup immediately) + **Finish** button.
- **Uninstall Flow (`sideeye-uninstall.exe --uninstall`):**
  - Simple confirmation dialog (or clean dark-mode 1-screen GUI asking `"Remove SideEye from this PC?"` + checkbox `"Also delete my saved settings and enrolled faces"`), stops running `sideeye.exe`, removes Start Menu & Desktop `.lnk` files, deletes `HKCU\...\Run\SideEye` and `Uninstall\SideEye`, deletes `%LOCALAPPDATA%\Programs\SideEye\sideeye.exe`, optionally deletes `%LOCALAPPDATA%\SideEye`, and schedules self-deletion of `sideeye-uninstall.exe`.

### Component 4: Build & SignPath Workflow Updates
- Add `crates/sideeye-setup` to workspace `Cargo.toml`.
- Update `.github/workflows/ci.yml` (`cargo test --workspace`).
- Update `.github/workflows/release.yml` to build `cargo build --release -p sideeye-win` first, then `cargo build --release -p sideeye-setup`, stage both `dist\sideeye.exe` and `dist\sideeye-setup.exe`, submit both in `sideeye-unsigned`, update `docs/signpath-artifact-configuration.xml` with two `<pe-file>` entries (`sideeye.exe` and `sideeye-setup.exe`), generate `SHA256SUMS.txt` covering both files, and attach both to the GitHub Release!

---

## 5. Verification Plan
- Unit tests for semver parsing & comparison, GitHub Release JSON parsing, `SHA256SUMS.txt` parsing & CNG `BCrypt` SHA-256 verification, cursor/resize state transitions, installer file/shortcut/manifest cleanup logic (using temp dirs).
- Full `cargo test --workspace`, `cargo build --release -p sideeye-win`, and `cargo build --release -p sideeye-setup` producing both `.exe` binaries cleanly.
