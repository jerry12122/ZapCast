//! NTP-style clock offset estimation between publisher and viewer (§12.2).
//!
//! Viewer sends `ping{t1}` on its clock, publisher answers `pong{t1,t2,t3}` with its
//! receive/send times, viewer records t4. Offset = publisher_clock - viewer_clock.
//! The sample with the smallest round trip in a sliding window wins, and the offset
//! that is applied moves toward it slowly (slew) so audio never jumps.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub offset_us: i64,
    pub rtt_us: i64,
}

pub fn sample(t1: u64, t2: u64, t3: u64, t4: u64) -> Sample {
    let (t1, t2, t3, t4) = (t1 as i64, t2 as i64, t3 as i64, t4 as i64);
    Sample { offset_us: ((t2 - t1) + (t3 - t4)) / 2, rtt_us: (t4 - t1) - (t3 - t2) }
}

#[derive(Debug, Clone)]
pub struct ClockSync {
    window: Vec<Sample>,
    cap: usize,
    applied_us: Option<f64>,
    /// Max slew in microseconds per second of wall time (500 µs/s = 0.05%).
    pub max_slew_us_per_s: f64,
}

impl Default for ClockSync {
    fn default() -> Self {
        ClockSync { window: Vec::new(), cap: 8, applied_us: None, max_slew_us_per_s: 500.0 }
    }
}

impl ClockSync {
    pub fn add(&mut self, s: Sample) {
        if s.rtt_us < 0 {
            return;
        }
        self.window.push(s);
        if self.window.len() > self.cap {
            self.window.remove(0);
        }
    }

    pub fn best(&self) -> Option<Sample> {
        self.window.iter().copied().min_by_key(|s| s.rtt_us)
    }

    pub fn rtt_us(&self) -> Option<i64> {
        self.window.last().map(|s| s.rtt_us)
    }

    /// Advance the applied offset by `dt_s` seconds toward the best estimate; returns it.
    /// The first estimate is applied at once.
    pub fn tick(&mut self, dt_s: f64) -> Option<i64> {
        let target = self.best()?.offset_us as f64;
        let cur = match self.applied_us {
            None => target,
            Some(c) => {
                let step = self.max_slew_us_per_s * dt_s;
                c + (target - c).clamp(-step, step)
            }
        };
        self.applied_us = Some(cur);
        Some(cur.round() as i64)
    }

    /// Convert a publisher timestamp to the viewer clock.
    pub fn to_local(&self, remote_us: u64) -> Option<i64> {
        self.applied_us.map(|o| remote_us as i64 - o.round() as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symmetric_path_gives_exact_offset() {
        // publisher is 1_000_000 µs ahead, 2 ms each way, 1 ms processing
        let s = sample(100, 1_000_100 + 2_000, 1_000_100 + 3_000, 100 + 5_000);
        assert_eq!(s.offset_us, 1_000_000);
        assert_eq!(s.rtt_us, 4_000);
    }

    #[test]
    fn picks_min_rtt_and_slews() {
        let mut c = ClockSync::default();
        c.add(Sample { offset_us: 1000, rtt_us: 500 });
        assert_eq!(c.tick(0.0), Some(1000));
        c.add(Sample { offset_us: 9000, rtt_us: 5000 }); // noisy, ignored
        assert_eq!(c.tick(10.0), Some(1000));
        c.add(Sample { offset_us: 3000, rtt_us: 100 }); // better sample
        assert_eq!(c.tick(1.0), Some(1500));
        assert_eq!(c.tick(1.0), Some(2000));
        assert_eq!(c.tick(10.0), Some(3000));
        assert_eq!(c.to_local(10_000), Some(7_000));
    }
}
