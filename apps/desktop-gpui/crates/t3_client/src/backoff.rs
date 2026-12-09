//! Reconnect delays, matching the TS connection supervisor: ceiling `min(300 s, 1 s·2^(n+1))`,
//! delay drawn from `[ceiling/2, ceiling]`, reset once a session stayed up for 30 s.

use std::time::Duration;

const MAX_CEILING: Duration = Duration::from_secs(300);
/// A session that lasted this long resets the attempt count.
pub const HEALTHY_SESSION: Duration = Duration::from_secs(30);

#[derive(Debug, Default)]
pub struct Backoff {
    attempt: u32,
}

impl Backoff {
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    pub fn ceiling(attempt: u32) -> Duration {
        Duration::from_secs(1u64 << (attempt + 1).min(9)).min(MAX_CEILING)
    }

    /// The next delay for `jitter` in `[0, 1]`; advances the attempt count.
    pub fn next_delay(&mut self, jitter: f64) -> Duration {
        let ceiling = Self::ceiling(self.attempt);
        self.attempt = self.attempt.saturating_add(1);
        ceiling / 2 + (ceiling / 2).mul_f64(jitter.clamp(0.0, 1.0))
    }

    /// Called when a session ends; a long one means the server is healthy again.
    pub fn session_ended(&mut self, lasted: Duration) {
        if lasted >= HEALTHY_SESSION {
            self.attempt = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_double_within_jitter_and_cap_at_five_minutes() {
        let mut backoff = Backoff::default();
        assert_eq!(backoff.next_delay(0.0), Duration::from_secs(1));
        assert_eq!(backoff.next_delay(1.0), Duration::from_secs(4));
        assert_eq!(backoff.next_delay(0.5), Duration::from_secs(6));
        assert_eq!(backoff.attempt(), 3);
        for _ in 0..20 {
            backoff.next_delay(1.0);
        }
        assert_eq!(backoff.next_delay(1.0), Duration::from_secs(300));
        assert_eq!(backoff.next_delay(0.0), Duration::from_secs(150));
    }

    #[test]
    fn only_a_healthy_session_resets_the_count() {
        let mut backoff = Backoff::default();
        backoff.next_delay(0.0);
        backoff.next_delay(0.0);
        backoff.session_ended(Duration::from_secs(5));
        assert_eq!(backoff.attempt(), 2);
        backoff.session_ended(HEALTHY_SESSION);
        assert_eq!(backoff.attempt(), 0);
    }
}
