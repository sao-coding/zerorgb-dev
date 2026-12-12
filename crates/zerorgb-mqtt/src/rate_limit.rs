use std::time::{Duration, Instant};
use zerorgb_core::Rgb;

/// Logical output sent to an external MQTT light.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightOutput {
    Off,
    On(Rgb),
}

impl LightOutput {
    pub fn approx_eq(self, other: Self, tolerance: u8) -> bool {
        match (self, other) {
            (Self::Off, Self::Off) => true,
            (Self::On(a), Self::On(b)) => {
                a.r.abs_diff(b.r) <= tolerance
                    && a.g.abs_diff(b.g) <= tolerance
                    && a.b.abs_diff(b.b) <= tolerance
            }
            _ => false,
        }
    }
}

/// Per-device rate limiter that suppresses duplicate values and coalesces rapid animation frames
/// down to `max_hz` updates per second.
#[derive(Debug)]
pub struct RateLimitedLight {
    min_interval: Duration,
    last_sent: Option<LightOutput>,
    last_sent_at: Option<Instant>,
    pending: Option<LightOutput>,
}

impl RateLimitedLight {
    pub fn new(max_hz: u32) -> Self {
        let hz = max_hz.clamp(1, 60);
        let min_interval = Duration::from_secs_f64(1.0 / f64::from(hz));
        Self {
            min_interval,
            last_sent: None,
            last_sent_at: None,
            pending: None,
        }
    }

    pub fn last_sent(&self) -> Option<LightOutput> {
        self.last_sent
    }

    pub fn last_sent_at(&self) -> Option<Instant> {
        self.last_sent_at
    }

    /// Record an externally observed state (from `state_topic`) so we don't re-send it back
    /// to `command_topic` when `ControlPlane` echoes the synced mode down to the driver.
    pub fn sync_external(&mut self, output: LightOutput) {
        self.last_sent = Some(output);
        self.pending = None;
    }

    /// Offer a new target output at `now`. Returns `Some(output)` if it should be published now;
    /// otherwise stores it as pending if it differs from `last_sent`.
    pub fn push(&mut self, output: LightOutput, now: Instant) -> Option<LightOutput> {
        if self.last_sent == Some(output) {
            self.pending = None;
            return None;
        }
        let due = self
            .last_sent_at
            .is_none_or(|t| now.duration_since(t) >= self.min_interval);
        if due {
            self.last_sent = Some(output);
            self.last_sent_at = Some(now);
            self.pending = None;
            Some(output)
        } else {
            self.pending = Some(output);
            None
        }
    }

    /// Flush a coalesced pending update if the rate-limit interval has elapsed at `now`.
    pub fn flush(&mut self, now: Instant) -> Option<LightOutput> {
        let pending = self.pending?;
        if self.last_sent == Some(pending) {
            self.pending = None;
            return None;
        }
        let due = self
            .last_sent_at
            .is_none_or(|t| now.duration_since(t) >= self.min_interval);
        if due {
            self.last_sent = Some(pending);
            self.last_sent_at = Some(now);
            self.pending = None;
            Some(pending)
        } else {
            None
        }
    }

    /// Earliest instant at which a pending update can be flushed, if one is queued.
    pub fn next_flush_at(&self) -> Option<Instant> {
        self.pending?;
        self.last_sent_at.map(|t| t + self.min_interval)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suppresses_duplicates_and_coalesces_within_window() {
        let start = Instant::now();
        let mut rl = RateLimitedLight::new(10); // 100ms interval

        // First send passes immediately.
        assert_eq!(
            rl.push(LightOutput::On(Rgb::new(10, 0, 0)), start),
            Some(LightOutput::On(Rgb::new(10, 0, 0)))
        );
        // Identical value is suppressed.
        assert_eq!(
            rl.push(
                LightOutput::On(Rgb::new(10, 0, 0)),
                start + Duration::from_millis(10)
            ),
            None
        );

        // Two rapid updates inside 100ms window are coalesced (latest wins).
        assert_eq!(
            rl.push(
                LightOutput::On(Rgb::new(20, 0, 0)),
                start + Duration::from_millis(20)
            ),
            None
        );
        assert_eq!(
            rl.push(
                LightOutput::On(Rgb::new(30, 0, 0)),
                start + Duration::from_millis(50)
            ),
            None
        );
        assert!(rl.next_flush_at().is_some());

        // Still inside window: flush returns None.
        assert_eq!(rl.flush(start + Duration::from_millis(99)), None);

        // Window elapsed: flush returns the latest value (30, 0, 0).
        assert_eq!(
            rl.flush(start + Duration::from_millis(100)),
            Some(LightOutput::On(Rgb::new(30, 0, 0)))
        );
        assert_eq!(rl.next_flush_at(), None);
    }

    #[test]
    fn cancelling_back_to_last_sent_drops_pending() {
        let start = Instant::now();
        let mut rl = RateLimitedLight::new(10);
        let red = LightOutput::On(Rgb::new(255, 0, 0));
        let blue = LightOutput::On(Rgb::new(0, 0, 255));
        assert_eq!(rl.push(red, start), Some(red));
        assert_eq!(rl.push(blue, start + Duration::from_millis(20)), None);
        // Back to red before window expires -> nothing to flush.
        assert_eq!(rl.push(red, start + Duration::from_millis(40)), None);
        assert_eq!(rl.flush(start + Duration::from_millis(150)), None);
    }
}
