//! Audio follows video (§6): video is the master clock and is shown as soon as it is
//! decoded; audio playback speed is nudged by up to ±0.5% to close the gap, and only a
//! gap above 100 ms resets the audio buffer.

pub const MAX_RATE_DEV: f64 = 0.005;
pub const HARD_RESET_US: i64 = 100_000;
/// Inside this band no correction is applied (the ±10 ms target).
pub const DEADBAND_US: i64 = 2_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SyncAction {
    /// Play at this rate (1.0 = nominal, >1 consumes source faster).
    Rate(f64),
    /// Drop buffered audio and restart at the right position.
    Reset,
}

/// `drift_us` = pts of the audio about to play minus pts of the video frame on screen.
/// Positive means audio is ahead of video (play slower); negative means behind (play faster).
pub fn correction(drift_us: i64) -> SyncAction {
    if drift_us.abs() > HARD_RESET_US {
        return SyncAction::Reset;
    }
    if drift_us.abs() <= DEADBAND_US {
        return SyncAction::Rate(1.0);
    }
    // Close the gap in about 4 s: 20 ms drift -> 0.5%.
    let r = -(drift_us as f64) / 4_000_000.0;
    SyncAction::Rate(1.0 + r.clamp(-MAX_RATE_DEV, MAX_RATE_DEV))
}

/// Linear-interpolating resampler for interleaved f32 audio with a variable ratio.
#[derive(Debug, Clone)]
pub struct Resampler {
    channels: usize,
    pos: f64,
    prev: Vec<f32>,
}

impl Resampler {
    pub fn new(channels: usize) -> Self {
        Resampler { channels, pos: 0.0, prev: vec![0.0; channels] }
    }

    /// Consume `input` (interleaved) at `rate` input frames per output frame; append to `out`.
    pub fn process(&mut self, input: &[f32], rate: f64, out: &mut Vec<f32>) {
        let ch = self.channels;
        let n = input.len() / ch;
        if n == 0 {
            return;
        }
        // Frame -1 is `prev` (last frame of the previous block).
        let frame = |i: isize, c: usize| -> f32 { if i < 0 { self.prev[c] } else { input[i as usize * ch + c] } };
        while self.pos < (n - 1) as f64 + 1.0 - 1e-9 {
            let base = self.pos.floor();
            let frac = (self.pos - base) as f32;
            let i0 = base as isize - 1;
            for c in 0..ch {
                let a = frame(i0, c);
                let b = frame(i0 + 1, c);
                out.push(a + (b - a) * frac);
            }
            self.pos += rate;
        }
        self.pos -= n as f64;
        for c in 0..ch {
            self.prev[c] = input[(n - 1) * ch + c];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn correction_signs_and_limits() {
        assert_eq!(correction(0), SyncAction::Rate(1.0));
        assert_eq!(correction(1_500), SyncAction::Rate(1.0));
        match correction(-10_000) {
            SyncAction::Rate(r) => assert!(r > 1.0 && r <= 1.0 + MAX_RATE_DEV),
            _ => panic!(),
        }
        match correction(80_000) {
            SyncAction::Rate(r) => assert!((r - (1.0 - MAX_RATE_DEV)).abs() < 1e-12),
            _ => panic!(),
        }
        assert_eq!(correction(150_000), SyncAction::Reset);
        assert_eq!(correction(-150_000), SyncAction::Reset);
    }

    #[test]
    fn resampler_rate_changes_output_length() {
        let mut r = Resampler::new(2);
        let input: Vec<f32> = (0..960).map(|i| (i / 2) as f32).collect(); // 480 stereo frames
        let mut out = Vec::new();
        for _ in 0..100 {
            r.process(&input, 1.0, &mut out);
        }
        assert_eq!(out.len(), 480 * 2 * 100);
        let mut fast = Resampler::new(2);
        let mut out2 = Vec::new();
        for _ in 0..100 {
            fast.process(&input, 1.005, &mut out2);
        }
        let frames = out2.len() / 2;
        assert!((frames as i64 - 47_761).abs() <= 2, "{frames}");
    }

    #[test]
    fn resampler_interpolates_continuously() {
        let mut r = Resampler::new(1);
        let mut out = Vec::new();
        r.process(&[2.0, 4.0], 0.5, &mut out);
        // starts from prev (0.0) at pos 0
        assert_eq!(out, vec![0.0, 1.0, 2.0, 3.0]);
    }
}
