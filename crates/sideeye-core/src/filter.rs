use std::f64::consts::PI;

/// Keeps a sliding window of up to 3 samples and returns the median, dropping single-frame spikes.
pub fn median3(recent: &mut Vec<f64>, value: f64) -> f64 {
    recent.push(value);
    if recent.len() > 3 {
        recent.remove(0);
    }
    let mut sorted = recent.clone();
    sorted.sort_by(f64::total_cmp);
    sorted[sorted.len() / 2]
}

/// 1-Euro filter (Casiez et al.): adaptive low-pass whose cutoff rises with signal speed.
#[derive(Debug, Clone, Copy, Default)]
pub struct OneEuroFilter {
    value: Option<f64>,
    derivative: f64,
}

impl OneEuroFilter {
    const DERIVATIVE_CUTOFF: f64 = 1.0;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.value = None;
        self.derivative = 0.0;
    }

    pub fn filter(&mut self, x: f64, dt: f64, min_cutoff: f64, beta: f64) -> f64 {
        let Some(previous) = self.value else {
            self.value = Some(x);
            return x;
        };
        if dt <= 0.0 {
            self.value = Some(x);
            return x;
        }
        let rate = (x - previous) / dt;
        self.derivative += Self::alpha(Self::DERIVATIVE_CUTOFF, dt) * (rate - self.derivative);
        let cutoff = min_cutoff + beta * self.derivative.abs();
        let next = previous + Self::alpha(cutoff, dt) * (x - previous);
        self.value = Some(next);
        next
    }

    fn alpha(cutoff: f64, dt: f64) -> f64 {
        let tau = 1.0 / (2.0 * PI * cutoff);
        1.0 / (1.0 + tau / dt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median3_rejects_single_frame_spike() {
        let mut buf = Vec::new();
        assert_eq!(median3(&mut buf, 10.0), 10.0);
        assert_eq!(median3(&mut buf, 10.0), 10.0);
        assert_eq!(median3(&mut buf, 60.0), 10.0);
        assert_eq!(median3(&mut buf, 10.0), 10.0);
        assert_eq!(buf.len(), 3);
    }

    #[test]
    fn one_euro_first_sample_and_zero_dt_passthrough() {
        let mut f = OneEuroFilter::new();
        assert_eq!(f.filter(12.5, 1.0 / 15.0, 1.2, 0.06), 12.5);
        assert_eq!(f.filter(20.0, 0.0, 1.2, 0.06), 20.0);
    }

    #[test]
    fn one_euro_attenuates_jitter_and_tracks_real_step() {
        let mut f = OneEuroFilter::new();
        let dt = 1.0 / 15.0;
        let _ = f.filter(0.0, dt, 1.2, 0.06);

        // High-frequency +-2 deg jitter should be attenuated below +-2 deg.
        let mut outputs = Vec::new();
        for i in 0..20 {
            let x = if i % 2 == 0 { 22.0 } else { 18.0 };
            outputs.push(f.filter(x, dt, 1.2, 0.06));
        }
        let steady_span = outputs[10..]
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max)
            - outputs[10..]
                .iter()
                .copied()
                .fold(f64::INFINITY, f64::min);
        assert!(steady_span < 1.5, "expected jitter attenuation, got span {steady_span}");

        // Large step change should converge rapidly.
        f.reset();
        let _ = f.filter(0.0, dt, 1.2, 0.06);
        let mut val = 0.0;
        for _ in 0..6 {
            val = f.filter(45.0, dt, 1.2, 0.06);
        }
        assert!(val > 38.0, "expected fast convergence, got {val}");
    }
}
