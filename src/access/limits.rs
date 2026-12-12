//! The limits on what the registry does for one address: how many
//! credentials it checks that turn out wrong, and how many requests it
//! answers that come with no credentials at all.
//!
//! The counts are kept in memory, so each instance has its own and a
//! restart forgets them.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, RandomState};
use std::net::IpAddr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use tokio::sync::{Semaphore, SemaphorePermit};

/// How long a count runs from the first request that it counts. A source
/// or a name that has reached a limit is refused until then, however often
/// it comes back.
pub const WINDOW: Duration = Duration::from_secs(60);

/// How many credential checks from one source may fail within [`WINDOW`].
pub const SOURCE_FAILURES: u32 = 10;

/// How many passwords for one name may fail within [`WINDOW`], whatever
/// their sources. It is above [`SOURCE_FAILURES`], so that one source
/// can't keep a name from logging in.
pub const NAME_FAILURES: u32 = 30;

/// A limit of the registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    /// [`SOURCE_FAILURES`].
    SourceFailures,
    /// [`NAME_FAILURES`].
    NameFailures,
    /// The anonymous requests of one source.
    Anonymous,
}

/// A request that is refused because its source, or the name it logs in
/// with, has reached a limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exceeded {
    /// The limit that was reached.
    pub limit: Limit,
    /// How long the limit goes on refusing requests.
    pub retry_after: Duration,
}

impl Exceeded {
    /// What to tell the client.
    pub fn message(&self) -> &'static str {
        match self.limit {
            Limit::SourceFailures => "too many failed logins from this address: try again later",
            Limit::NameFailures => "too many failed logins with this name: try again later",
            Limit::Anonymous => {
                "too many anonymous requests from this address: log in or try again later"
            }
        }
    }

    /// The value of the `Retry-After` header of the answer: the seconds to
    /// wait, rounded up.
    pub fn retry_after_secs(&self) -> u64 {
        let whole = self.retry_after.as_secs();
        let rest = u64::from(self.retry_after.subsec_nanos() > 0);
        (whole + rest).max(1)
    }
}

/// The limits and what counts towards them now.
///
/// A source is an address, or for IPv6 the `/64` network of one, which is
/// what a single client usually has to itself.
pub struct Limits {
    source_failures: Counter<IpAddr>,
    name_failures: Counter<u64>,
    names: RandomState,
    anonymous: Counter<IpAddr>,
    passwords: Semaphore,
    refused: [AtomicU64; 3],
}

impl Limits {
    /// Limits that let each source make `anonymous_requests` requests
    /// without credentials within [`WINDOW`].
    pub fn new(anonymous_requests: u32) -> Self {
        let cores = thread::available_parallelism().map_or(1, usize::from);
        Self {
            source_failures: Counter::new(SOURCE_FAILURES),
            name_failures: Counter::new(NAME_FAILURES),
            names: RandomState::new(),
            anonymous: Counter::new(anonymous_requests),
            passwords: Semaphore::new(cores),
            refused: Default::default(),
        }
    }

    /// How many requests `limit` has refused since the server started.
    pub fn refused(&self, limit: Limit) -> u64 {
        self.refused[limit as usize].load(Ordering::Relaxed)
    }

    fn exceeded(&self, limit: Limit, retry_after: Duration) -> Exceeded {
        self.refused[limit as usize].fetch_add(1, Ordering::Relaxed);
        Exceeded { limit, retry_after }
    }

    /// Counts a request that `source` makes without credentials, unless it
    /// has made too many already.
    pub fn anonymous(&self, source: IpAddr) -> Result<(), Exceeded> {
        let taken = self.anonymous.take(network(source), Instant::now());
        taken.map_err(|retry_after| self.exceeded(Limit::Anonymous, retry_after))
    }

