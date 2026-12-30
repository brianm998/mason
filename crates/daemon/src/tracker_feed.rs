// SPDX-License-Identifier: GPL-3.0-or-later

//! One request that says which repositories' issues changed (s901877). The tracker poll
//! asked every project's repository once a minute, though most have no change for weeks. The
//! projects that share a GitHub token now share one conditional read of the account's issues
//! ([`GitHub::account_issues`]), and a repository with no change there since its last good
//! listing is not asked: its poll goes on with "not modified" ([`Gated`]), so everything else a
//! poll does (dependencies, comments, mirroring) is as before.
//!
//! The feed only ever saves a request. A project is asked directly when the feed cannot be read,
//! when its last look failed, when someone asked for a refresh, and every [`DIRECT_EVERY_S`]
//! whatever the feed says (a token may not see a repository in it).

use mason_adapter_api::service::*;
use mason_adapters::github::{GitHub, IssueMark, ACCOUNT_ISSUES};
use mason_core::ProjectId;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

/// A project is asked directly at least this often.
pub const DIRECT_EVERY_S: u64 = 900;

/// How long the feed is left alone after it could not be read.
const RETRY_S: u64 = 300;

/// The API address and the token reference: who shares a feed.
pub type Key = (String, String);

/// A reading: the marks and their ETag, or `None` when nothing changed.
type Reading = Result<Option<(Vec<IssueMark>, Option<String>)>, ApiError>;

#[derive(Default)]
struct Feed {
    marks: Vec<IssueMark>,
    etag: Option<String>,
    read_at: Option<u64>,
    retry_at: u64,
    /// Counts the readings that found a change.
    seq: u64,
    /// The last `seq` at which a repository changed (lower-cased), and at which all may have.
    changed: HashMap<String, u64>,
    all_changed: u64,
}

/// The feeds, and how far each project's own listing has followed its feed.
#[derive(Default)]
pub struct Feeds {
    feeds: Mutex<HashMap<Key, Feed>>,
    /// The feed's `seq` before the project's last good direct listing, and when that was.
    settled: Mutex<HashMap<ProjectId, (u64, u64)>>,
}

/// What the feed says of one project's repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    /// Nothing changed since its last good listing: it need not be asked.
    pub quiet: bool,
    /// The reading this was judged from; `None` when there is none.
    pub seq: Option<u64>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The repositories (lower-cased) that differ between two readings, or `None` when changes may
/// have been missed: the new reading is full and shares nothing with the old one.
fn changed(old: &[IssueMark], new: &[IssueMark]) -> Option<BTreeSet<String>> {
    let id = |m: &IssueMark| (m.repo.to_lowercase(), m.number);
    let full = new.len() >= ACCOUNT_ISSUES;
    let before: HashSet<_> = old.iter().map(|m| (id(m), &m.updated)).collect();
    let fresh: Vec<&IssueMark> = new
        .iter()
        .filter(|m| !before.contains(&(id(m), &m.updated)))
        .collect();
    if full && fresh.len() == new.len() {
        return None;
    }
    let mut out: BTreeSet<String> = fresh.iter().map(|m| m.repo.to_lowercase()).collect();
    // One that is gone without having been pushed off the end was deleted or moved away.
    let there: HashSet<_> = new.iter().map(id).collect();
    let oldest = new.iter().map(|m| &m.updated).min();
    out.extend(
        old.iter()
            .filter(|m| !there.contains(&id(m)))
            .filter(|m| !full || oldest.is_some_and(|o| m.updated > *o))
            .map(|m| m.repo.to_lowercase()),
    );
    Some(out)
}

