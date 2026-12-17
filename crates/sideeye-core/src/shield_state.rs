use crate::types::{DesktopRect, ShieldReason, SweepDirection};

/// Gradient endpoints in pixel space for the directional blur front mask.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrontMaskGeometry {
    pub start_x: f64,
    pub start_y: f64,
    pub end_x: f64,
    pub end_y: f64,
}

/// Pure easing and mask state machine ported from `ShieldController.swift`.
#[derive(Debug, Clone)]
pub struct ShieldState {
    coverage: f64,
    strength: f64,
    toward: SweepDirection,
    target_coverage: f64,
    target_strength: f64,
    target_toward: SweepDirection,
    sweeping: bool,
    reason: ShieldReason,
}

impl Default for ShieldState {
    fn default() -> Self {
        Self::new()
    }
}

impl ShieldState {
    pub const ATTACK_TAU: f64 = 0.015;
    pub const RELEASE_TAU: f64 = 0.032;
    pub const TURN_TAU: f64 = 0.045;
    pub const FRONT_WIDTH: f64 = 0.45;
    pub const FULL_TINT: f64 = 0.35;

    pub fn new() -> Self {
        Self {
            coverage: 0.0,
            strength: 0.0,
            toward: SweepDirection::new(-1.0, 0.0),
            target_coverage: 0.0,
            target_strength: 0.0,
            target_toward: SweepDirection::new(-1.0, 0.0),
            sweeping: false,
            reason: ShieldReason::None,
        }
    }

    pub fn hiddenness(&self) -> f64 {
        self.coverage * self.strength
    }

    pub fn target_hiddenness(&self) -> f64 {
        self.target_coverage * self.target_strength
    }

    pub fn coverage(&self) -> f64 {
        self.coverage
    }

    pub fn strength(&self) -> f64 {
        self.strength
    }

    pub fn toward(&self) -> SweepDirection {
        self.toward
    }

    pub fn reason(&self) -> ShieldReason {
        self.reason
    }

    pub fn is_sweeping(&self) -> bool {
        self.sweeping
    }

    pub fn is_animating(&self) -> bool {
        self.coverage != self.target_coverage
            || self.strength != self.target_strength
            || self.toward != self.target_toward
    }

    pub fn set_target(
        &mut self,
        level: f64,
        reason: ShieldReason,
        sweep_toward: Option<SweepDirection>,
    ) {
        let level = level.clamp(0.0, 1.0);
        if reason != ShieldReason::None {
            self.reason = reason;
        }
        let hidden = self.coverage * self.strength < 0.004;

        if level == 0.0 {
            if self.sweeping {
                self.target_coverage = 0.0;
            } else {
                self.target_strength = 0.0;
            }
        } else if let Some(sweep_toward) = sweep_toward {
            self.sweeping = true;
            self.target_strength = 1.0;
            if hidden {
                self.toward = sweep_toward;
                self.target_toward = sweep_toward;
                self.coverage = 0.0;
                self.strength = 1.0;
                self.target_coverage = level;
            } else if self.coverage < 0.98
                && (self.toward.dx * sweep_toward.dx + self.toward.dy * sweep_toward.dy) < 0.0
            {
                // Front is mid-screen coming from the other side: pull it back first.
                self.target_coverage = 0.0;
            } else {
                self.target_toward = sweep_toward;
                self.target_coverage = level;
            }
        } else {
            self.sweeping = false;
            if hidden {
                self.coverage = 1.0;
                self.strength = 0.0;
            }
            self.target_coverage = 1.0;
            self.target_strength = level;
        }
    }

    pub fn tick(&mut self, dt: f64) {
        let dt = dt.max(0.0);
        self.coverage = Self::eased(self.coverage, self.target_coverage, dt);
        self.strength = Self::eased(self.strength, self.target_strength, dt);
        self.turn(dt);
    }

    pub fn clear(&mut self) {
        self.coverage = 0.0;
        self.strength = 0.0;
        self.target_coverage = 0.0;
        self.target_strength = 0.0;
        self.toward = self.target_toward;
    }

    /// Computes linear gradient endpoints in a surface of `(width, height)` with `+y` up
    /// matching `ShieldController.frontMask(aspect:)`.
    pub fn front_mask_geometry(&self, width: f64, height: f64) -> FrontMaskGeometry {
        let away_x = -self.toward.dx;
        let away_y = -self.toward.dy;
        let extent = away_x.abs() * (width / 2.0) + away_y.abs() * (height / 2.0);
        let band = Self::FRONT_WIDTH * 2.0 * extent;
        let start = extent - self.coverage * (2.0 * extent + band);
        let end = start + band;

        FrontMaskGeometry {
            start_x: width / 2.0 + away_x * start,
            start_y: height / 2.0 + away_y * start,
            end_x: width / 2.0 + away_x * end,
            end_y: height / 2.0 + away_y * end,
        }
    }