    /// Whether credentials from `source` may be checked: an access token,
    /// or with `name` a password for that name. They may not once the
    /// checks that [`failed`](Self::failed) have reached a limit.
    pub fn check(&self, source: IpAddr, name: Option<&str>) -> Result<(), Exceeded> {
        let now = Instant::now();
        let exceeded = |limit| move |retry_after| self.exceeded(limit, retry_after);
        self.source_failures
            .open(&network(source), now)
            .map_err(exceeded(Limit::SourceFailures))?;
        if let Some(name) = name {
            self.name_failures
                .open(&self.names.hash_one(name), now)
                .map_err(exceeded(Limit::NameFailures))?;
        }
        Ok(())
    }

    /// Waits for the turn of `source` to have a password for `name`
    /// checked, which lasts until the permit is dropped. A password takes
    /// a while to hash, so only as many are checked at a time as the
    /// machine has cores, and each of them only when the ones before it
    /// have left its source and its name under their limits.
    pub async fn password_turn(
        &self,
        source: IpAddr,
        name: &str,
    ) -> Result<SemaphorePermit<'_>, Exceeded> {
        self.check(source, Some(name))?;
        let turn = self.passwords.acquire().await;
        let turn = turn.expect("the semaphore is never closed");
        self.check(source, Some(name))?;
        Ok(turn)
    }

    /// Counts a credential check from `source` that failed: of an access
    /// token, or with `name` of a password for that name. A token can't be
    /// guessed, so a wrong one counts against its source only.
    pub fn failed(&self, source: IpAddr, name: Option<&str>) {
        let now = Instant::now();
        self.source_failures.count(network(source), now);
        if let Some(name) = name {
            self.name_failures.count(self.names.hash_one(name), now);
        }
    }
}

/// The source that `address` is counted as.
fn network(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V4(address) => IpAddr::V4(address),
        IpAddr::V6(address) => {
            let network = u128::from(address) & !u128::from(u64::MAX);
            IpAddr::from(network.to_be_bytes())
        }
    }
}

/// Counts what happens for each key, up to a limit within [`WINDOW`] of
/// the first time.
struct Counter<K> {
    limit: u32,
    counts: Mutex<Counts<K>>,
}

struct Counts<K> {
    by_key: HashMap<K, Count>,
    /// When the counts that have run out are next dropped.
    sweep: Option<Instant>,
}

struct Count {
    since: Instant,
    count: u32,
}

impl Count {
    fn runs(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.since) < WINDOW
    }
}

impl<K: Hash + Eq> Counter<K> {
    fn new(limit: u32) -> Self {
        let counts = Counts {
            by_key: HashMap::new(),
            sweep: None,
        };
        Self {
            limit,
            counts: Mutex::new(counts),
        }
    }

    /// Whether `key` is under the limit at `now`, or else for how long it
    /// stays at it.
    fn open(&self, key: &K, now: Instant) -> Result<(), Duration> {
        let counts = self.counts.lock().unwrap();
        self.open_in(&counts, key, now)
    }

    fn open_in(&self, counts: &Counts<K>, key: &K, now: Instant) -> Result<(), Duration> {
        match counts.by_key.get(key) {
            Some(count) if count.runs(now) && count.count >= self.limit => {
                Err(WINDOW - now.saturating_duration_since(count.since))
            }
            _ => Ok(()),
        }
    }

    /// Counts one more for `key` at `now`.
    fn count(&self, key: K, now: Instant) {
        let mut counts = self.counts.lock().unwrap();
        Self::count_in(&mut counts, key, now);
    }

    fn count_in(counts: &mut Counts<K>, key: K, now: Instant) {
        if counts.sweep.is_none_or(|sweep| now >= sweep) {
            counts.by_key.retain(|_, count| count.runs(now));
            counts.sweep = Some(now + WINDOW);
        }
        let count = counts.by_key.entry(key).or_insert(Count {
            since: now,
            count: 0,
        });
        if !count.runs(now) {
            *count = Count {
                since: now,
                count: 0,
            };
        }
        count.count = count.count.saturating_add(1);
    }

