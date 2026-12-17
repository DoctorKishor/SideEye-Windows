/// One detected face in a camera frame.
/// Angles are in degrees; `area` is bounding-box area as a fraction of the frame (`0.0..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FaceSample {
    pub yaw: f64,
    pub pitch: f64,
    pub area: f64,
    /// Head tilt toward a shoulder (degrees).
    pub roll: f64,
}

impl FaceSample {
    /// Creates a `FaceSample` with `roll = 0.0`.
    pub fn new(yaw: f64, pitch: f64, area: f64) -> Self {
        Self {
            yaw,
            pitch,
            area,
            roll: 0.0,
        }
    }

    /// Sets `roll` in degrees.
    pub fn with_roll(mut self, roll: f64) -> Self {
        self.roll = roll;
        self
    }
}

/// Calibrated or smoothed head orientation in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeadPose {
    pub yaw: f64,
    pub pitch: f64,
}

impl HeadPose {
    pub fn new(yaw: f64, pitch: f64) -> Self {
        Self { yaw, pitch }
    }
}

/// Axis-aligned rectangle in Win32 virtual screen pixel coordinates (`+x` right, `+y` down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DesktopRect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl DesktopRect {
    pub fn new(left: f64, top: f64, right: f64, bottom: f64) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(&self) -> f64 {
        (self.right - self.left).max(0.0)
    }

    pub fn height(&self) -> f64 {
        (self.bottom - self.top).max(0.0)
    }
}

/// Relative display extent around the primary monitor in multiples of primary screen width/height.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MonitorSpan {
    pub extra_left: f64,
    pub extra_right: f64,
    pub extra_above: f64,
    pub extra_below: f64,
}

impl MonitorSpan {
    pub fn from_desktop(union: DesktopRect, primary: DesktopRect) -> Self {
        let pw = primary.width().max(1.0);
        let ph = primary.height().max(1.0);
        Self {
            extra_left: ((primary.left - union.left) / pw).max(0.0),
            extra_right: ((union.right - primary.right) / pw).max(0.0),
            extra_above: ((primary.top - union.top) / ph).max(0.0),
            extra_below: ((union.bottom - primary.bottom) / ph).max(0.0),
        }
    }

    pub fn scale_for_direction(&self, yaw_offset: f64, pitch_offset: f64, pitch_weight: f64) -> f64 {
        let yaw_extra = if yaw_offset >= 0.0 {
            self.extra_left
        } else {
            self.extra_right
        };
        let pitch_extra = if pitch_offset <= 0.0 {
            self.extra_above
        } else {
            self.extra_below
        };
        let w_y = yaw_offset.abs();
        let w_p = (pitch_offset * pitch_weight).abs();
        let dir_extra = if w_y + w_p > 1e-6 {
            (w_y * yaw_extra + w_p * pitch_extra) / (w_y + w_p)
        } else {
            0.0
        };
        1.0 + 0.70 * dir_extra
    }
}

/// Tunable parameters for `ShieldEngine`, matching `SideEyeCore.ShieldConfig`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShieldConfig {
    /// Degrees of head movement allowed before any blur appears.
    pub comfort_zone: f64,
    /// Deviation at which the blur is complete.
    pub full_angle: f64,
    /// Once shielded, the comfort threshold shrinks by this much so the edge doesn't chatter.
    pub hysteresis: f64,
    /// Pitch multiplier relative to yaw.
    pub pitch_weight: f64,
    /// Roll compensation factor added back to yaw past `roll_deadband`.
    pub roll_yaw_compensation: f64,
    pub roll_deadband: f64,
    /// 1-Euro filter parameters.
    pub smoothing_min_cutoff: f64,
    pub smoothing_beta: f64,
    /// Offsets on the minor axis below this many degrees don't tilt a sweep.
    pub sweep_axis_deadband: f64,

    pub look_away_enabled: bool,
    /// Sweep blur in from the side opposite a head turn instead of fading the whole screen.
    pub directional_enabled: bool,

    pub absent_enabled: bool,
    pub absent_delay: f64,

    pub intruder_enabled: bool,
    /// Smallest extra face area fraction that counts as an intruder.
    pub intruder_min_area: f64,
    /// Maximum |yaw| and |pitch| (degrees) for a secondary face to count as looking at the screen.
    pub intruder_max_gaze_deg: f64,
    /// Continuous presence required before confirming an intruder (seconds).
    pub intruder_confirm: f64,
    /// Hold time after the intruder was last seen (seconds).
    pub intruder_hold: f64,

    /// Auto-calibration stability window (seconds) and tolerances.
    pub calibration_window: f64,
    pub calibration_max_yaw_range: f64,
    pub calibration_max_pitch_range: f64,
    pub calibration_max_yaw: f64,
    /// Time constant (seconds) for slow posture drift tracking while clear. `0.0` disables.
    pub drift_tau: f64,
    /// Relative multi-monitor spans around the primary monitor.
    pub monitor_span: MonitorSpan,
}

