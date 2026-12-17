# Keep SideEye Window Clear & Fix Extreme Head-Turn False Intruder Triggers

## Intent
1. Allow the SideEye control window to stay completely crisp and unblurred on top of active screen-blur overlays (via a toggle in Settings) so testing and configuring triggers is effortless, while preserving normal Windows screenshot/capture behavior when the toggle is off.
2. Eliminate false `"Someone else is looking"` intruder lockouts during extreme head turns—whether **Authorized faces only** is enabled (steep-angle face recognition failures) or disabled (phantom profile secondary detections).

## Goals & Constraints
- No blur halo bleed around the SideEye window when **Keep SideEye window clear** is enabled.
- Strictly apply `WDA_EXCLUDEFROMCAPTURE` and `HWND_TOPMOST` to the SideEye window **only** when `keep_window_clear` is ON; when OFF, restore `WDA_NONE` and `HWND_NOTOPMOST` so Windows screenshots/recordings capture it normally and blur overlays cover it.
- Keep existing `authorized_faces.json` profiles backwards-compatible (existing single-vector entries continue to load without migration errors).
- Keep idle CPU and RAM within existing budgets (no new always-on ONNX models).

## Selected Approaches
### 1. Fix Extreme Head-Turn False Intruder Triggers (`Option A + Option B`)
- **Option A — Angle-Aware Identity Gate + Stricter Profile Merging:**
  - Track whether the primary face has been verified (`primary_verified_in_session: bool`) during continuous face presence (resets when no face is seen for `> 1.5s` or after manual/emergency unlock/enrollment).
  - Once verified, skip adding mismatch strikes when head pose leaves MobileFaceNet's frontal reliability cone (`|yaw| > 32°` or `|pitch| > 26°`, using raw/smoothed head pose). Unverified sessions still enforce normal checking so a stranger cannot bypass auth simply by turning sideways first.
  - Clear `mismatch_streak` immediately upon returning a matching embedding, and ignore degraded steep-angle readings (`|yaw| > 32° || |pitch| > 26°`) for mismatch accumulation while preserving `AuthTag` / badge display gracefully.
  - In `detector.rs::same_head_overlap` / post-NMS filtering, expand same-head suppression horizontally (`0.78 * max_w` when primary face yaw exceeds `35°` or aspect foreshortens) so a split cheek/jawline box at extreme profile angles is merged into the primary head instead of spawning a phantom second viewer.
- **Option B — Multi-Angle Guided Enrollment:**
  - Extend `EnrolledFace` with `#[serde(default)] pub extra_embeddings: Vec<Vec<f32>>` so old JSON profiles still deserialize seamlessly, and update `best_face_match` to score the max cosine similarity across `[&embedding]` + `extra_embeddings`.
  - Upgrade **"+ Add Face"** to collect 6 samples across 3 guided prompts (2 front + 2 slight left + 2 slight right, with automatic time fallback after ~0.8s per phase so enrollment never blocks) and save separate normalized centroids (`embedding` for front, `extra_embeddings` for left/right).

### 2. Keep SideEye Window Clear Toggle (`Option 2`, Strictly Conditional)
- Add `keep_window_clear: bool` to `Settings` (default `true`) and expose a **"Keep SideEye window clear"** switch in the Settings UI below *Multi-monitor*.
- When `keep_window_clear == true`: set `WDA_EXCLUDEFROMCAPTURE` + `HWND_TOPMOST` on `PopoverWindow` (`apply_blur_exclusion(true)`), and instruct `ShieldOverlayController` to place each visible monitor overlay directly below `popover_hwnd` in the Z-order (`SetWindowPos(overlay_hwnd, Some(popover_hwnd), ...)`).
- When `keep_window_clear == false`: set `WDA_NONE` + `HWND_NOTOPMOST` on `PopoverWindow` (`apply_blur_exclusion(false)`), and insert monitor overlays at `HWND_TOPMOST` so both blur overlays and standard Windows screen capture behave normally.

## Left to Implementation Plan
- Exact pixel thresholds/constants in `detector.rs`, enrollment step labels/progress state in `app.rs` & `popover.rs`, unit/UI tests for all new behaviors, and final workspace release builds.
