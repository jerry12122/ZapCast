//! When to ask the publisher for a new keyframe (§12.5): right away if a keyframe was
//! lost, otherwise only after the picture has been broken for over 500 ms, and never more
//! than once per second, so a bad Wi-Fi link can't cause a request storm.

pub const BROKEN_THRESHOLD_MS: u64 = 500;
pub const MIN_INTERVAL_MS: u64 = 1_000;

#[derive(Debug, Default, Clone)]
pub struct KeyframeGate {
    broken_since: Option<u64>,
    last_request: Option<u64>,
}

impl KeyframeGate {
    /// A frame was lost or the decoder reported an error.
    pub fn on_damage(&mut self, now_ms: u64) {
        self.broken_since.get_or_insert(now_ms);
    }

    /// A keyframe arrived and decoded: the picture is clean again.
    pub fn on_keyframe(&mut self) {
        self.broken_since = None;
    }

    /// Returns true when a request should be sent now.
    pub fn poll(&mut self, now_ms: u64, keyframe_lost: bool) -> bool {
        if keyframe_lost {
            self.on_damage(now_ms);
        }
        let Some(since) = self.broken_since else { return false };
        if let Some(last) = self.last_request {
            if now_ms.saturating_sub(last) < MIN_INTERVAL_MS {
                return false;
            }
        }
        if keyframe_lost || now_ms.saturating_sub(since) >= BROKEN_THRESHOLD_MS {
            self.last_request = Some(now_ms);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_500ms_then_rate_limits() {
        let mut g = KeyframeGate::default();
        assert!(!g.poll(0, false));
        g.on_damage(100);
        assert!(!g.poll(400, false));
        assert!(g.poll(600, false));
        assert!(!g.poll(700, false));
        assert!(!g.poll(1500, false));
        assert!(g.poll(1600, false));
        g.on_keyframe();
        assert!(!g.poll(5000, false));
    }

    #[test]
    fn lost_keyframe_requests_immediately() {
        let mut g = KeyframeGate::default();
        assert!(g.poll(10, true));
        assert!(!g.poll(20, true));
    }
}
