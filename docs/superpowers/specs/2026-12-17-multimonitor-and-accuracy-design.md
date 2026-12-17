# Multi-Monitor Gaze Focus & Accuracy/Resource Design

**Date:** 2026-12-17  
**Workspace:** `SideEye - Windows` (`crates/sideeye-core`, `crates/sideeye-win`)  
**Status:** Proposed (Approach 1 selected)

---

## 1. Intent & Why

Users running SideEye on real-world multi-monitor desks and laptop webcams currently hit four practical issues:

1. **False second-face triggers from hands/objects:** Raising a hand near the face or chin causes YuNet (`MIN_CONFIDENCE = 0.50`) to emit a false face box, and `whenet.onnx` blindly predicts forward-looking Euler angles on the hand crop, triggering full-screen *"Someone else looks"* blurs.
2. **False intruder triggers while turning own head:** Turning the head sideways causes YuNet across pyramid strides (`8`, `16`, `32`) to emit two shifted/nested boxes of the user's own head with `IoU < 0.30`; both survive NMS, turning a normal head turn into a 1.5s *"Someone else looks"* lockout.
3. **Unnecessary CPU/GPU/camera usage when *"I look away"* (or all triggers) are OFF:** Turning off *I look away* still runs `whenet.onnx` on the primary face, runs `calibrate()`, and boosts webcam polling to 30 fps (`0.033s`) whenever the user turns or is uncalibrated. Turning off all 4 detection triggers still keeps the camera open when the settings window is closed.
4. **Multi-monitor blind spot & narrow comfort zone:** With multiple monitors arranged around the main display (e.g., `[Left] [Main] [Right]` or monitors above/below), `ShieldOverlayController` applies blur masks per-monitor identically instead of treating connected monitors as one continuous desktop focus space centered on the webcam's main display. Also the **Comfort zone** slider caps at `30°`, which is too narrow for wide multi-monitor desks.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
- Eliminate false secondary face detections from hands, arms, and background shapes using stricter confidence thresholds and anatomical 5-keypoint facial geometry checks.
- Eliminate self-duplicate secondary detections during head turns via Intersection-over-Min-Area (`IoM`) and center-proximity NMS suppression.
- Avoid unnecessary `whenet.onnx` 3D head-pose inference, head calibration, and 30 fps camera polling when *I look away* is OFF; stop the webcam completely when all protection triggers are OFF and the settings window is hidden.
- Model connected Windows monitors (`EnumDisplayMonitors`) as one virtual desktop coordinate space anchored on the primary monitor, projecting Approach 1's progressive directional sweep across the whole virtual desktop (`Left/Right/Above/Below`) so turning toward one monitor blurs the opposite monitor edge first while keeping the display you're looking at sharp and clear.
- Widen **Comfort zone** slider to `5°..=60°`.

### Non-Goals
- Multi-webcam tracking across separate physical cameras on every monitor (SideEye assumes the webcam sits on/above the primary monitor).
- Breaking single-monitor directional sweep behavior (with 1 monitor or `multi_monitor == false`, behavior stays identical).

### Anti-Goals
- Blurring the specific monitor the user is actively turning toward before opposite monitors have progressively blurred.
- Dropping genuine side-by-side shoulder-surfer detections where two real people sit side by side without overlapping boxes.

---

## 3. Selected Approaches

### A. Detection Hygiene & Anti-Duplicate NMS (`detector.rs`)
- **Thresholds:** Raise `MIN_CONFIDENCE` to `0.62` (primary/general) and enforce `SECONDARY_MIN_CONFIDENCE = 0.70` for any secondary face.
- **Anatomical Face Plausibility (`is_plausible_face_px`):**
  - Require box pixels `>= 20x20` and aspect ratio `0.45 <= bw / bh <= 1.85`.
  - Require all 5 keypoints to fall within `15%` padded box bounds, eye separation `0.15 * bw <= eye_dist <= 0.78 * bw`, upright eye ordering (`le.x - re.x > -0.2 * eye_dist`), mouth width `0.12 * bw <= mouth_dist <= 0.85 * bw`, and face-aligned downward progression (`mouth_down >= 0.22 * bh` and `-0.05 * bh <= nose_down <= mouth_down + 0.08 * bh`).
