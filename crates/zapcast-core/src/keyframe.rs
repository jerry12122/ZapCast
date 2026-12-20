//! When to ask the publisher for a new keyframe (§12.5): right away if a keyframe was
//! lost, otherwise only after the picture has been broken for over 500 ms, and never more
//! than once per second, so a bad Wi-Fi link can't cause a request storm.

pub const BROKEN_THRESHOLD_MS: u64 = 500;
pub const MIN_INTERVAL_MS: u64 = 1_000;

#[derive(Debug, Default, Clone)]
pub struct KeyframeGate {
    broken_since: Option<u64>,
    last_request: Option<u64>,
    /// Next poll should fire even if the picture has not been broken for 500 ms.
    immediate: bool,
}

impl KeyframeGate {
    /// A frame was lost or the decoder reported an error.
    pub fn on_damage(&mut self, now_ms: u64) {
        self.broken_since.get_or_insert(now_ms);
    }

    /// A keyframe arrived and decoded: the picture is clean again.
    pub fn on_keyframe(&mut self) {
        self.broken_since = None;
        self.immediate = false;
    }

    /// Ask on the next poll, without waiting for the 500 ms broken-picture window.
    /// Used when the decoder falls back from hardware to software and needs a fresh keyframe.
    pub fn request_now(&mut self, now_ms: u64) {
        self.on_damage(now_ms);
        self.immediate = true;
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
        if self.immediate || keyframe_lost || now_ms.saturating_sub(since) >= BROKEN_THRESHOLD_MS {
            self.immediate = false;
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

    #[test]
    fn request_now_skips_the_broken_picture_wait() {
        let mut g = KeyframeGate::default();
        g.request_now(100);
        assert!(g.poll(100, false));
        assert!(!g.poll(200, false));
        g.on_keyframe();
        assert!(!g.poll(300, false));
    }
}