impl Feeds {
    /// Judge `repo` of project `pid`, reading the feed first when the last reading is older than
    /// `max_age_s`.
    pub fn look(
        &self,
        key: &Key,
        pid: ProjectId,
        repo: &str,
        now_s: u64,
        max_age_s: u64,
        read: &dyn Fn(Option<&str>) -> Reading,
    ) -> Look {
        let blind = Look {
            quiet: false,
            seq: None,
        };
        let mut feeds = lock(&self.feeds);
        let f = feeds.entry(key.clone()).or_default();
        if now_s < f.retry_at {
            return blind;
        }
        if f.read_at
            .is_none_or(|at| now_s.saturating_sub(at) >= max_age_s)
        {
            match read(f.etag.as_deref()) {
                Ok(None) => {}
                Ok(Some((marks, etag))) => {
                    f.seq += 1;
                    match changed(&f.marks, &marks) {
                        Some(repos) if f.read_at.is_some() => {
                            for r in repos {
                                f.changed.insert(r, f.seq);
                            }
                        }
                        _ => f.all_changed = f.seq,
                    }
                    f.marks = marks;
                    f.etag = etag;
                }
                Err(e) => {
                    tracing::debug!("the account's issues cannot be read: {e}");
                    // What happens until the next reading is not known: start over.
                    let seq = f.seq;
                    *f = Feed {
                        retry_at: now_s + RETRY_S,
                        seq,
                        ..Feed::default()
                    };
                    return blind;
                }
            }
            f.read_at = Some(now_s);
        }
        let last = f
            .changed
            .get(&repo.to_lowercase())
            .copied()
            .unwrap_or(0)
            .max(f.all_changed);
        let quiet = lock(&self.settled)
            .get(&pid)
            .is_some_and(|(seq, at)| *seq >= last && now_s.saturating_sub(*at) < DIRECT_EVERY_S);
        Look {
            quiet,
            seq: Some(f.seq),
        }
    }

    /// The project's repository was listed directly, all of it, after `seq` was read.
    pub fn settle(&self, pid: ProjectId, seq: u64, now_s: u64) {
        lock(&self.settled).insert(pid, (seq, now_s));
    }

    /// Ask the project's repository directly next time.
    pub fn unsettle(&self, pid: ProjectId) {
        lock(&self.settled).remove(&pid);
    }

    pub fn unsettle_all(&self) {
        lock(&self.settled).clear();
    }
}

/// A project's tracker whose listing is not asked for when the feed says it did not change.
pub struct Gated<'a> {
    pub inner: &'a dyn TrackerAdapter,
    pub quiet: bool,
}

impl TrackerAdapter for Gated<'_> {
    fn name(&self) -> &'static str {
        self.inner.name()
    }
    fn capabilities(&self) -> TrackerCaps {
        self.inner.capabilities()
    }
    fn list(&self, etag: Option<&str>) -> Result<Listing, ApiError> {
        if self.quiet && etag.is_some() {
            return Ok(Listing::NotModified);
        }
        self.inner.list(etag)
    }
    fn own_login(&self) -> Option<String> {
        self.inner.own_login()
    }
    fn page_cap_hit(&self) -> Option<usize> {
        self.inner.page_cap_hit()
    }
    fn mirror(&self, item: &Item, note: &str) -> Result<(), ApiError> {
        self.inner.mirror(item, note)
    }
    fn close(&self, item: &Item, note: &str) -> Result<(), ApiError> {
        self.inner.close(item, note)
    }
    fn blocked_by(&self, number: u64) -> Result<Vec<Blocker>, ApiError> {
        self.inner.blocked_by(number)
    }
    fn set_priority(&self, number: u64, priority: &str) -> Result<(), ApiError> {
        self.inner.set_priority(number, priority)
    }
    fn comments(&self, number: u64, since_ms: u64) -> Result<Vec<Comment>, ApiError> {
        self.inner.comments(number, since_ms)
    }
}