- **Overlap & Nested NMS (`nms_into`):** Suppress candidate boxes against any higher-score kept box when `IoU > 0.30` **OR** `IoM > 0.45` (`intersection / min_area`) **OR** boxes share tight center proximity (`|dx| < 0.55 * max_w && |dy| < 0.50 * max_h`).

### B. Resource-Aware Trigger & Camera Scheduling (`engine.rs`, `detector.rs`, `camera.rs`, `app.rs`, `settings.rs`)
- **Engine (`ShieldEngine::process`):** When `!self.config.look_away_enabled`, skip `calibrate()`, set `away_active = false`, `away_level = 0.0`, `away_sweep = None`, and `calibrating = false`.
- **Detector (`detect_with_options`):** Pass `look_away_enabled`; never run `whenet.onnx` on the primary face when `!look_away_enabled`. Run `whenet.onnx` on secondary faces only when `intruder_enabled && area >= secondary_min_area`.
- **Camera Cadence (`CameraCapture` + `app.rs`):**
  - Add `PASSIVE_INTERVAL_SECS = 0.25` (~4 fps) for when `!look_away_enabled`, `!popover_visible`, `!enrolling`, `mismatch_streak == 0`, and no active close secondary face or absence countdown.
  - Only fast-track to 30 fps (`0.033s`) for triggers that are actually enabled (`look_away_enabled` gates `deviation`/`calibrating`; `absent_enabled || look_away_enabled` gates `face_count == 0`; `intruder_enabled` gates secondary faces).
  - In `apply_active_state` / main loop (`Settings::needs_camera(popover_visible)`): stop `camera` cleanly when all 4 protection switches (`look_away_enabled`, `absent_enabled`, `intruder_enabled`, `authorized_faces_only`) are OFF and the window is hidden (`!popover.is_visible()`). Re-open immediately if the user opens the window or enables any switch.

### C. Approach 1 — Virtual-Desktop Progressive Gaze Sweep (`sideeye-core`, `overlay/mod.rs`, `overlay/renderer.rs`, `popover.rs`)
- **Virtual Desktop Geometry (`DesktopMonitorLayout` in `sideeye-core`):**
  - Built from `EnumDisplayMonitors` rectangles when `multi_monitor == true` (1 monitor when `false` or single display):
    - `union: DesktopRect` (left, top, right, bottom in Windows pixels where `+y` is down)
    - `primary: DesktopRect`
    - Directional extra span ratios beyond primary (`extra_left`, `extra_right`, `extra_above`, `extra_below`), e.g. `extra_right = (union.right - primary.right).max(0) / primary.width`.
- **Directional Angle Scaling (`ShieldEngine`):**
  - When turning past `comfort_zone` in direction `(dx, dy)`, scale the fade distance in that direction by how much screen real-estate extends that way relative to the primary display (`scale = 1.0 + 0.70 * dir_extra_extent`), so turning `~35–45°` to look at a Left or Right monitor blurs the far opposite monitor(s) first while leaving the looked-at monitor sharp and unblurred until turning past its outer edge!
- **Global-to-Local Mask Projection (`ShieldState` + `overlay/mod.rs`):**
  - Compute `front_mask_geometry` in global virtual-desktop `+y up` pixel coordinates `(desktop_w, desktop_h)` with band width scaled cleanly to primary display half-extent (so gradient doesn't bleed across an extra monitor unnecessarily).
  - For each monitor `m`, subtract `m`'s `+y up` local origin offset `(m.left - union.left, union.bottom - m.bottom)` from `(start_x, start_y)` and `(end_x, end_y)` before uploading `BlurParams`.
  - **Zero-work per-monitor optimization:** Evaluate the smootherstep mask at monitor `m`'s 4 corners (`max_corner_mask`). If `sweeping && max_corner_mask < 0.004`, keep monitor `m`'s overlay window hidden (`SW_HIDE`) and pause its DXGI `acquire_latest()` so displays currently inside your clear focus window cost **zero GPU/DXGI work**!
  - Compute per-monitor badge visibility at monitor `m`'s center (`badge_visibility(center_mask)`) so the Shield Badge only appears on monitors that are genuinely blurred (`> 0.80`), never on a clear side monitor.
- **Wider Comfort Zone UI (`popover.rs`):** Expand `Comfort zone` slider range from `5.0..=30.0` to `5.0..=60.0`.