    /// Counts one more for `key` at `now` if that keeps it within the
    /// limit, or else says for how long nothing does.
    fn take(&self, key: K, now: Instant) -> Result<(), Duration> {
        let mut counts = self.counts.lock().unwrap();
        self.open_in(&counts, &key, now)?;
        Self::count_in(&mut counts, key, now);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn len<K>(counter: &Counter<K>) -> usize {
        counter.counts.lock().unwrap().by_key.len()
    }

    #[test]
    fn closes_a_key_at_the_limit_until_the_window_is_over() {
        let counter = Counter::new(3);
        let start = Instant::now();
        for seconds in [0, 10, 20] {
            let now = start + seconds * SECOND;
            assert_eq!(counter.open(&"a", now), Ok(()));
            counter.count("a", now);
        }
        assert_eq!(counter.open(&"a", start + 20 * SECOND), Err(40 * SECOND));
        assert_eq!(counter.open(&"a", start + 59 * SECOND), Err(SECOND));
        assert_eq!(counter.open(&"b", start + 20 * SECOND), Ok(()));
        assert_eq!(counter.open(&"a", start + 60 * SECOND), Ok(()));
    }

    #[test]
    fn starts_a_window_with_the_first_count_after_the_last_one() {
        let counter = Counter::new(2);
        let start = Instant::now();
        counter.count("a", start);
        counter.count("a", start + 70 * SECOND);
        assert_eq!(counter.open(&"a", start + 70 * SECOND), Ok(()));
        counter.count("a", start + 80 * SECOND);
        assert_eq!(counter.open(&"a", start + 80 * SECOND), Err(50 * SECOND));
        assert_eq!(counter.open(&"a", start + 130 * SECOND), Ok(()));
    }

    #[test]
    fn does_not_stay_closed_longer_for_counts_past_the_limit() {
        let counter = Counter::new(1);
        let start = Instant::now();
        for seconds in 0..30 {
            counter.count("a", start + seconds * SECOND);
        }
        assert_eq!(counter.open(&"a", start + 30 * SECOND), Err(30 * SECOND));
        assert_eq!(counter.open(&"a", start + 60 * SECOND), Ok(()));
    }

    #[test]
    fn takes_as_many_as_the_limit_in_a_window() {
        let counter = Counter::new(2);
        let start = Instant::now();
        assert_eq!(counter.take("a", start), Ok(()));
        assert_eq!(counter.take("a", start + SECOND), Ok(()));
        assert_eq!(counter.take("a", start + 2 * SECOND), Err(58 * SECOND));
        assert_eq!(counter.take("b", start + 2 * SECOND), Ok(()));
        assert_eq!(counter.take("a", start + 60 * SECOND), Ok(()));
        assert_eq!(counter.take("a", start + 61 * SECOND), Ok(()));
        assert_eq!(counter.take("a", start + 62 * SECOND), Err(58 * SECOND));
    }

    #[test]
    fn drops_the_counts_that_have_run_out() {
        let counter = Counter::new(5);
        let start = Instant::now();
        for key in 0..100 {
            counter.count(key, start + key * SECOND / 10);
        }
        assert_eq!(len(&counter), 100);
        counter.count(100, start + 65 * SECOND);
        assert_eq!(len(&counter), 50);
        counter.count(101, start + 200 * SECOND);
        assert_eq!(len(&counter), 1);
    }

    #[test]
    fn counts_an_ipv6_network_as_one_source() {
        assert_eq!(network(ip("203.0.113.9")), ip("203.0.113.9"));
        assert_eq!(network(ip("::ffff:203.0.113.9")), ip("203.0.113.9"));
        assert_eq!(network(ip("2001:db8:1:2:3:4:5:6")), ip("2001:db8:1:2::"));
        assert_ne!(
            network(ip("2001:db8:1:2::1")),
            network(ip("2001:db8:1:3::1"))
        );
    }

    #[test]
    fn refuses_a_source_whose_checks_have_failed() {
        let limits = Limits::new(100);
        let source = ip("2001:db8::1");
        for _ in 0..SOURCE_FAILURES {
            assert_eq!(limits.check(source, None), Ok(()));
            limits.failed(source, None);
        }
        let exceeded = limits.check(ip("2001:db8::2"), Some("ci")).unwrap_err();
        assert_eq!(exceeded.limit, Limit::SourceFailures);
        assert!(exceeded.retry_after <= WINDOW);
        assert_eq!(exceeded.retry_after_secs(), 60);
        assert_eq!(limits.check(ip("2001:db8:0:1::1"), None), Ok(()));
        assert_eq!(limits.anonymous(source), Ok(()));
        assert_eq!(limits.refused(Limit::SourceFailures), 1);
        assert_eq!(limits.refused(Limit::NameFailures), 0);
    }

    #[test]
    fn refuses_a_name_whose_passwords_have_failed() {
        let limits = Limits::new(100);
        let sources = (0..NAME_FAILURES).map(|n| IpAddr::from([203, 0, 113, n as u8]));
        for source in sources {
            assert_eq!(limits.check(source, Some("ci")), Ok(()));
            limits.failed(source, Some("ci"));
        }
        let other = ip("198.51.100.1");
        let exceeded = limits.check(other, Some("ci")).unwrap_err();
        assert_eq!(exceeded.limit, Limit::NameFailures);
        assert_eq!(limits.check(other, Some("deploy")), Ok(()));
        assert_eq!(limits.check(other, None), Ok(()));
        assert_eq!(limits.refused(Limit::NameFailures), 1);
    }

    #[test]
    fn does_not_count_a_wrong_token_against_a_name() {
        let limits = Limits::new(100);
        for n in 0..=NAME_FAILURES {
            limits.failed(IpAddr::from([203, 0, 113, n as u8]), None);
        }
        assert_eq!(limits.check(ip("198.51.100.1"), Some("ci")), Ok(()));
    }

    #[test]
    fn refuses_anonymous_requests_past_the_limit_of_a_source() {
        let limits = Limits::new(2);
        let source = ip("203.0.113.9");
        assert_eq!(limits.anonymous(source), Ok(()));
        assert_eq!(limits.anonymous(source), Ok(()));
        let exceeded = limits.anonymous(source).unwrap_err();
        assert_eq!(exceeded.limit, Limit::Anonymous);
        assert_eq!(limits.anonymous(ip("203.0.113.10")), Ok(()));
        assert_eq!(limits.check(source, None), Ok(()));
        assert_eq!(limits.refused(Limit::Anonymous), 1);
        assert_eq!(limits.refused(Limit::SourceFailures), 0);
    }

    #[tokio::test]
    async fn gives_no_turn_to_a_password_past_a_limit() {
        let limits = Limits::new(100);
        let source = ip("203.0.113.9");
        for _ in 0..SOURCE_FAILURES {
            drop(limits.password_turn(source, "ci").await.unwrap());
            limits.failed(source, Some("ci"));
        }
        let exceeded = limits.password_turn(source, "ci").await.unwrap_err();
        assert_eq!(exceeded.limit, Limit::SourceFailures);
    }

    #[test]
    fn rounds_the_time_to_wait_up_to_whole_seconds() {
        let exceeded = |retry_after| Exceeded {
            limit: Limit::Anonymous,
            retry_after,
        };
        assert_eq!(exceeded(Duration::from_millis(1)).retry_after_secs(), 1);
        assert_eq!(exceeded(Duration::ZERO).retry_after_secs(), 1);
        assert_eq!(
            exceeded(Duration::from_millis(59_001)).retry_after_secs(),
            60
        );
        assert_eq!(exceeded(WINDOW).retry_after_secs(), 60);
    }
}
