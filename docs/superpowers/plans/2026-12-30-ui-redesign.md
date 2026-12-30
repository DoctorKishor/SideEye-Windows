# SideEye UI Redesign Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Redesign SideEye's main desktop window (`sideeye-win`) into a polished, Linear/shadcn-inspired dark utility UI with zero extra CPU, RAM, dependencies, or binary bloat.

**Architecture:** Extract all design tokens, Windows inbox static-font loading (`segoeui.ttf` / `consola.ttf`), and reusable vector primitives (card container, hairline divider, section header, custom toggle switch, custom precision slider, disclosure row, styled button, keycap chip) into a new focused module `crates/sideeye-win/src/ui/theme.rs`, then recompose `crates/sideeye-win/src/ui/popover.rs` around grouped cards, corner-bracket face reticles, a precision yaw gauge, and a balanced action footer. The D3D11 DirectComposition clear color matches `BG_CANVAS` (`#111113`), preserving `0 fps` idle behavior and all existing tests.

**Tech Stack:** Rust, `egui 0.35.0`, `egui-directx11 0.13.0`, Win32 D3D11 / DirectComposition (no new crates).

**Spec:** `docs/superpowers/specs/2026-12-30-ui-redesign-design.md`

## Global Constraints

- **0 new crate dependencies** in `Cargo.toml`.
- **0 new threads, timers, render targets, or shaders** — reuse the existing single D3D11 DirectComposition swapchain.
- **0 bytes embedded into `sideeye.exe`** for fonts; load static `C:\Windows\Fonts\segoeui.ttf` and `C:\Windows\Fonts\consola.ttf` once at startup (do NOT load variable font `SegUIVar.ttf`) with silent fallback if unavailable.
- **Zero extra idle CPU:** preserve `needs_animation_repaint` dirty-idle gating (`0 fps` when hidden or settled); avoid infinite per-frame animations.
- **Banned visual tropes:** no purple/indigo gradients, no neon drop glows, no `>= 16px` bubbly pill cards, no emoji chrome.
- **Preserve exact accessible text strings tested by existing unit tests:** `"Authorized faces only"`, `"Auto energy saver on battery"`, `"Keep in tray on close"`, `"Battery Saver"`, `"Check for Updates"`, `"Update Now"`, `"Later"`, `"What's New"`, and absence of `"Finish"` during Face ID enrollment.

## Review Focus

1. **Missing inbox fonts (custom/minimal Windows builds):** `load_system_fonts` must fail silently and keep default `egui` fonts without panicking or logging errors.
2. **Narrow / minimum window width (`340px` logical) and HiDPI (`125%–200%`):** card inner padding, right-aligned toggle switches, disclosure summary labels, keycap footer chips, and slider tracks must never clip or push outside the card border.
3. **Click hit-target alignment in existing UI tests (`clicking_authorized_faces_toggle_reports_actions_and_resizes_cleanly`):** verify toggle center coordinates match the new card layout so clicking the right edge of a row reliably flips the switch across the entire switch track.
4. **Idle repaint settling:** `toggle_switch` uses `animate_bool_responsive` and `precision_slider` uses pure painter drawing (no continuous hover pulse), so `viewport_output.repaint_delay` returns to idle (`> 1s` / `MAX`) once interaction finishes.
5. **White flash immunity:** `BG_CANVAS` (`#111113` -> `COLORREF(0x0013_1111)` and `[17.0/255.0, 17.0/255.0, 19.0/255.0, 1.0]`) must be updated in ALL three places (`hbrBackground`, `present_clear_dark`, `present_egui_output` / `CentralPanel`) so launch/resize never show a mismatched `#1C1C1E` seam.

---

### Task 1: Create `ui/theme.rs` Design System & Primitives

**Files:**
- Create: `crates/sideeye-win/src/ui/theme.rs`
- Modify: `crates/sideeye-win/src/ui/mod.rs` (expose `pub mod theme;`)

