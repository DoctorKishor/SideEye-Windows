# Live Resize Fix, In-App Updater & Windows Setup Wizard Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Fix the window resize freeze and stuck resize cursor, add GitHub Releases update checking/What's New/self-update inside `sideeye`, and build a standalone dark-mode Windows Setup & Uninstall wizard (`sideeye-setup.exe`).

**Architecture:** Fix cursor class + `WM_SETCURSOR` + modal `WM_ENTERSIZEMOVE`/`WM_TIMER` snapshot rendering inside `sideeye-win`; implement pure WinHTTP + CNG SHA-256 updater logic in `crates/sideeye-win/src/updater.rs` wired cleanly to `settings.rs`, `ui/popover.rs`, and `app.rs`; add `crates/sideeye-setup` (egui + D3D11) embedding release `sideeye.exe` for Regular (per-user Apps & Features + Start Menu/Desktop shortcuts) and Portable installs plus `--uninstall`, and update CI/SignPath workflows.

**Tech Stack:** Rust (`stable-x86_64-pc-windows-msvc`), `windows` `0.62.2` (`Win32_Networking_WinHttp`, `Win32_Security_Cryptography`, `Win32_UI_Shell`, `Win32_System_Registry`, `Win32_UI_WindowsAndMessaging`), `egui 0.35.0`, `egui-directx11 0.13.0`, `serde_json`.

**Spec:** `docs/superpowers/specs/2026-12-16-updates-and-setup-design.md`

## Global Constraints
- `with_arena_allocator(false)` and `with_memory_pattern(false)` on all ORT sessions remain untouched.
- Strict offline opt-out: when `auto_check_updates == false`, zero automatic network calls occur on startup.
- Portable Install via `sideeye-setup.exe` creates zero Start Menu shortcuts, Desktop shortcuts, Run entries, or Uninstall entries.
- `cargo test --workspace` must pass cleanly from a fresh checkout even before `target/release/sideeye.exe` has been built.

## Review Focus
- Hovering off the outer border back into client area must reset the cursor immediately (`WM_SETCURSOR` + `HTCLIENT`) while retaining `IDC_HAND` / `IDC_IBEAM` on interactive egui widgets.
- Dragging any corner/edge must re-render smoothly inside the Win32 modal `WM_ENTERSIZEMOVE`..`WM_EXITSIZEMOVE` loop without borrowing conflicts or SwapChain `ResizeBuffers` errors.
- Malformed/incomplete GitHub JSON, missing `SHA256SUMS.txt` match, or HTTP failure must cleanly surface a plain-English message without modifying `sideeye.exe`.
- Re-running Regular Install or In-App Update while an older `sideeye.exe` is running must cleanly terminate the old instance before writing the new binary.
- Running `cargo test --workspace` without pre-built `target/release/sideeye.exe` must succeed, while runtime install checks reject placeholder stubs cleanly.

---

### Task 1: Fix Window Resize Cursor & Live Drag Redraw (`sideeye-win`)

**Files:**
- Modify: `crates/sideeye-win/src/ui/popover.rs`
- Test: `crates/sideeye-win/src/ui/popover.rs` (`mod tests`)

**Interfaces:**
- Produces: `PopoverWindow::render` caching `RenderSnapshot`, `PopoverWindow::render_cached_snapshot()`, `egui_cursor_to_hcursor(CursorIcon) -> HCURSOR`, `WNDCLASSW::hCursor = LoadCursorW(None, IDC_ARROW)`, `WM_SETCURSOR`, `WM_ENTERSIZEMOVE`, `WM_EXITSIZEMOVE`, `WM_TIMER(RESIZE_TIMER_ID)`.

- [ ] **Step 1: Write failing test for cached snapshot live resize & cursor tracking**
  - Add assertion in `popover.rs` `tests::live_resize_snapshot_and_cursor_mapping`:
    - Check `egui_cursor_to_win32_id(egui::CursorIcon::Default)` vs `PointingHand` vs `Text` vs `ResizeHorizontal`.
    - Create `PopoverWindow`, render once, simulate `WM_SIZE` / `render_cached_snapshot()` at a new size -> verify `current_phys_size` updates, `rtv.is_some()`, and `cached_snapshot.is_some()` without calling full `render(...)`.
- [ ] **Step 2: Run test to verify failure**
  - Run: `cargo test -p sideeye-win live_resize_snapshot_and_cursor_mapping` -> Expected: FAIL (symbols missing).