impl Default for ShieldConfig {
    fn default() -> Self {
        Self {
            comfort_zone: 15.0,
            full_angle: 30.0,
            hysteresis: 2.0,
            pitch_weight: 1.3,
            roll_yaw_compensation: 1.0,
            roll_deadband: 6.0,
            smoothing_min_cutoff: 1.2,
            smoothing_beta: 0.06,
            sweep_axis_deadband: 8.0,
            look_away_enabled: true,
            directional_enabled: true,
            absent_enabled: true,
            absent_delay: 0.4,
            intruder_enabled: true,
            intruder_min_area: 0.003,
            intruder_max_gaze_deg: 32.0,
            intruder_confirm: 0.2,
            intruder_hold: 1.5,
            calibration_window: 1.0,
            calibration_max_yaw_range: 6.0,
            calibration_max_pitch_range: 10.0,
            calibration_max_yaw: 20.0,
            drift_tau: 60.0,
            monitor_span: MonitorSpan::default(),
        }
    }
}

/// Active shield trigger reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShieldReason {
    None,
    LookingAway,
    Absent,
    Intruder,
}

impl ShieldReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::LookingAway => "lookingAway",
            Self::Absent => "absent",
            Self::Intruder => "intruder",
        }
    }
}

/// Unit vector in screen space (`+x` right, `+y` up) pointing toward the part of the
/// screen the viewer is still turned toward.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SweepDirection {
    pub dx: f64,
    pub dy: f64,
}

impl SweepDirection {
    pub fn new(dx: f64, dy: f64) -> Self {
        Self { dx, dy }
    }
}

/// Per-frame output produced by `ShieldEngine::process`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShieldOutput {
    /// Target blur level, `0.0` (clear) ..= `1.0` (fully shielded).
    pub level: f64,
    pub reason: ShieldReason,
    /// Smoothed head offset from the calibrated center, if a face is visible.
    pub yaw_offset: Option<f64>,
    pub pitch_offset: Option<f64>,
    pub face_count: usize,
    /// True while a face is visible but no center pose has been established yet.
    pub calibrating: bool,
    /// Non-`None` when `level` drives a directional sweep front; `None` means uniform blur.
    pub sweep_toward: Option<SweepDirection>,
}

impl ShieldOutput {
    pub const CLEAR: Self = Self {
        level: 0.0,
        reason: ShieldReason::None,
        yaw_offset: None,
        pitch_offset: None,
        face_count: 0,
        calibrating: false,
        sweep_toward: None,
    };
}

impl Default for ShieldOutput {
    fn default() -> Self {
        Self::CLEAR
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shield_config_defaults_match_reference() {
        let c = ShieldConfig::default();
        assert_eq!(c.comfort_zone, 15.0);
        assert_eq!(c.full_angle, 30.0);
        assert_eq!(c.hysteresis, 2.0);
        assert_eq!(c.pitch_weight, 1.3);
        assert_eq!(c.roll_yaw_compensation, 1.0);
        assert_eq!(c.roll_deadband, 6.0);
        assert_eq!(c.smoothing_min_cutoff, 1.2);
        assert_eq!(c.smoothing_beta, 0.06);
        assert_eq!(c.sweep_axis_deadband, 8.0);
        assert_eq!(c.absent_delay, 0.4);
        assert_eq!(c.intruder_min_area, 0.003);
        assert_eq!(c.intruder_max_gaze_deg, 32.0);
        assert_eq!(c.intruder_confirm, 0.2);
        assert_eq!(c.intruder_hold, 1.5);
        assert_eq!(c.calibration_window, 1.0);
        assert_eq!(c.calibration_max_yaw_range, 6.0);
        assert_eq!(c.calibration_max_pitch_range, 10.0);
        assert_eq!(c.calibration_max_yaw, 20.0);
        assert_eq!(c.drift_tau, 60.0);
    }

    #[test]
    fn shield_output_clear_is_zero() {
        assert_eq!(ShieldOutput::CLEAR.level, 0.0);
        assert_eq!(ShieldOutput::CLEAR.reason, ShieldReason::None);
        assert!(!ShieldOutput::CLEAR.calibrating);
    }
}