**Interfaces:**
- Produces:
  - Color constants: `BG_CANVAS`, `BG_CARD`, `BG_SUBCARD`, `BG_CONTROL`, `BG_HOVER`, `BORDER_SUBTLE`, `BORDER_STRONG`, `DIVIDER`, `TEXT_PRIMARY`, `TEXT_SECONDARY`, `TEXT_MUTED`, `ACCENT`, `ACCENT_DIM`, `WARN`, `WARN_DIM`, `DANGER`, `DANGER_DIM`, `CANVAS_COLORREF`, `CANVAS_CLEAR_RGBA`.
  - `pub fn configure_theme(ctx: &egui::Context)` — applies obsidian zinc `Visuals::dark()` tokens, zero heavy shadows, crisp `6px` widget radius, emerald selection/active accents, and compact spacing.
  - `pub fn load_system_fonts(ctx: &egui::Context)` — reads static `segoeui.ttf` (proportional) and `consola.ttf` (monospace) from `C:\Windows\Fonts\` once if present; falls back cleanly otherwise.
  - `pub fn load_font_pair_from_paths(proportional: &Path, monospace: &Path) -> Option<egui::FontDefinitions>` — pure testable helper so missing-font fallback can be unit tested without touching `C:\Windows\Fonts`.
  - `pub fn section_label(ui: &mut egui::Ui, text: &str)` — muted tracked uppercase label (`9.5px`, `TEXT_MUTED`).
  - `pub fn card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui))` — `BG_CARD`, `1px` `BORDER_SUBTLE`, `8px` radius, `10px` inner padding, full available width.
  - `pub fn subcard(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui))` — `BG_SUBCARD`, `1px` `BORDER_SUBTLE`, `6px` radius, `8px` inner padding.
  - `pub fn row_divider(ui: &mut egui::Ui)` — crisp `1px` `DIVIDER` horizontal rule with zero excessive vertical gap.
  - `pub fn status_pill(ui: &mut egui::Ui, label: &str, fg: Color32, bg: Color32)` — compact `5px` rounded pill badge.
  - `pub fn keycap(ui: &mut egui::Ui, label: &str)` — subtle `BG_CONTROL` bordered monospace keycap chip (`9.0px`).
  - `pub fn secondary_button(ui: &mut egui::Ui, label: &str) -> egui::Response` — crisp bordered `BG_CONTROL` button (`6px` radius, `BORDER_STRONG` stroke).
  - `pub fn ghost_button(ui: &mut egui::Ui, label: &str) -> egui::Response` — quiet low-contrast action button (`Reset Defaults`).
  - `pub fn danger_button(ui: &mut egui::Ui, label: &str) -> egui::Response` — bordered neutral button that tints `DANGER_DIM` / `DANGER` on hover (`Quit`, `Clear All`).
  - `pub fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> bool` — `32×18` track, `#222226` off with `#3F3F46` border, `ACCENT` on, crisp `12px` white thumb animated via `animate_bool_responsive`.
  - `pub fn precision_slider(ui: &mut egui::Ui, value: &mut f64, range: RangeInclusive<f64>, step: Option<f64>) -> bool` — custom `4px` rounded track, `ACCENT` fill bar, `12px` circular white thumb with `BG_CARD` ring; handles drag + click + keyboard nudge cleanly via `Sense::click_and_drag()`.
  - `pub fn precision_slider_f32(ui: &mut egui::Ui, value: &mut f32, range: RangeInclusive<f32>, step: f32) -> bool` — thin wrapper for `face_similarity_threshold`.
  - `pub fn disclosure_row(ui: &mut egui::Ui, id_source: impl std::hash::Hash, title: &str, summary: Option<&str>, default_open: bool, add_contents: impl FnOnce(&mut egui::Ui))` — clean vector chevron (`>` / `v`), title, optional muted right-aligned summary badge, persisted open state in `ui.ctx().data_mut`.

