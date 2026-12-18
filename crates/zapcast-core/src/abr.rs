//! Step ladder adaptive bitrate for LAN (§4.3, §12.10).
//!
//! Start high; a loss report above 2% drops one step; 10 s without loss above the
//! threshold climbs one step. At the floor and still losing, lower the resolution
//! (keep fps: blurry text beats stutter).

/// Mbps steps from the spec: 45 → 30 → 20 → 12 → 8.
pub const LADDER_KBPS: [u32; 5] = [45_000, 30_000, 20_000, 12_000, 8_000];
pub const LOSS_THRESHOLD_PCT: f32 = 2.0;
pub const UPGRADE_AFTER_MS: u64 = 10_000;
/// Wait this long after a change before reacting again, so one burst doesn't drop several steps.
pub const COOLDOWN_MS: u64 = 2_000;

/// Starting bitrate by resolution and frame rate (§4.2).
pub fn start_kbps(width: u32, height: u32, fps: u32) -> u32 {
    let px = width as u64 * height as u64;
    let base = if px >= 3840 * 2160 * 9 / 10 {
        45_000
    } else if px >= 2560 * 1440 * 9 / 10 {
        25_000
    } else if px >= 1920 * 1080 * 9 / 10 {
        15_000
    } else {
        8_000
    };
    let scaled = base as u64 * fps.clamp(24, 120) as u64 / 60;
    (scaled as u32).clamp(LADDER_KBPS[LADDER_KBPS.len() - 1], LADDER_KBPS[0])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbrDecision {
    Keep,
    SetBitrate(u32),
    /// Floor reached and still losing packets: scale the video down by this factor (keep fps).
    ReduceResolution,
    /// Loss gone after a resolution cut: restore the original resolution.
    RestoreResolution,
}

#[derive(Debug, Clone)]
pub struct Abr {
    ceiling_kbps: u32,
    current_kbps: u32,
    last_change_ms: u64,
    good_since_ms: Option<u64>,
    reduced: bool,
}

impl Abr {
    pub fn new(start_kbps: u32, now_ms: u64) -> Self {
        Abr { ceiling_kbps: start_kbps, current_kbps: start_kbps, last_change_ms: now_ms, good_since_ms: Some(now_ms), reduced: false }
    }

    pub fn current_kbps(&self) -> u32 {
        self.current_kbps
    }

    fn step_down(&self) -> Option<u32> {
        LADDER_KBPS.iter().copied().find(|&s| s < self.current_kbps)
    }

    fn step_up(&self) -> Option<u32> {
        if self.current_kbps >= self.ceiling_kbps {
            return None;
        }
        let next = LADDER_KBPS.iter().rev().copied().find(|&s| s > self.current_kbps).unwrap_or(self.ceiling_kbps);
        Some(next.min(self.ceiling_kbps))
    }

    /// Feed one loss report from the viewer.
    pub fn on_report(&mut self, loss_pct: f32, now_ms: u64) -> AbrDecision {
        let cooled = now_ms.saturating_sub(self.last_change_ms) >= COOLDOWN_MS;
        if loss_pct > LOSS_THRESHOLD_PCT {
            self.good_since_ms = None;
            if !cooled {
                return AbrDecision::Keep;
            }
            self.last_change_ms = now_ms;
            if let Some(n) = self.step_down() {
                self.current_kbps = n;
                return AbrDecision::SetBitrate(n);
            }
            if !self.reduced {
                self.reduced = true;
                return AbrDecision::ReduceResolution;
            }
            return AbrDecision::Keep;
        }
        let since = *self.good_since_ms.get_or_insert(now_ms);
        if now_ms.saturating_sub(since) >= UPGRADE_AFTER_MS && cooled {
            self.good_since_ms = Some(now_ms);
            self.last_change_ms = now_ms;
            if self.reduced {
                self.reduced = false;
                return AbrDecision::RestoreResolution;
            }
            if let Some(n) = self.step_up() {
                self.current_kbps = n;
                return AbrDecision::SetBitrate(n);
            }
        }
        AbrDecision::Keep
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_rates_follow_spec() {
        assert_eq!(start_kbps(1920, 1080, 60), 15_000);
        assert_eq!(start_kbps(2560, 1440, 60), 25_000);
        assert_eq!(start_kbps(3840, 2160, 60), 45_000);
        assert_eq!(start_kbps(3840, 2160, 120), 45_000);
        assert_eq!(start_kbps(1920, 1080, 120), 30_000);
    }

    #[test]
    fn steps_down_on_loss_and_up_when_stable() {
        let mut a = Abr::new(45_000, 0);
        assert_eq!(a.on_report(5.0, 2_000), AbrDecision::SetBitrate(30_000));
        // within cooldown: no second drop
        assert_eq!(a.on_report(5.0, 3_000), AbrDecision::Keep);
        assert_eq!(a.on_report(5.0, 4_000), AbrDecision::SetBitrate(20_000));
        assert_eq!(a.on_report(0.5, 5_000), AbrDecision::Keep);
        assert_eq!(a.on_report(0.5, 14_000), AbrDecision::Keep);
        assert_eq!(a.on_report(0.0, 15_000), AbrDecision::SetBitrate(30_000));
        assert_eq!(a.on_report(0.0, 25_000), AbrDecision::SetBitrate(45_000));
        assert_eq!(a.on_report(0.0, 40_000), AbrDecision::Keep);
    }

    #[test]
    fn floor_then_resolution_then_restore() {
        let mut a = Abr::new(15_000, 0);
        let mut t = 0;
        let mut seen = vec![];
        for _ in 0..5 {
            t += 2_000;
            seen.push(a.on_report(10.0, t));
        }
        assert_eq!(seen, vec![
            AbrDecision::SetBitrate(12_000),
            AbrDecision::SetBitrate(8_000),
            AbrDecision::ReduceResolution,
            AbrDecision::Keep,
            AbrDecision::Keep,
        ]);
        assert_eq!(a.on_report(0.0, t + 1_000), AbrDecision::Keep);
        assert_eq!(a.on_report(0.0, t + 11_000), AbrDecision::RestoreResolution);
        assert_eq!(a.on_report(0.0, t + 21_000), AbrDecision::SetBitrate(12_000));
        // never climbs above the starting ceiling
        assert_eq!(a.on_report(0.0, t + 31_000), AbrDecision::SetBitrate(15_000));
        assert_eq!(a.on_report(0.0, t + 41_000), AbrDecision::Keep);
    }
}