/// The feed's reader for a tracker registration.
pub fn reader(api: &str, token: &str) -> Result<GitHub, String> {
    crate::services::account_host(api, token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn mark(repo: &str, number: u64, updated: &str) -> IssueMark {
        IssueMark {
            repo: repo.into(),
            number,
            updated: updated.into(),
        }
    }

    fn names(s: &[&str]) -> Option<BTreeSet<String>> {
        Some(s.iter().map(|x| x.to_string()).collect())
    }

    #[test]
    fn a_change_a_new_issue_and_a_lost_one_name_their_repository() {
        let old = [
            mark("o/A", 1, "5"),
            mark("o/b", 1, "4"),
            mark("o/c", 1, "3"),
        ];
        assert_eq!(changed(&old, &old), names(&[]));
        let new = [
            mark("o/b", 1, "6"),
            mark("o/A", 1, "5"),
            mark("o/c", 1, "3"),
        ];
        assert_eq!(changed(&old, &new), names(&["o/b"]));
        let new = [
            mark("o/A", 2, "6"),
            old[0].clone(),
            old[1].clone(),
            old[2].clone(),
        ];
        assert_eq!(changed(&old, &new), names(&["o/a"]));
        assert_eq!(changed(&old, &old[..2]), names(&["o/c"]), "deleted");
    }

    #[test]
    fn a_full_reading_pushes_old_ones_off_and_one_that_shares_nothing_is_all_changed() {
        let at = |n: usize| format!("{:05}", 10_000 - n);
        let old: Vec<_> = (0..ACCOUNT_ISSUES)
            .map(|n| mark("o/a", n as u64, &at(n)))
            .collect();
        let mut new = vec![mark("o/b", 1, "20000")];
        new.extend(old[..ACCOUNT_ISSUES - 1].iter().cloned());
        assert_eq!(changed(&old, &new), names(&["o/b"]), "the last fell off");
        let other: Vec<_> = (0..ACCOUNT_ISSUES)
            .map(|n| mark("o/b", n as u64, "20000"))
            .collect();
        assert_eq!(changed(&old, &other), None);
    }

    #[test]
    fn a_project_is_asked_until_settled_then_only_after_a_change_or_a_while() {
        let f = Feeds::default();
        let key = ("api".to_string(), "tok".to_string());
        let (a, b) = (ProjectId(1), ProjectId(2));
        let answer: RefCell<Reading> =
            RefCell::new(Ok(Some((vec![mark("o/a", 1, "1")], Some("e".into())))));
        let asked = RefCell::new(0);
        let read = |_: Option<&str>| {
            *asked.borrow_mut() += 1;
            answer.borrow().clone()
        };
        let look = |pid, repo: &str, now| f.look(&key, pid, repo, now, 30, &read);
        // Never listed: asked. Both projects are judged from one reading.
        let l = look(a, "o/a", 0);
        assert!(!l.quiet && !look(b, "o/b", 1).quiet);
        assert_eq!(*asked.borrow(), 1);
        f.settle(a, l.seq.unwrap(), 0);
        f.settle(b, l.seq.unwrap(), 0);
        *answer.borrow_mut() = Ok(None);
        assert!(look(a, "o/a", 60).quiet && look(b, "O/B", 60).quiet);
        // A change in one leaves the other quiet, and stays until that one has been listed.
        *answer.borrow_mut() = Ok(Some((vec![mark("o/a", 1, "2")], Some("e2".into()))));
        let l = look(a, "o/a", 120);
        assert!(!l.quiet && look(b, "o/b", 120).quiet);
        *answer.borrow_mut() = Ok(None);
        assert!(!look(a, "o/a", 180).quiet, "not listed since the change");
        f.settle(a, l.seq.unwrap(), 180);
        assert!(look(a, "o/a", 240).quiet);
        // A refresh asks, and so does time.
        f.unsettle(a);
        assert!(!look(a, "o/a", 300).quiet);
        assert!(!look(b, "o/b", DIRECT_EVERY_S).quiet);
    }

    #[test]
    fn a_feed_that_cannot_be_read_never_makes_a_project_quiet_and_starts_over() {
        let f = Feeds::default();
        let key = ("api".to_string(), "tok".to_string());
        let p = ProjectId(1);
        let page = || Ok(Some((vec![mark("o/a", 1, "1")], Some("e".into()))));
        let l = f.look(&key, p, "o/a", 0, 30, &|_| page());
        f.settle(p, l.seq.unwrap(), 0);
        let down = |_: Option<&str>| Err(ApiError::new(ErrorKind::Unavailable, "down"));
        let l = f.look(&key, p, "o/a", 60, 30, &down);
        assert_eq!((l.quiet, l.seq), (false, None));
        let never = |_: Option<&str>| -> Reading { panic!("asked again at once") };
        assert!(!f.look(&key, p, "o/a", 120, 30, &never).quiet);
        // Read again without an ETag, and the project is listed once more.
        let back = |e: Option<&str>| {
            assert_eq!(e, None);
            page()
        };
        assert!(!f.look(&key, p, "o/a", 60 + RETRY_S, 30, &back).quiet);
    }
}