- [ ] **Step 1: Write failing unit tests in `crates/sideeye-win/src/ui/theme.rs`**

  Tests to include:
  - `canvas_color_tokens_match_d3d_clear_and_colorref`: asserts `CANVAS_COLORREF == 0x0013_1111`, `CANVAS_CLEAR_RGBA[0..3]` match `BG_CANVAS / 255.0` within `1e-5`, and `CANVAS_CLEAR_RGBA[3] == 1.0`.
  - `missing_font_paths_fall_back_cleanly_without_panic`: calls `load_font_pair_from_paths` with nonexistent temp paths and asserts `None`.
  - `toggle_switch_and_precision_slider_update_values_on_pointer_input`: renders `toggle_switch` (`false` -> click -> `true`) and `precision_slider` (`0.0..=100.0`, drag to midpoint -> value in `40.0..=60.0`) inside headless `egui::Context`.
  - `disclosure_row_toggles_open_on_click`: clicks disclosure header and verifies body text appears on next frame.

- [ ] **Step 2: Run test to verify it fails**

  Run: `cargo test -p sideeye-win ui::theme::tests`
  Expected: FAIL (`theme` module does not exist yet).

- [ ] **Step 3: Implement `crates/sideeye-win/src/ui/theme.rs` and export `pub mod theme;` in `crates/sideeye-win/src/ui/mod.rs`**

  Keep all painter rendering strictly vector (zero textures, zero allocations beyond tiny `Vec<Shape>` owned by `egui`), and ensure `precision_slider` snaps to `step` when `Some(step)` is supplied.

- [ ] **Step 4: Run tests to verify they pass**

  Run: `cargo test -p sideeye-win ui::theme::tests`
  Expected: PASS (`4 passed`).

- [ ] **Step 5: Commit**

  ```bash
  git add crates/sideeye-win/src/ui/mod.rs crates/sideeye-win/src/ui/theme.rs
  git commit -m "feat(ui): add obsidian-zinc theme tokens, system font loader, and vector primitives"
  ```

---

### Task 2: Restyle Header, Camera Preview Card & Precision Yaw Gauge

**Files:**
- Modify: `crates/sideeye-win/src/ui/popover.rs` (imports, `PopoverWindow::new`, `present_clear_dark`, `present_egui_output`, `create_popover_hwnd`, `draw_brand_header_icon`, `draw_camera_preview`, `draw_yaw_gauge`, `render_cached_snapshot`, `CentralPanel` frame)

**Interfaces:**
- Consumes: `theme::{BG_CANVAS, BG_CARD, BORDER_SUBTLE, TEXT_PRIMARY, TEXT_SECONDARY, TEXT_MUTED, ACCENT, ACCENT_DIM, WARN, WARN_DIM, DANGER, CANVAS_COLORREF, CANVAS_CLEAR_RGBA, configure_theme, load_system_fonts, card, status_pill, toggle_switch}` from Task 1.
- Produces: visually upgraded header card, corner-bracket tactical face reticles (`draw_corner_brackets`), sleek `1px`-bordered `4:3` preview card, and precision `6px` yaw gauge with `-60° / 0° / +60°` ticks.

- [ ] **Step 1: Add failing test `camera_reticle_and_yaw_gauge_render_cleanly_at_min_width` in `popover.rs`**

  Render `draw_brand_header_icon`, `draw_camera_preview` (with 1 authorized face + 1 passerby + 1 unknown face), and `draw_yaw_gauge` at `316.0px` inner width (corresponding to `340px` min window width) and assert:
  - Face bounding box labels render `"Face 1 (0.72)"`, `"Unknown (0.21)"`, `"Passerby"`.
  - Yaw gauge renders `"−60°"`, `"0°"`, `"+60°"` tick labels.
  - Camera frame uses `CornerRadius::same(8)` and `BORDER_SUBTLE` stroke.

- [ ] **Step 2: Run test to verify it fails**

  Run: `cargo test -p sideeye-win camera_reticle_and_yaw_gauge_render_cleanly_at_min_width`
  Expected: FAIL (missing `"−60°"`, `"0°"`, `"+60°"` labels).

