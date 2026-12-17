# Real-Time Latency, Battery Saver Mode, and Apple Face ID Circle Overhaul

## Intent
1. Make head-turn detection and directional screen blur feel genuinely real-time while keeping idle CPU and RAM as low as possible, plus automatically switch into an energy-saving profile when a laptop runs unplugged on battery.
2. Upgrade Face ID enrollment to match the visual polish of iPhone Face ID: pause screen blurs while scanning, dim everything outside the centered circular lens, replace the arrow with smooth twin convex 3D semicircular ribbons driven by smoothed head angles, pack 60 dense green/gray radial ticks around the ring, capture a complete 9-angle 3D profile, and finish **only** when all 60/60 ticks are filled.

## Selected Approach
**Approach 1 (Instant Real-Time, Zero Accuracy Loss) + Automatic Unplugged Battery Saver (`Settings::auto_battery_saver = true`)**

### Key Architectural Changes
1. **Real-Time Wakeup & Faster Core Response (`sideeye-core`, `camera.rs`, `app.rs`):**
   - Add a Win32 auto-reset `HANDLE` wake event signaled whenever the AI worker finishes a frame so the main UI/overlay thread wakes in `< 1 ms` instead of sleeping blindly up to `50 ms` (while raising deep idle wait timeout to `500 ms`).
   - Tighten `ShieldState` easing constants (`ATTACK_TAU = 0.015`, `RELEASE_TAU = 0.032`, `TURN_TAU = 0.045`) and pass higher real-time `OneEuroFilter` responsiveness from `Settings::engine_config` (`min_cutoff = 2.6, beta = 0.20` on AC; `1.8, 0.08` on battery).
   - Sleep between webcam frames cleanly in `camera.rs` *before* decoding/allocating when ahead of schedule, reuse a pre-allocated RGB buffer (`extract_rgb_into`), and down-sample `640×480 -> 320×240` directly during background monitoring (`!popover_visible && !enrolling`) with zero camera restart or LED flicker.
2. **Automatic Battery Saver & Lazy AI / Quarter-Res Blur (`settings.rs`, `detector.rs`, `overlay/renderer.rs`, `app.rs`):**
   - Query `GetSystemPowerStatus` (and react to `PBT_APMPOWERSTATUSCHANGE` in `coord_wndproc`) to switch cleanly between `AcRealtime` (fast `0.022s`, resting `0.066s`) and `BatterySaver` (`fast = 0.066s`, `resting = 0.180s`, `passive = 0.300s`, wider centered `whenet` skip gate `0.22`), with `"Auto energy saver on battery"` toggle (default `true`).
   - Lazy-load `mobilefacenet.onnx` only while `authorized_faces_only` or `enrolling` is active, freeing the ORT session (`None`) immediately when disabled.
   - Render `OverlayRenderer` Gaussian blur passes at quarter resolution (`width / 4 × height / 4`) with adjusted `step_scale = blur_radius * 0.0625` for ~4× lower GPU load and VRAM.
3. **Apple Face ID Enrollment Visuals & Complete 3D Capture (`app.rs`, `ui/popover.rs`, `settings.rs`):**
   - Pause all blur overlays (`overlay.set_target(0.0, ...)`) while `enrollment.is_some()`, resuming seamlessly upon completion or cancellation.
   - Render a dark translucent annulus mask (`Color32::from_black_alpha(205)`) outside the circular lens, `60` densely packed rounded radial ticks (`u64` bitmask) extending outward in green (`#30D158`) as swept, and smooth exponential-filtered twin convex cyan/white semicircular 3D ribbons (`vertical meridian + horizontal equator`).
   - Remove early `"Finish"` shortcut: enrollment finishes only when all `60 / 60` ticks are filled (`face_id_sectors == (1u64 << 60) - 1`), saving Front + 8 compass-octant centroids (**9 normalized embeddings** per `EnrolledFace` profile).