    /// Projects the directional blur front across the entire Win32 virtual desktop (`union`),
    /// returning local `+y up` pixel gradient endpoints for a single `monitor` surface.
    pub fn front_mask_geometry_for_monitor(
        &self,
        union: DesktopRect,
        monitor: DesktopRect,
        primary_w: f64,
        primary_h: f64,
    ) -> FrontMaskGeometry {
        let desktop_w = union.width().max(1.0);
        let desktop_h = union.height().max(1.0);
        let away_x = -self.toward.dx;
        let away_y = -self.toward.dy;
        let extent = away_x.abs() * (desktop_w / 2.0) + away_y.abs() * (desktop_h / 2.0);
        let primary_extent =
            away_x.abs() * (primary_w.max(1.0) / 2.0) + away_y.abs() * (primary_h.max(1.0) / 2.0);
        let band = Self::FRONT_WIDTH * 2.0 * primary_extent;
        let start = extent - self.coverage * (2.0 * extent + band);
        let end = start + band;

        let gx_start = desktop_w / 2.0 + away_x * start;
        let gy_start = desktop_h / 2.0 + away_y * start;
        let gx_end = desktop_w / 2.0 + away_x * end;
        let gy_end = desktop_h / 2.0 + away_y * end;

        let off_x = monitor.left - union.left;
        let off_y_up = union.bottom - monitor.bottom;
        FrontMaskGeometry {
            start_x: gx_start - off_x,
            start_y: gy_start - off_y_up,
            end_x: gx_end - off_x,
            end_y: gy_end - off_y_up,
        }
    }

    /// Returns `(min_mask, max_mask, center_mask)` in `[0.0, 1.0]` over a monitor surface.
    pub fn monitor_mask_range(
        &self,
        geom: FrontMaskGeometry,
        mon_w: f64,
        mon_h: f64,
    ) -> (f64, f64, f64) {
        if !self.sweeping {
            return (self.strength, self.strength, self.strength);
        }
        let seg_x = geom.end_x - geom.start_x;
        let seg_y = geom.end_y - geom.start_y;
        let denom = (seg_x * seg_x + seg_y * seg_y).max(1e-4);
        let eval = |px: f64, py: f64| -> f64 {
            let t = ((px - geom.start_x) * seg_x + (py - geom.start_y) * seg_y) / denom;
            smootherstep(t) * self.strength
        };

        let corners = [
            eval(0.0, 0.0),
            eval(mon_w, 0.0),
            eval(0.0, mon_h),
            eval(mon_w, mon_h),
        ];
        let min_m = corners.into_iter().fold(f64::INFINITY, f64::min);
        let max_m = corners.into_iter().fold(0.0, f64::max);
        let center_m = eval(mon_w * 0.5, mon_h * 0.5);
        (min_m, max_m, center_m)
    }

    fn eased(value: f64, target: f64, dt: f64) -> f64 {
        let tau = if target > value {
            Self::ATTACK_TAU
        } else {
            Self::RELEASE_TAU
        };
        let next = value + (target - value) * (1.0 - (-dt / tau).exp());
        if (target - next).abs() < 0.003 {
            target
        } else {
            next
        }
    }

    fn turn(&mut self, dt: f64) {
        let alpha = 1.0 - (-dt / Self::TURN_TAU).exp();
        let dx = self.toward.dx + (self.target_toward.dx - self.toward.dx) * alpha;
        let dy = self.toward.dy + (self.target_toward.dy - self.toward.dy) * alpha;
        let length = (dx * dx + dy * dy).sqrt();
        let close = (self.target_toward.dx - dx).abs() < 0.01
            && (self.target_toward.dy - dy).abs() < 0.01;
        self.toward = if close || length < 0.01 {
            self.target_toward
        } else {
            SweepDirection::new(dx / length, dy / length)
        };
    }
}

/// Ken Perlin's smootherstep (`6t^5 - 15t^4 + 10t^3`) clamped to `0.0..=1.0`.
pub fn smootherstep(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Cubic Hermite smoothstep across `[from, to]`.
pub fn smoothstep(x: f64, from: f64, to: f64) -> f64 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Shield badge visibility curve matching `ShieldBadgeView.swift` (`0.8..0.98`).
pub fn badge_visibility(hiddenness: f64) -> f64 {
    smoothstep(hiddenness, 0.8, 0.98)
}
