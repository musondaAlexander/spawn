//! One-time login links and dashboard sessions, in memory only: restarting
//! the service signs everyone out. HUMAN-EYES PATH.
//!
//! Links and session cookies are 32 random bytes. Only their SHA-256 is
//! kept, and lookups are by that hash, so neither memory nor timing gives a
//! usable value away.

use std::{
    collections::HashMap,
    fmt::Write as _,
    time::{Duration, Instant},
};

use sha2::{Digest as _, Sha256};
use spawn_orch_registry::Principal;

/// A login link works once, within this time.
pub(super) const LINK_TTL: Duration = Duration::from_secs(60);
/// A session ends after this long without use (page refreshes do not count).
const IDLE: Duration = Duration::from_secs(8 * 3600);
/// A session ends after this long in any case.
pub(super) const LIFETIME: Duration = Duration::from_secs(24 * 3600);
const MAX_LINKS: usize = 32;
const MAX_SESSIONS: usize = 64;

type Hash = [u8; 32];

pub(super) fn hash(value: &str) -> Hash {
    Sha256::digest(value.as_bytes()).into()
}

/// 32 random bytes as hex, or `None` if the system has no randomness.
fn random() -> Option<String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).ok()?;
    let mut out = String::with_capacity(64);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    Some(out)
}

struct Link {
    principal: Principal,
    expires: Instant,
}

/// A signed-in browser.
#[derive(Clone)]
pub(super) struct Session {
    pub principal: Principal,
    /// Every form carries this value back (anti-forgery).
    pub csrf: String,
    started: Instant,
    used: Instant,
}

impl Session {
    fn alive(&self, now: Instant) -> bool {
        now.duration_since(self.started) < LIFETIME && now.duration_since(self.used) < IDLE
    }
}

#[derive(Default)]
pub(super) struct Store {
    links: HashMap<Hash, Link>,
    sessions: HashMap<Hash, Session>,
}

/// Makes room for one more entry by dropping the oldest.
fn make_room<T>(map: &mut HashMap<Hash, T>, max: usize, age: impl Fn(&T) -> Instant) {
    while map.len() >= max {
        let Some(oldest) = map
            .iter()
            .min_by_key(|(_, value)| age(value))
            .map(|(key, _)| *key)
        else {
            return;
        };
        map.remove(&oldest);
    }
}

impl Store {
    /// A one-time code that signs `principal` in.
    pub fn issue_link(&mut self, principal: Principal, now: Instant) -> Option<String> {
        self.links.retain(|_, link| link.expires > now);
        make_room(&mut self.links, MAX_LINKS, |link| link.expires);
        let code = random()?;
        self.links.insert(
            hash(&code),
            Link {
                principal,
                expires: now + LINK_TTL,
            },
        );
        Some(code)
    }

    /// Uses up a link: its principal, if the link is known and fresh.
    pub fn redeem(&mut self, code: &str, now: Instant) -> Option<Principal> {
        let link = self.links.remove(&hash(code))?;
        (link.expires > now).then_some(link.principal)
    }

    /// Starts a session and returns its cookie value.
    pub fn start(&mut self, principal: Principal, now: Instant) -> Option<String> {
        self.sessions.retain(|_, session| session.alive(now));
        make_room(&mut self.sessions, MAX_SESSIONS, |session| session.used);
        let (cookie, csrf) = (random()?, random()?);
        self.sessions.insert(
            hash(&cookie),
            Session {
                principal,
                csrf,
                started: now,
                used: now,
            },
        );
        Some(cookie)
    }

    /// The live session for a cookie. `active` marks it used; a page that
    /// only refreshes itself does not keep a session alive.
    pub fn session(&mut self, cookie: &str, active: bool, now: Instant) -> Option<Session> {
        let key = hash(cookie);
        let session = self.sessions.get_mut(&key)?;
        if !session.alive(now) {
            self.sessions.remove(&key);
            return None;
        }
        if active {
            session.used = now;
        }
        Some(session.clone())
    }

    pub fn end(&mut self, cookie: &str) {
        self.sessions.remove(&hash(cookie));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use spawn_orch_kernel::{Db, EventBus, SystemClock};
    use spawn_orch_registry::{IssueApiToken, Registry, Role};

    use super::*;

    async fn principal() -> Principal {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
        db.migrate([
            spawn_orch_audit::migrator(),
            spawn_orch_registry::migrator(),
        ])
        .await
        .unwrap();
        let registry = Registry::new(db.clone(), Arc::new(SystemClock), EventBus::new());
        let token = registry
            .issue_api_token(IssueApiToken {
                user: "alex".into(),
                role: Role::Admin,
                scopes: None,
                ttl: None,
            })
            .await
            .unwrap();
        let principal = registry.authenticate(token.secret.expose()).await.unwrap();
        db.close().await;
        principal
    }

    #[tokio::test]
    async fn a_link_works_once_and_only_while_fresh() {
        let principal = principal().await;
        let mut store = Store::default();
        let now = Instant::now();
        let code = store.issue_link(principal.clone(), now).unwrap();
        assert!(store.redeem("something else", now).is_none());
        assert!(store.redeem(&code, now).is_some());
        assert!(store.redeem(&code, now).is_none(), "used up");
        let late = store.issue_link(principal, now).unwrap();
        assert!(store.redeem(&late, now + LINK_TTL).is_none(), "expired");
    }

    #[tokio::test]
    async fn sessions_end_when_idle_and_after_a_day() {
        let principal = principal().await;
        let mut store = Store::default();
        let start = Instant::now();
        let cookie = store.start(principal.clone(), start).unwrap();
        assert!(store.session(&cookie, true, start).is_some());
        assert!(store.session("forged", true, start).is_none());

        // Refreshing pages do not keep it alive; using it does.
        assert!(store.session(&cookie, false, start + IDLE / 2).is_some());
        assert!(store.session(&cookie, false, start + IDLE).is_none());

        let cookie = store.start(principal.clone(), start).unwrap();
        let mut at = start;
        while at < start + LIFETIME {
            assert!(store.session(&cookie, true, at).is_some());
            at += IDLE / 2;
        }
        assert!(store.session(&cookie, true, start + LIFETIME).is_none());

        let cookie = store.start(principal, start).unwrap();
        store.end(&cookie);
        assert!(store.session(&cookie, true, start).is_none(), "signed out");
    }

    #[tokio::test]
    async fn the_oldest_entries_make_room() {
        let principal = principal().await;
        let mut store = Store::default();
        let start = Instant::now();
        let first = store.start(principal.clone(), start).unwrap();
        for n in 0..MAX_SESSIONS {
            let at = start + Duration::from_secs(1 + n as u64);
            store.start(principal.clone(), at).unwrap();
        }
        assert_eq!(store.sessions.len(), MAX_SESSIONS);
        assert!(store.session(&first, true, start).is_none());
    }
}