- [ ] **Step 3: Apply theme wiring and restyle header, camera preview, and yaw gauge in `popover.rs`**

  - Call `theme::load_system_fonts(&egui_ctx)` and `theme::configure_theme(&egui_ctx)` in `PopoverWindow::new`.
  - Replace hardcoded `(28, 28, 30)` / `0x001E_1C1C` in `CentralPanel`, `present_clear_dark`, `present_egui_output`, `render_cached_snapshot`, `draw_brand_header_icon` dot ring, and `create_popover_hwnd` (`dark_brush`) with `theme::BG_CANVAS`, `theme::CANVAS_CLEAR_RGBA`, `theme::CANVAS_COLORREF`, and `theme::BG_CARD`.
  - Render the header inside `theme::card` with brand icon (`28×28`), crisp status dot, `"SideEye"` title, `Battery Saver` amber `status_pill` when active, subtle status subtitle, and right-aligned `theme::toggle_switch`.
  - Add `draw_corner_brackets(p, rect, color, len, stroke_w)` helper in `popover.rs` for crisp 4-corner face reticles (replacing chunky full 2px boxes) + sleek dark translucent label pill (`Color32::from_rgba_unmultiplied(17, 17, 19, 210)` + `1px` colored dot + text).
  - Keep `draw_face_id_overlay` intact (60-tick circular mask + twin 3D guide arcs).
  - Restyle `draw_yaw_gauge` with `6px` rounded recessed track (`#222226`), emerald/amber/rose zone segments, subtle center notch, crisp rounded capsule needle with `BG_CARD` halo, and `-60° / 0° / +60°` mono labels.

- [ ] **Step 4: Run tests to verify they pass**

  Run: `cargo test -p sideeye-win ui::popover::tests`
  Expected: PASS.

- [ ] **Step 5: Commit**

  ```bash
  git add crates/sideeye-win/src/ui/popover.rs
  git commit -m "feat(ui): restyle header card, camera reticle preview, and precision yaw gauge"
  ```

---

### Task 3: Recompose Control Sections into Grouped Cards, Disclosure Rows & Keycap Footer

**Files:**
- Modify: `crates/sideeye-win/src/ui/popover.rs` (`draw_popover_ui_with_power`, `draw_shoulder_surf_panel`, `draw_authorized_faces_panel`, `draw_shortcuts_panel`, `draw_updates_panel`, `draw_update_banner`, `trigger_row`, `labeled_slider`, remove old duplicate `toggle_switch` & `configure_dark_theme`)

**Interfaces:**
- Consumes: `theme::{card, subcard, section_label, row_divider, keycap, secondary_button, ghost_button, danger_button, toggle_switch, precision_slider, precision_slider_f32, disclosure_row, status_pill}` from Task 1.
- Produces: complete redesigned window body with 4 clean grouped cards (`PROTECTION`, `BEHAVIOR`, `SENSITIVITY`, `SYSTEM`) and a balanced footer with keycap shortcut badges.

- [ ] **Step 1: Add layout verification test `grouped_cards_render_sections_and_keycap_footer_cleanly`**

  Render full `draw_popover_ui_with_power` at default width (`360px`) and min width (`340px`), asserting:
  - Section labels `"PROTECTION"`, `"BEHAVIOR"`, `"SENSITIVITY"`, `"SYSTEM"` render.
  - All existing switch labels (`"I look away"`, `"I step away"`, `"Someone else looks"`, `"Authorized faces only"`, `"Blur sweeps in as I turn"`, `"Multi-monitor"`, `"Keep SideEye window clear"`, `"Start with Windows"`, `"Auto energy saver on battery"`, `"Keep in tray on close"`) render cleanly.
  - Footer buttons `"Recenter"`, `"Pause"`, `"Reset Defaults"`, `"Quit"` render cleanly alongside keycap shortcut text.

- [ ] **Step 2: Run test to verify it fails**

  Run: `cargo test -p sideeye-win grouped_cards_render_sections_and_keycap_footer_cleanly`
  Expected: FAIL (section labels missing).