- [ ] **Step 3: Implement `WNDCLASSW::hCursor`, `WM_SETCURSOR`, `RenderSnapshot`, `render_cached_snapshot()`, and modal timer (`WM_ENTERSIZEMOVE`/`WM_EXITSIZEMOVE`/`WM_TIMER`)**
  - Store `redraw_ptr: Option<*mut PopoverWindow>` in `SharedInput` (set in `show()` / before `PeekMessageW`, cleared in `Drop`), update `client_cursor` from `full_output.platform_output.cursor_icon`, and invoke `resize_swapchain` + `render_cached_snapshot()` live on `WM_SIZE` / `WM_TIMER(1)`.
- [ ] **Step 4: Run test to verify pass & commit**
  - Run: `cargo test -p sideeye-win popover` -> Expected: PASS.
  - Commit: `fix(ui): smooth live redraw during window resize and reset cursor on client area`.

---

### Task 2: Add GitHub Releases Updater Backend & Verification (`sideeye-win`)

**Files:**
- Modify: `crates/sideeye-win/Cargo.toml` (enable `Win32_Networking_WinHttp`, `Win32_Security_Cryptography`)
- Create: `crates/sideeye-win/src/updater.rs`
- Modify: `crates/sideeye-win/src/main.rs` (`pub mod updater;`)
- Modify: `crates/sideeye-win/src/settings.rs` (`auto_check_updates: bool`, default `true`)

**Interfaces:**
- Produces:
  - `updater::ReleaseInfo { tag, version, notes, html_url, exe_url, exe_size, sums_url }`
  - `updater::parse_semver(&str) -> Option<(u64, u64, u64)>`
  - `updater::is_newer_version(latest: &str, current: &str) -> bool`
  - `updater::parse_release_json(json: &str) -> Result<ReleaseInfo, String>`
  - `updater::parse_sha256sums(txt: &str, filename: &str) -> Option<String>`
  - `updater::sha256_hex(bytes: &[u8]) -> Result<String, String>`
  - `updater::spawn_check_thread() -> Receiver<UpdateEvent>`
  - `updater::spawn_download_thread(ReleaseInfo) -> Receiver<UpdateEvent>`
  - `updater::launch_self_replace_and_relaunch(staged_exe: &Path, target_exe: &Path) -> Result<(), String>`

- [ ] **Step 1: Write failing tests in `updater.rs` & `settings.rs`**
  - Test `is_newer_version`: `("v0.2.0", "0.1.0") == true`, `("v0.1.0", "0.1.0") == false`, `("v0.1.1", "0.1.0") == true`.
  - Test `parse_release_json`: extracts `tag_name`, `body`, `sideeye.exe`, and `SHA256SUMS.txt` download URLs.
  - Test `parse_sha256sums` and `sha256_hex(b"abc")` == `"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"`.
  - Test `Settings::default().auto_check_updates == true`.
- [ ] **Step 2: Run test to verify failure**
  - Run: `cargo test -p sideeye-win updater` -> Expected: FAIL (`updater` not found).
- [ ] **Step 3: Implement `crates/sideeye-win/src/updater.rs` using WinHTTP + CNG `BCrypt` + settings field**
- [ ] **Step 4: Run test to verify pass & commit**
  - Run: `cargo test -p sideeye-win` -> Expected: PASS.
  - Commit: `feat(win): add GitHub Releases update checker, SHA-256 verification, and self-relauncher`.

---

### Task 3: Wire In-App Update Banner, What's New UI & Startup Check (`sideeye-win`)

**Files:**
- Modify: `crates/sideeye-win/src/ui/popover.rs`
- Modify: `crates/sideeye-win/src/app.rs`

**Interfaces:**
- Consumes: `updater::{UpdateEvent, ReleaseInfo, spawn_check_thread, spawn_download_thread, launch_self_replace_and_relaunch}` and `Settings::auto_check_updates`.
- Produces: Top update banner when update ready/downloading + expandable What's New + **Updates** section (`Check for updates on startup`, `Check for Updates`, `Update Now`).

- [ ] **Step 1: Write failing UI state test in `popover.rs`**
  - Test rendering `PopoverWindow` with `UpdateState::Available(ReleaseInfo)` showing What's New notes without panic and firing `actions.start_update` / `actions.check_updates` cleanly.
