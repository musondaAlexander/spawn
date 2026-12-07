//! Jittered exponential backoff for reconnects (SPAWN.md §4.1: 1 s → 60 s).

use std::time::Duration;

/// Doubles from `min` to `max`; each delay is drawn uniformly from
/// `[d/2, d]` so a fleet does not reconnect in lockstep after an outage.
#[derive(Debug)]
pub(crate) struct Backoff {
    min: Duration,
    max: Duration,
    current: Duration,
}

impl Backoff {
    pub(crate) fn new(min: Duration, max: Duration) -> Self {
        Self {
            min,
            max: max.max(min),
            current: min,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.current = self.min;
    }

    /// Jumps straight to the ceiling (e.g. not enrolled yet: poll slowly).
    pub(crate) fn saturate(&mut self) {
        self.current = self.max;
    }

    pub(crate) fn next_delay(&mut self) -> Duration {
        let base = self.current;
        self.current = (base * 2).min(self.max);
        let fraction = f64::from(getrandom::u32().unwrap_or(u32::MAX)) / f64::from(u32::MAX);
        base / 2 + (base / 2).mul_f64(fraction)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grows_to_the_cap_with_jitter_in_range() {
        let mut backoff = Backoff::new(Duration::from_secs(1), Duration::from_secs(60));
        let mut ceiling = Duration::from_secs(1);
        for _ in 0..10 {
            let delay = backoff.next_delay();
            assert!(
                delay >= ceiling / 2 && delay <= ceiling,
                "{delay:?} vs {ceiling:?}"
            );
            ceiling = (ceiling * 2).min(Duration::from_secs(60));
        }
        assert!(backoff.next_delay() >= Duration::from_secs(30));
    }

    #[test]
    fn reset_returns_to_the_minimum() {
        let mut backoff = Backoff::new(Duration::from_secs(1), Duration::from_secs(60));
        backoff.saturate();
        backoff.reset();
        assert!(backoff.next_delay() <= Duration::from_secs(1));
    }
}
