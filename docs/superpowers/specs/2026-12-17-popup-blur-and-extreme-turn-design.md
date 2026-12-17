# Keep SideEye Window Clear & Fix Extreme Head-Turn False Intruder Triggers

## Intent
1. Allow the SideEye control window to stay completely crisp and unblurred on top of active screen-blur overlays (via a toggle in Settings) so testing and configuring triggers is effortless, while preserving normal Windows screenshot/capture behavior when the toggle is off.
2. Eliminate false `"Someone else is looking"` intruder lockouts during extreme head turns—whether **Authorized faces only** is enabled (steep-angle face recognition failures) or disabled (phantom profile secondary detections)—and upgrade **"+ Add Face"** to an Apple Face ID-style guided 360° head-sweep enrollment.

## Goals & Constraints
- No blur halo bleed around the SideEye window when **Keep SideEye window clear** is enabled.
- Strictly apply `WDA_EXCLUDEFROMCAPTURE` and `HWND_TOPMOST` to the SideEye window **only** when `keep_window_clear` is ON; when OFF, restore `WDA_NONE` and `HWND_NOTOPMOST` so Windows screenshots/recordings capture it normally and blur overlays cover it.
- Keep existing `authorized_faces.json` profiles backwards-compatible (existing single-vector entries continue to load without migration errors).
- Keep idle CPU and RAM within existing budgets (no new always-on ONNX models).

## Selected Approaches
### 1. Fix Extreme Head-Turn False Intruder Triggers (`Option A + Face ID Multi-Angle Option B`)
- **Option A — Angle-Aware Identity Gate + Stricter Profile Merging:**
  - Track whether the primary face has been verified (`primary_verified_in_session: bool`) during continuous face presence (resets when no face is seen for `> 1.5s`, or after manual/emergency unlock/enrollment).
  - Once verified, pause accumulating mismatch strikes when head pose leaves MobileFaceNet's frontal reliability cone (`|yaw| > 32°` or `|pitch| > 26°`). Unverified sessions still enforce normal checking so a stranger cannot bypass auth simply by turning sideways first.
  - In `detector.rs`, pass `force_primary_pose: bool` (true during enrollment or when `look_away_enabled`) and expand same-head suppression horizontally (`0.78 * max_w` when primary face yaw exceeds `35°`) so a split cheek/jawline box at extreme profile angles is merged into the primary head instead of spawning a phantom second viewer.
- **Option B — Apple Face ID-Style 360° + Cardinal Multi-Angle Enrollment:**
  - Extend `EnrolledFace` with `#[serde(default)] pub extra_embeddings: Vec<Vec<f32>>` so old JSON profiles still deserialize seamlessly, and update `best_face_match` to score the max cosine similarity across `embedding` + `extra_embeddings`.
  - Upgrade **"+ Add Face"** into a 2-phase interactive Face ID capture drawn live over the camera preview:
    1. **Center Align:** Detect primary face on-axis (`|yaw| <= 18°`, `|pitch| <= 16°`) to lock neutral baseline `(base_yaw, base_pitch)` and capture the front anchor embedding (`3` averaged centered samples).
    2. **360° Circular & Left/Right/Top/Bottom Sweep:** Draw a 16-sector circular Face ID progress ring centered on the camera preview, a smooth rotating **ghost head-direction arrow** tracking the user's live mirrored head vector `(dx = -(yaw - base_yaw), dy = pitch - base_pitch)`, and a highlighted **target cue / prompt** guiding any uncovered cardinal directions (`"Turn slowly left"`, `"Turn slowly right"`, `"Tilt slightly up"`, `"Tilt slightly down"`, `"Slowly rotate in a circle"`).
    - Sectors within the ring light up green (`#34C759`) as head tilt reaches `>= 11°` from baseline around all directions (`atan2(dy, dx)`), capturing quadrant angle embeddings (Left, Right, Up, Down + oblique circle samples) into `extra_embeddings` (`~5` averaged directional centroids stored alongside the front anchor).
    - Completes cleanly once all 4 cardinal zones and `>= 12 / 16` ring sectors are filled (with a `"Finish Now"` button once front + `>= 6` sectors are captured if the user has limited camera FOV).

### 2. Keep SideEye Window Clear Toggle (`Option 2`, Strictly Conditional)
- Add `keep_window_clear: bool` to `Settings` (default `true`) and expose a **"Keep SideEye window clear"** switch in the Settings UI below *Multi-monitor*.
- When `keep_window_clear == true`: set `WDA_EXCLUDEFROMCAPTURE` + `HWND_TOPMOST` on `PopoverWindow` (`apply_blur_exclusion(true)`), and instruct `ShieldOverlayController` to place each visible monitor overlay directly below `popover_hwnd` in the Z-order (`SetWindowPos(overlay_hwnd, Some(popover_hwnd), ...)`).
- When `keep_window_clear == false`: set `WDA_NONE` + `HWND_NOTOPMOST` on `PopoverWindow` (`apply_blur_exclusion(false)`), and insert monitor overlays at `HWND_TOPMOST` so both blur overlays and standard Windows screen capture behave normally.