- [ ] **Step 2: Run test to verify failure**
  - Run: `cargo test -p sideeye-win popover` -> Expected: FAIL.
- [ ] **Step 3: Add `UpdateUiState` banner + bottom Updates collapsible UI in `popover.rs` and non-blocking check/download/restart orchestration in `app.rs`**
- [ ] **Step 4: Run tests & commit**
  - Run: `cargo test --workspace` -> Expected: PASS.
  - Commit: `feat(ui,app): integrate in-app update banner, What's New viewer, and one-click updater`.

---

### Task 4: Create Dark-Mode Windows Setup & Uninstall Wizard (`crates/sideeye-setup`)

**Files:**
- Modify: `Cargo.toml` (add `"crates/sideeye-setup"` to workspace members)
- Create: `crates/sideeye-setup/Cargo.toml`
- Create: `crates/sideeye-setup/build.rs`
- Create: `crates/sideeye-setup/app.manifest`
- Create: `crates/sideeye-setup/src/main.rs`
- Create: `crates/sideeye-setup/src/installer.rs`

**Interfaces:**
- Produces:
  - `installer::InstallMode::{Regular, Portable}`
  - `installer::InstallConfig { mode, target_dir, create_desktop_shortcut, start_with_windows, launch_after }`
  - `installer::validate_pe_payload(bytes: &[u8]) -> Result<(), String>`
  - `installer::perform_install(cfg: &InstallConfig, exe_bytes: &[u8], setup_exe_path: Option<&Path>, write_registry: bool) -> Result<PathBuf, String>`
  - `installer::perform_uninstall(install_dir: &Path, delete_user_data: bool, user_data_dir: Option<&Path>, clear_registry: bool) -> Result<(), String>`
  - `create_shortcut(lnk_path, target_exe, description)` via COM `ShellLink` + `IPersistFile`
  - `pick_folder_dialog(owner: HWND) -> Option<PathBuf>` via COM `FileOpenDialog` (`FOS_PICKFOLDERS`)
  - D3D11 + `egui` dark-mode Setup UI (`Choose Mode -> Regular/Portable Options -> Installing -> Finish` + `--uninstall` screen).

- [ ] **Step 1: Write failing tests in `crates/sideeye-setup/src/installer.rs`**
  - Test `validate_pe_payload` rejects stub/corrupt bytes and accepts `"MZ"` buffer >= threshold.
  - Test `perform_install` in `Portable` mode writes `sideeye.exe` cleanly into temp dir.
  - Test `perform_install` in `Regular` mode writes both `sideeye.exe` and `sideeye-uninstall.exe`, and `perform_uninstall` removes them cleanly (with `delete_user_data: false` keeping mock `authorized_faces.json` vs `true` deleting it).
- [ ] **Step 2: Run test to verify failure**
  - Run: `cargo test -p sideeye-setup` -> Expected: FAIL (crate doesn't exist yet).
- [ ] **Step 3: Implement `crates/sideeye-setup` (`Cargo.toml`, `build.rs`, `app.manifest`, `installer.rs`, `main.rs`)**
- [ ] **Step 4: Run test to verify pass & commit**
  - Run: `cargo test --workspace` -> Expected: PASS.
  - Commit: `feat(setup): add dark-mode Windows Regular/Portable setup & uninstaller wizard`.

---

### Task 5: Update GitHub Release & SignPath Artifacts Workflow, Build & Verify

**Files:**
- Modify: `.github/workflows/release.yml`
- Modify: `docs/signpath-artifact-configuration.xml`

- [ ] **Step 1: Update `release.yml` to build `sideeye-win` then `sideeye-setup`, stage both `sideeye.exe` and `sideeye-setup.exe`, compute combined `SHA256SUMS.txt`, and update `signpath-artifact-configuration.xml` for both PE files**
- [ ] **Step 2: Run full `cargo test --workspace`**
  - Expected: 0 failures.
- [ ] **Step 3: Build release binaries in order**
  - Run: `cargo build --release -p sideeye-win; cargo build --release -p sideeye-setup`
  - Expected: `target\release\sideeye.exe` and `target\release\sideeye-setup.exe` built cleanly, with `sideeye-setup.exe` embedding the newly built `sideeye.exe`.
- [ ] **Step 4: Commit workflow updates**
  - Commit: `ci(release): build and SignPath-sign sideeye-setup.exe alongside sideeye.exe`.
