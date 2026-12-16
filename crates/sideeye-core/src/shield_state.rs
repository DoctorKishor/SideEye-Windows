use crate::types::{ShieldReason, SweepDirection};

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
    pub const ATTACK_TAU: f64 = 0.04;
    pub const RELEASE_TAU: f64 = 0.07;
    pub const TURN_TAU: f64 = 0.1;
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
