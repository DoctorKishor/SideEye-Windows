use crate::filter::{median3, OneEuroFilter};
use crate::types::{FaceSample, HeadPose, ShieldConfig, ShieldOutput, ShieldReason, SweepDirection};

/// Turns a stream of per-frame face detections into a blur level and sweep direction.
/// Pure logic: no camera, no UI, caller supplies the monotonic clock in seconds.
#[derive(Debug, Clone)]
pub struct ShieldEngine {
    pub config: ShieldConfig,
    /// Head pose that means "looking at the screen". `None` until auto-calibration
    /// has seen a steady, roughly on-axis pose (or `recenter()` is called).
    pub center: Option<HeadPose>,

    smoothed: Option<HeadPose>,
    first_time: Option<f64>,
    last_time: Option<f64>,
    last_seen: Option<f64>,
    away_active: bool,
    away_level: f64,
    unauthorized_primary: bool,
    intruder_since: Option<f64>,
    intruder_until: Option<f64>,
    calibration_samples: Vec<(f64, HeadPose)>,
    away_sweep: Option<SweepDirection>,
    recent_yaw: Vec<f64>,
    recent_pitch: Vec<f64>,
    yaw_filter: OneEuroFilter,
    pitch_filter: OneEuroFilter,
}

impl Default for ShieldEngine {
    fn default() -> Self {
        Self::new(ShieldConfig::default(), None)
    }
}

impl ShieldEngine {
    /// Sign of yaw when the viewer turns toward their own left.
    pub const LEFT_TURN_YAW_SIGN: f64 = 1.0;
    /// Sign of pitch when the viewer tilts their head down.
    pub const DOWN_TILT_PITCH_SIGN: f64 = 1.0;
    /// A gap longer than this (seconds) without a face marks the smoothed pose stale.
    const STALE_GAP: f64 = 0.5;

    pub fn new(config: ShieldConfig, center: Option<HeadPose>) -> Self {
        Self {
            config,
            center,
            smoothed: None,
            first_time: None,
            last_time: None,
            last_seen: None,
            away_active: false,
            away_level: 0.0,
            unauthorized_primary: false,
            intruder_since: None,
            intruder_until: None,
            calibration_samples: Vec::new(),
            away_sweep: None,
            recent_yaw: Vec::new(),
            recent_pitch: Vec::new(),
            yaw_filter: OneEuroFilter::new(),
            pitch_filter: OneEuroFilter::new(),
        }
    }

    /// Makes the current smoothed head pose the new "looking at the screen" reference.
    pub fn recenter(&mut self) {
        self.center = self.smoothed;
        self.away_active = false;
        self.away_level = 0.0;
        self.away_sweep = None;
    }

    pub fn is_away_active(&self) -> bool {
        self.away_active
    }

    /// Flags that the primary viewer failed face authorization, triggering full-screen shield.
    pub fn set_unauthorized_primary(&mut self, active: bool) {
        self.unauthorized_primary = active;
    }

    /// Immediately clears any active intruder hold/confirmation and primary-face lockout.
    pub fn clear_intruder_hold(&mut self) {
        self.unauthorized_primary = false;
        self.intruder_since = None;
        self.intruder_until = None;
    }

    pub fn process(&mut self, faces: &[FaceSample], time: f64) -> ShieldOutput {
        let dt = self.last_time.map(|prev| (time - prev).max(0.0)).unwrap_or(0.0);
        self.last_time = Some(time);
        if self.first_time.is_none() {
            self.first_time = Some(time);
        }

        let mut sorted: Vec<FaceSample> = faces.to_vec();
        sorted.sort_by(|a, b| b.area.total_cmp(&a.area));

        let intruder = self.intruder_active(sorted.get(1..).unwrap_or(&[]), time);

        let mut absent = false;
        let mut offsets = None;
        if let Some(&primary) = sorted.first() {
            offsets = self.track(primary, dt, time);
        } else {
            self.calibration_samples.clear();
            let missing_for = time - self.last_seen.or(self.first_time).unwrap_or(time);
            absent = self.config.absent_enabled && missing_for >= self.config.absent_delay;
            // Otherwise hold `away_level`: a head turned past ~60° drops out of
            // detection, and that must not read as "looking at the screen".
        }

        let away = if self.config.look_away_enabled {
            self.away_level
        } else {
            0.0
        };

        let (level, reason) = if intruder || (self.unauthorized_primary && !faces.is_empty()) {
            (1.0, ShieldReason::Intruder)
        } else if absent {
            (1.0, ShieldReason::Absent)
        } else if away > 0.0 {
            (away, ShieldReason::LookingAway)
        } else {
            (0.0, ShieldReason::None)
        };

        let sweeps = reason == ShieldReason::LookingAway && self.config.directional_enabled;
        ShieldOutput {
            level,
            reason,
            yaw_offset: offsets.map(|o| o.0),
            pitch_offset: offsets.map(|o| o.1),
            face_count: faces.len(),
            calibrating: self.config.look_away_enabled
                && self.center.is_none()
                && !faces.is_empty(),
            sweep_toward: if sweeps { self.away_sweep } else { None },
        }
    }

