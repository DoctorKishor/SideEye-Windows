# SideEye UI Redesign — Design Spec

**Date:** 2026-12-30
**Reference:** YouTube `https://www.youtube.com/watch?v=zsCGS-Yzjnw` (*"UI Libraries for Claude Code (Ban the AI Look)"* — component-system discipline, Linear/shadcn/Base UI dark tonal craft).
*(Note: Chrome remote debugging was unavailable, so the video's visual frames could not be scrubbed directly; the design system adapts its published principles — strict token hierarchy, zero "AI glow/slop", crisp component primitives, and restrained typography — into native `egui`.)*

> **Shipped Update (v0.4.0):** Replaced the dark-only obsidian palette below with dual soft, calm palettes (**Light** warm alabaster `#F4F3F0` + **Dark** matte charcoal-slate `#1A1B1E`, muted sage accent) and a 3-option **`Light | Dark | System`** appearance switcher (`WM_SETTINGCHANGE`-reactive).

## Goal

Redesign SideEye's main desktop window (`sideeye-win`) into a crisp, bespoke, Linear/shadcn-inspired dark utility UI with **zero extra runtime CPU, GPU, or binary size cost**.

## Non-Negotiable Constraints

- **0 new crate dependencies** in `Cargo.toml`.
- **0 new threads, timers, render targets, or shaders** (keep the single D3D11 DirectComposition swapchain).
- **0 bytes added to `sideeye.exe`** for fonts (optionally read Windows inbox static fonts `C:\Windows\Fonts\segoeui.ttf` and `C:\Windows\Fonts\consola.ttf` once at startup, with clean fallback to default `egui` fonts).
- **Preserve idle rendering budget:** `0 fps` when hidden; `0 fps` dirty-idle when open and settled (`needs_animation_repaint == false`); keep `30 fps` AC / `15 fps` battery cap during active animations/enrollment.
- **Preserve all existing features, settings keys, and test labels** (`Authorized faces only`, `Auto energy saver on battery`, `Keep in tray on close`, `Battery Saver`, `Check for Updates`, `Update Now`, `Later`, `What's New`, Face ID 60-tick dark circular mask, and twin 3D guide arcs).

## Design Tokens (`crates/sideeye-win/src/ui/theme.rs`)

### Color Palette (Obsidian Zinc + Single Emerald Accent)
| Token | RGB / Hex | Role |
|---|---|---|
| `BG_CANVAS` | `#111113` `(17, 17, 19)` | Window background canvas & D3D11 clear color |
| `BG_CARD` | `#18181B` `(24, 24, 27)` | Elevated section cards & header card |
| `BG_SUBCARD` | `#141416` `(20, 20, 22)` | Nested collapsible panels (shoulder-surf, faces, shortcuts, updates) |
| `BG_CONTROL` | `#222226` `(34, 34, 38)` | Inactive buttons, toggle-off track, slider track, keycap chips |
| `BG_HOVER` | `#2C2C31` `(44, 44, 49)` | Control hover surface |
| `BORDER_SUBTLE` | `#27272A` `(39, 39, 42)` | Crisp `1px` card hairline border |
| `BORDER_STRONG` | `#3F3F46` `(63, 63, 70)` | Active/hover borders, toggle-off border, button borders |
| `DIVIDER` | `#232327` `(35, 35, 39)` | `1px` internal row separators inside cards |
| `TEXT_PRIMARY` | `#F4F4F5` `(244, 244, 245)` | Titles, row labels, button text |
| `TEXT_SECONDARY` | `#A1A1AA` `(161, 161, 170)` | Status subtitles, slider values, chevron icons |
| `TEXT_MUTED` | `#71717A` `(113, 113, 122)` | Section headers, helper captions, shortcut badges |
| `ACCENT` | `#10B981` `(16, 185, 129)` | Single signature accent (active toggles, slider fill, watching dot, authorized badge) |
| `ACCENT_DIM` | `#0F2920` `(15, 41, 32)` | Soft tinted surface for active pills/banners |
| `WARN` | `#F59E0B` `(245, 158, 11)` | Amber (calibrating, looking away, battery saver, borderline) |
| `WARN_DIM` | `#2B2110` `(43, 33, 16)` | Tinted pill surface for battery saver / amber status |
| `DANGER` | `#EF4444` `(239, 68, 68)` | Intruder / unrecognized / Quit hover |
| `DANGER_DIM` | `#2E1618` `(46, 22, 24)` | Tinted hover fill for Quit / Clear All |

**Banned:** purple/indigo gradients, neon drop glows, thick saturated borders, oversized `>= 16px` pill cards, emoji chrome.

### Radii & Spacing
- Window outer padding: `12px` (horizontal & vertical).
- Card corner radius: `8px` (`1px` `BORDER_SUBTLE` stroke).
- Nested sub-panel radius: `6px`.
- Button / keycap / pill radius: `6px` (`5px` for keycaps, full-round for toggle tracks & dots).
- Section label: `9.5px` uppercase tracked (`PROTECTION`, `BEHAVIOR`, `SENSITIVITY`, `SYSTEM`).

## Component Architecture

1. **Typography (`load_system_fonts`)**
   - Reads static `C:\Windows\Fonts\segoeui.ttf` (proportional) and `C:\Windows\Fonts\consola.ttf` (monospace) once at startup; if absent or invalid, silently keeps default `egui` fonts. Never embeds font bytes into the executable.
2. **Header Card**
   - Brand icon (`28×28`) with clean status indicator dot ring matched to `BG_CARD`, `"SideEye"` title + inline status pill (`Watching` / `Shielded` / `Paused` / `Battery Saver` / `No Camera`), status subtitle, and right-aligned `32×18` toggle switch.
3. **Hero Camera Preview Card + Precision Yaw Gauge**
   - `4:3` preview clipped smoothly with `1px` `BORDER_SUBTLE` stroke (no heavy outer frame).
   - Face-detection **corner brackets** (clean 4-corner tactical reticles instead of thick full rectangles) + compact dark label pill (`Face 1 · 0.64`, `Unknown (0.21)`, `Passerby`).
   - Top-left sleek dark translucent face-count pill (`1 face`).
   - Face ID 60-tick circular enrollment overlay remains intact.
   - Slim `6px` horizontal **Yaw Gauge** inside the bottom of the camera card with rounded zone segments (emerald / amber / rose), subtle `0°` center tick, crisp capsule needle with dark halo, and tiny `-60°`, `0°`, `+60°` mono labels.
4. **Grouped Cards (replacing flat separator wall)**
   - **Card 1 — `PROTECTION`:** `I look away`, `I step away`, `Someone else looks` (+ custom disclosure row `Shoulder-surf sensitivity` with live summary like `1.8% · ±32° · 0.8s`), `Authorized faces only` (+ custom disclosure/panel when enabled/enrolled/enrolling).
   - **Card 2 — `BEHAVIOR`:** `Blur sweeps in as I turn`, `Multi-monitor`, `Keep SideEye window clear`, `Start with Windows`, `Auto energy saver on battery`, `Keep in tray on close`.
   - **Card 3 — `SENSITIVITY`:** Precision custom sliders (`4px` rounded track, emerald filled progress, `12px` circular white thumb with hairline ring) for `Comfort zone`, `Fade distance`, `Blur strength`.
   - **Card 4 — `SYSTEM`:** Custom disclosure rows for `Shortcuts` (with keycap chips) and `Updates` (with version badge `v0.3.0` or emerald dot when update available).
5. **Footer Action Bar**
   - Single balanced row: bordered neutral buttons `Recenter` and `Pause`/`Resume`, quiet ghost button `Reset Defaults`, right-aligned `Quit` button with subtle danger hover tint (`DANGER_DIM` / `DANGER`).
   - Bottom row of compact keycap chips showing live recenter / pause / emergency-unlock shortcuts.

## Out of Scope

- Changing detection math, ONNX models, camera cadence, or blur overlay shaders.
- Changing `config.json` / `authorized_faces.json` schema.
- Adding third-party UI/icon/font crates.
