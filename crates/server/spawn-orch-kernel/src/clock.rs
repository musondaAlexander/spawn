//! Time: [`Timestamp`] (Unix seconds, as stored in every table) and an
//! injectable [`Clock`] so expiry and audit times are testable.

use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Seconds since the Unix epoch (UTC). The `INTEGER` time columns use this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, sqlx::Type)]
#[sqlx(transparent)]
pub struct Timestamp(pub i64);

impl Timestamp {
    /// Converts a [`SystemTime`]; times before the epoch clamp to 0.
    #[must_use]
    pub fn from_system_time(time: SystemTime) -> Self {
        let secs = time
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        Self(i64::try_from(secs).unwrap_or(i64::MAX))
    }

    /// This timestamp plus `duration` (whole seconds), saturating.
    #[must_use]
    pub fn saturating_add(self, duration: Duration) -> Self {
        let secs = i64::try_from(duration.as_secs()).unwrap_or(i64::MAX);
        Self(self.0.saturating_add(secs))
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Source of the current time.
pub trait Clock: Send + Sync + 'static {
    /// The current time.
    fn now(&self) -> Timestamp;
}

/// The system wall clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_system_time(SystemTime::now())
    }
}

/// A clock that only moves when told to (tests). Clones share the same time.
#[derive(Debug, Clone)]
pub struct ManualClock(Arc<AtomicI64>);

impl ManualClock {
    /// A clock stopped at `start`.
    #[must_use]
    pub fn new(start: Timestamp) -> Self {
        Self(Arc::new(AtomicI64::new(start.0)))
    }

    /// Moves the clock forward.
    pub fn advance(&self, by: Duration) {
        let secs = i64::try_from(by.as_secs()).unwrap_or(i64::MAX);
        self.0.fetch_add(secs, Ordering::SeqCst);
    }

    /// Sets the clock.
    pub fn set(&self, to: Timestamp) {
        self.0.store(to.0, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Timestamp {
        Timestamp(self.0.load(Ordering::SeqCst))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_clock_moves_only_when_told() {
        let clock = ManualClock::new(Timestamp(1_000));
        let shared = clock.clone();
        assert_eq!(clock.now(), Timestamp(1_000));
        shared.advance(Duration::from_secs(90));
        assert_eq!(clock.now(), Timestamp(1_090));
        clock.set(Timestamp(5));
        assert_eq!(shared.now(), Timestamp(5));
    }

    #[test]
    fn timestamps_convert_and_saturate() {
        assert_eq!(Timestamp::from_system_time(UNIX_EPOCH), Timestamp(0));
        assert_eq!(
            Timestamp::from_system_time(UNIX_EPOCH + Duration::from_secs(42)),
            Timestamp(42)
        );
        assert_eq!(
            Timestamp(i64::MAX - 1).saturating_add(Duration::from_secs(10)),
            Timestamp(i64::MAX)
        );
        assert!(SystemClock.now() > Timestamp(1_700_000_000));
    }
}