- [ ] **Step 3: Recompose `draw_popover_ui_with_power` and all child panels in `popover.rs`**

  - Group controls cleanly with `theme::section_label` + `theme::card` + `theme::row_divider`:
    - `PROTECTION`: `I look away`, `I step away`, `Someone else looks`, `disclosure_row("shoulder_surf", "Shoulder-surf sensitivity", Some(summary))` (using `format_proximity_label` / `format_gaze_cone_label` / `format_dwell_label`), `Authorized faces only`, and `draw_authorized_faces_panel` wrapped in `theme::subcard` using `precision_slider_f32` and `secondary_button` / `danger_button`.
    - `BEHAVIOR`: `Blur sweeps in as I turn`, `Multi-monitor`, `Keep SideEye window clear`, `Start with Windows`, `Auto energy saver on battery`, `Keep in tray on close`.
    - `SENSITIVITY`: `Comfort zone` (`5..=60`, step `1.0`), `Fade distance` (`5..=60`, step `1.0`), `Blur strength` (`16..=90`, step `1.0`) rendered with `theme::precision_slider`.
    - `SYSTEM`: `disclosure_row("shortcuts", "Shortcuts", None)` and `disclosure_row("updates", "Updates", Some(version_or_available_summary))`.
  - Restyle `draw_update_banner` using `ACCENT_DIM` / `ACCENT` (or clean steel-blue tinted `subcard` with `1px` hairline) matching the obsidian zinc aesthetic without neon glow.
  - Update footer action bar using `secondary_button` (`Recenter`, `Pause`/`Resume`), `ghost_button` (`Reset Defaults`), right-aligned `danger_button` (`Quit`), and a compact wrapping row of `theme::keycap` badges for the 3 live hotkeys.
  - Remove the old duplicate `toggle_switch` and `configure_dark_theme` functions from `popover.rs`.
  - Check exact switch X-coordinate in `clicking_authorized_faces_toggle_reports_actions_and_resizes_cleanly` so the test clicks the true toggle switch center inside the card padding.

- [ ] **Step 4: Run full workspace test suite & verify zero warnings**

  Run: `cargo test --workspace`
  Expected: All tests pass (0 failed, 0 warnings).

- [ ] **Step 5: Build release binaries and verify size parity**

  Run: `cargo build --release -p sideeye-win; if ($LASTEXITCODE -eq 0) { cargo build --release -p sideeye-setup }`
  Confirm `sideeye.exe` byte size is not bloated vs previous `50,951,680` bytes (fonts are read from Windows inbox, not embedded!).

- [ ] **Step 6: Commit**

  ```bash
  git add crates/sideeye-win/src/ui/popover.rs
  git commit -m "feat(ui): redesign popover into Linear-inspired grouped cards, sliders, and keycap footer"
  ```

---

## Self-Review

1. **Spec coverage:** Obsidian zinc palette, emerald accent restraint, static Windows inbox fonts with safe fallback, header card with status pill, corner-bracket camera preview card, precision yaw gauge, 4 grouped cards (`PROTECTION`, `BEHAVIOR`, `SENSITIVITY`, `SYSTEM`), custom disclosure rows, precision sliders, balanced footer with keycap chips, zero extra deps/threads/GPU targets — every spec requirement maps directly to Tasks 1–3.
2. **Step scan:** Every task has exact signatures, file paths, unit test names/assertions, commands, and expected outcomes; no vague placeholders.
3. **Type consistency:** `theme::*` exports in Task 1 match exact imports/usages in Tasks 2 and 3; `CANVAS_COLORREF` / `CANVAS_CLEAR_RGBA` / `BG_CANVAS` stay unified.
4. **Review Focus:** All 5 edge cases (missing inbox fonts, `340px` min width, toggle click test alignment, `repaint_delay` idle settling, white-flash clear-color parity) are explicitly covered by Task 1–3 tests and edits.
5. **Proportion:** Concise task plan (~210 lines) describing decisions and interfaces, not a code transcript.
