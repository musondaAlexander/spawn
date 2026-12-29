//! How fast to send pictures: as few as possible on the way, so that what
//! the viewer sees is always the newest, and as much detail as the
//! connection carries. Only arithmetic, no clock of its own.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// Time between two pictures at least.
pub(super) const INTERVAL: Duration = Duration::from_millis(33);
/// Detail, in bits per second.
const BEST: u32 = 8_000_000;
const WORST: u32 = 400_000;
const START: u32 = 4_000_000;
/// Pictures on the way at most, however far away the viewer is.
const MOST: usize = 12;
/// Later than the fastest one by this much: the connection is full.
const LATE: Duration = Duration::from_millis(120);
/// The detail changes at most this often, to see what a change did.
const SETTLE: Duration = Duration::from_millis(500);

/// See the module.
#[derive(Debug)]
pub(super) struct Pace {
    on_the_way: VecDeque<(u32, Instant)>,
    /// The fastest a picture has been shown after it was sent.
    fastest: Option<Duration>,
    detail: u32,
    changed: Option<Instant>,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            on_the_way: VecDeque::new(),
            fastest: None,
            detail: START,
            changed: None,
        }
    }
}

impl Pace {
    /// Whether another picture may be sent: enough to keep a connection of
    /// this length busy, and no more.
    pub(super) fn room(&self) -> bool {
        let trip = self.fastest.unwrap_or_default().as_millis() / INTERVAL.as_millis();
        let most = 2 + usize::try_from(trip).unwrap_or(MOST);
        self.on_the_way.len() < most.min(MOST)
    }

    pub(super) fn sent(&mut self, seq: u32, now: Instant) {
        self.on_the_way.push_back((seq, now));
    }

    /// The viewer has seen this picture, and so all before it.
    pub(super) fn shown(&mut self, seq: u32, now: Instant) {
        // Never one that is not on the way.
        let Some(at) = self.on_the_way.iter().position(|(sent, _)| *sent == seq) else {
            return;
        };
        let (_, sent) = self.on_the_way[at];
        self.on_the_way.drain(..=at);
        let took = now.saturating_duration_since(sent);
        let fastest = self.fastest.map_or(took, |fastest| fastest.min(took));
        self.fastest = Some(fastest);
        if self
            .changed
            .is_some_and(|changed| now.saturating_duration_since(changed) < SETTLE)
        {
            return;
        }
        let detail = if took > fastest + LATE {
            self.detail / 10 * 6
        } else {
            self.detail / 10 * 11
        };
        self.detail = detail.clamp(WORST, BEST);
        self.changed = Some(now);
    }

    /// Bits per second to encode with now.
    pub(super) fn detail(&self) -> u32 {
        self.detail
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends and shows pictures over a connection that takes `trip`.
    fn run(pace: &mut Pace, now: &mut Instant, first: u32, count: u32, trip: Duration) {
        for seq in first..first + count {
            pace.sent(seq, *now);
            *now += trip;
            pace.shown(seq, *now);
        }
    }

    #[test]
    fn pictures_never_queue_up() {
        let (mut pace, now) = (Pace::default(), Instant::now());
        let mut sent = 0;
        while pace.room() {
            pace.sent(sent, now);
            sent += 1;
        }
        assert_eq!(sent, 2, "nothing is known about the connection yet");
        pace.shown(1, now + Duration::from_millis(20));
        assert!(pace.room(), "the last one shown stands for all before it");
        pace.shown(77, now);
        assert!(pace.on_the_way.is_empty(), "never sent: means nothing");
    }

    #[test]
    fn a_long_way_carries_more_at_once_but_not_without_end() {
        let mut now = Instant::now();
        for (trip, most) in [(200, 8), (5000, MOST)] {
            let mut pace = Pace::default();
            run(&mut pace, &mut now, 0, 1, Duration::from_millis(trip));
            let mut sent = 1;
            while pace.room() {
                pace.sent(sent, now);
                sent += 1;
            }
            assert_eq!(pace.on_the_way.len(), most, "{trip} ms");
        }
    }

    #[test]
    fn detail_follows_the_connection() {
        let (mut pace, mut now) = (Pace::default(), Instant::now());
        run(&mut pace, &mut now, 0, 400, Duration::from_millis(30));
        assert!(pace.detail() > BEST / 10 * 9);
        run(&mut pace, &mut now, 400, 60, Duration::from_millis(400));
        assert_eq!(pace.detail(), WORST);
        run(&mut pace, &mut now, 460, 900, Duration::from_millis(30));
        assert!(pace.detail() > BEST / 10 * 9, "and recovers");
    }
}
