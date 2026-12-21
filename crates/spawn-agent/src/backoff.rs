//! Jittered exponential backoff for reconnects (SPAWN.md §4.1: 1 s → 60 s),
//! and the quicker schedule of a machine that waits for approval.

use std::time::Duration;

/// A machine waiting for approval has a person beside it, so it asks often
/// at first, then less and less: `(until this long, ceiling of the delay)`.
/// With the jitter the delays average 3 s and 10 s. Past the last step it
/// polls at the configured maximum.
const APPROVAL_POLL: [(Duration, Duration); 2] = [
    (Duration::from_secs(10 * 60), Duration::from_secs(4)),
    (Duration::from_secs(60 * 60), Duration::from_secs(13)),
];

/// Drawn uniformly from `[ceiling/2, ceiling]`.
fn jittered(ceiling: Duration) -> Duration {
    let fraction = f64::from(getrandom::u32().unwrap_or(u32::MAX)) / f64::from(u32::MAX);
    ceiling / 2 + (ceiling / 2).mul_f64(fraction)
}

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

    /// Jumps straight to the ceiling (e.g. a protocol version mismatch).
    pub(crate) fn saturate(&mut self) {
        self.current = self.max;
    }

    pub(crate) fn next_delay(&mut self) -> Duration {
        let base = self.current;
        self.current = (base * 2).min(self.max);
        jittered(base)
    }

    /// The delay before asking again whether this machine was approved,
    /// after waiting for `waited`. Never longer than the maximum.
    pub(crate) fn approval_delay(&self, waited: Duration) -> Duration {
        let ceiling = APPROVAL_POLL
            .iter()
            .find(|(until, _)| waited < *until)
            .map_or(self.max, |(_, ceiling)| *ceiling);
        jittered(ceiling.min(self.max))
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
    fn a_waiting_machine_asks_often_at_first() {
        let backoff = Backoff::new(Duration::from_secs(1), Duration::from_secs(60));
        let minutes = |n: u64| Duration::from_secs(n * 60);
        for (waited, low, high) in [
            (Duration::ZERO, 2, 4),
            (minutes(10) - Duration::from_secs(1), 2, 4),
            (minutes(10), 6, 13),
            (minutes(59), 6, 13),
            (minutes(60), 30, 60),
            (minutes(60 * 24), 30, 60),
        ] {
            for _ in 0..50 {
                let delay = backoff.approval_delay(waited);
                assert!(
                    delay >= Duration::from_secs(low) && delay <= Duration::from_secs(high),
                    "{delay:?} after {waited:?}"
                );
            }
        }
    }

    #[test]
    fn a_waiting_machine_never_exceeds_the_configured_maximum() {
        let max = Duration::from_millis(200);
        let backoff = Backoff::new(Duration::from_millis(50), max);
        for waited in [0, 60, 1200, 7200].map(Duration::from_secs) {
            assert!(backoff.approval_delay(waited) <= max);
        }
    }

    #[test]
    fn reset_returns_to_the_minimum() {
        let mut backoff = Backoff::new(Duration::from_secs(1), Duration::from_secs(60));
        backoff.saturate();
        backoff.reset();
        assert!(backoff.next_delay() <= Duration::from_secs(1));
    }
}