    fn track(&mut self, face: FaceSample, dt: f64, time: f64) -> Option<(f64, f64)> {
        let stale = self
            .last_seen
            .map(|prev| time - prev > Self::STALE_GAP)
            .unwrap_or(true);
        self.last_seen = Some(time);

        if stale {
            self.recent_yaw.clear();
            self.recent_pitch.clear();
            self.yaw_filter.reset();
            self.pitch_filter.reset();
        }

        let tilt = if face.roll < 0.0 {
            (face.roll + self.config.roll_deadband).min(0.0)
        } else {
            (face.roll - self.config.roll_deadband).max(0.0)
        };
        let yaw = face.yaw + self.config.roll_yaw_compensation * tilt;

        let yaw_med = median3(&mut self.recent_yaw, yaw);
        let pitch_med = median3(&mut self.recent_pitch, face.pitch);
        let pose = HeadPose::new(
            self.yaw_filter.filter(
                yaw_med,
                dt,
                self.config.smoothing_min_cutoff,
                self.config.smoothing_beta,
            ),
            self.pitch_filter.filter(
                pitch_med,
                dt,
                self.config.smoothing_min_cutoff,
                self.config.smoothing_beta,
            ),
        );
        self.smoothed = Some(pose);

        if !self.config.look_away_enabled {
            self.away_level = 0.0;
            self.away_active = false;
            self.away_sweep = None;
            return None;
        }

        if self.center.is_none() {
            self.calibrate(pose, time);
        }
        let Some(reference) = self.center else {
            self.away_level = 0.0;
            self.away_active = false;
            return None;
        };

        let yaw_offset = pose.yaw - reference.yaw;
        let pitch_offset = pose.pitch - reference.pitch;
        let deviation = yaw_offset
            .abs()
            .max(pitch_offset.abs() * self.config.pitch_weight);

        let threshold = if self.away_active {
            self.config.comfort_zone - self.config.hysteresis
        } else {
            self.config.comfort_zone
        };
        let base_span = (self.config.full_angle - threshold).max(0.1);
        let span = base_span
            * self.config.monitor_span.scale_for_direction(
                yaw_offset,
                pitch_offset,
                self.config.pitch_weight,
            );
        self.away_level = ((deviation - threshold) / span).clamp(0.0, 1.0);
        self.away_active = self.away_level > 0.0;

        if !self.away_active && self.config.drift_tau > 0.0 {
            let alpha = 1.0 - (-dt / self.config.drift_tau).exp();
            self.center = Some(HeadPose::new(
                reference.yaw + alpha * yaw_offset,
                reference.pitch + alpha * pitch_offset,
            ));
        }

        self.away_sweep = if self.away_active {
            self.sweep_direction(yaw_offset, pitch_offset)
        } else {
            None
        };
        Some((yaw_offset, pitch_offset))
    }

    fn sweep_direction(&self, yaw_offset: f64, pitch_offset: f64) -> Option<SweepDirection> {
        let deadband = self.config.sweep_axis_deadband;
        let beyond = |value: f64| -> f64 {
            if value < 0.0 {
                (value + deadband).min(0.0)
            } else {
                (value - deadband).max(0.0)
            }
        };
        let dx = -beyond(yaw_offset) * Self::LEFT_TURN_YAW_SIGN;
        let dy = -beyond(pitch_offset * self.config.pitch_weight) * Self::DOWN_TILT_PITCH_SIGN;
        let length = (dx * dx + dy * dy).sqrt();
        if length > 0.0 {
            Some(SweepDirection::new(dx / length, dy / length))
        } else {
            self.away_sweep
        }
    }

    fn calibrate(&mut self, pose: HeadPose, time: f64) {
        self.calibration_samples.push((time, pose));
        let cutoff = time - self.config.calibration_window;
        self.calibration_samples.retain(|&(t, _)| t >= cutoff);
        let Some(&(first_time, _)) = self.calibration_samples.first() else {
            return;
        };
        if time - first_time < self.config.calibration_window * 0.9 {
            return;
        }

        let mut min_yaw = f64::INFINITY;
        let mut max_yaw = f64::NEG_INFINITY;
        let mut sum_yaw = 0.0;
        let mut min_pitch = f64::INFINITY;
        let mut max_pitch = f64::NEG_INFINITY;
        let mut sum_pitch = 0.0;

        for &(_, p) in &self.calibration_samples {
            min_yaw = min_yaw.min(p.yaw);
            max_yaw = max_yaw.max(p.yaw);
            sum_yaw += p.yaw;
            min_pitch = min_pitch.min(p.pitch);
            max_pitch = max_pitch.max(p.pitch);
            sum_pitch += p.pitch;
        }

        let n = self.calibration_samples.len() as f64;
        let mean_yaw = sum_yaw / n;
        let mean_pitch = sum_pitch / n;

        if (max_yaw - min_yaw) <= self.config.calibration_max_yaw_range
            && (max_pitch - min_pitch) <= self.config.calibration_max_pitch_range
            && mean_yaw.abs() <= self.config.calibration_max_yaw
        {
            self.center = Some(HeadPose::new(mean_yaw, mean_pitch));
            self.calibration_samples.clear();
        }
    }

    fn intruder_active(&mut self, others: &[FaceSample], time: f64) -> bool {
        if !self.config.intruder_enabled {
            self.intruder_since = None;
            self.intruder_until = None;
            return false;
        }
        if others.iter().any(|face| {
            face.area >= self.config.intruder_min_area
                && face.yaw.abs() <= self.config.intruder_max_gaze_deg
                && face.pitch.abs() <= self.config.intruder_max_gaze_deg
        }) {
            let since = self.intruder_since.unwrap_or(time);
            self.intruder_since = Some(since);
            if time - since >= self.config.intruder_confirm {
                self.intruder_until = Some(time + self.config.intruder_hold);
            }
        } else {
            self.intruder_since = None;
        }
        self.intruder_until.map(|until| time < until).unwrap_or(false)
    }
}
