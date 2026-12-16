// SPDX-License-Identifier: GPL-3.0-or-later

//! When a train builds by itself (task 1699, decision 1847). Two optional triggers, both off
//! unless the project's `[schedule.<name>] kind = "release"` entry turns them on: a nightly
//! build, and a build once nothing that would ship is still in flight. Each starts a private
//! build; nothing here publishes.
//!
//! Pure: the daemon gathers [`Facts`] (clock, the quiet timer, the records, the git count of
//! what landed) and asks [`decide`]. The same facts give the sidebar's one-line [`outlook`].

use crate::ci_schedule::{due_at, latest_start};

const DAY_MS: u64 = 24 * 3_600_000;
/// How long after its time a nightly build may still start (a daemon that was down at 02:30
/// builds when it comes back, until this has passed).
pub const CATCH_UP_MS: u64 = 6 * 3_600_000;
/// The least time between two automatic starts on a drain trigger, so a start the runner
/// refuses is not asked again every tick.
pub const RETRY_MS: u64 = 10 * 60_000;
/// Default settle time: how long the train must stay drained.
pub const DEFAULT_SETTLE_MS: u64 = 10 * 60_000;
/// Default minimum gap since the newest build.
pub const DEFAULT_MIN_GAP_MS: u64 = 6 * 3_600_000;

/// Where a train's schedule was declared (task 2525).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    /// The machine-local `[schedule.x] kind = "release"`; it replaces the repository's.
    #[default]
    Registration,
    /// `[train.schedule]` in `.mason/release.toml`; inert until a build has ended `ready`.
    Repository,
}

impl Source {
    fn tag(self) -> &'static str {
        match self {
            Source::Registration => "from the registration",
            Source::Repository => "from .mason/release.toml",
        }
    }
}

/// What a `kind = "release"` schedule says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// `false` (registration `enabled = false`): the train never builds by itself.
    pub enabled: bool,
    pub source: Source,
    /// Build at `nightly_at` only when this many days have passed since the newest build.
    pub every_days: u32,
    /// Minutes after midnight, local time: build once a night at this time.
    pub nightly_at: Option<u32>,
    /// Build once nothing that would ship is in flight.
    pub when_drained: bool,
    pub settle_ms: u64,
    pub min_gap_ms: u64,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            enabled: true,
            source: Source::Registration,
            every_days: 1,
            nightly_at: None,
            when_drained: false,
            settle_ms: DEFAULT_SETTLE_MS,
            min_gap_ms: DEFAULT_MIN_GAP_MS,
        }
    }
}

/// The newest build of the train (any outcome).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Newest {
    pub build: u64,
    pub created_ms: u64,
    /// It ended failed and its draft was not cleared: its changes are held back.
    pub failed: bool,
    /// When it failed (UTC ms); shown as `last build failed at 03:31`.
    pub failed_ms: u64,
}

/// What the decision reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub now: u64,
    /// Local offset from UTC, minutes.
    pub tz_min: i32,
    /// When the schedule last started a build (the once-a-night stamp, and the retry gap).
    pub last_run: u64,
    /// Since when nothing that would ship has been in flight; `None` while something is.
    pub drained_since: Option<u64>,
    /// A task that is in flight (the lowest number), for `waiting: held by #N`.
    pub busy_task: Option<u64>,
    pub newest: Option<Newest>,
    /// The train has a build that ended `ready` (a dry run records nothing, so none counts).
    pub has_ready: bool,
    /// A build of the train is running now.
    pub building: bool,
    /// Commits landed since the build the train would carry on from; `None` when unknown.
    pub landed: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Nightly,
    Drained,
}

impl Trigger {
    /// The `trigger` a build record carries.
    pub fn name(self) -> &'static str {
        match self {
            Trigger::Nightly => "nightly",
            Trigger::Drained => "drained",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Build(Trigger),
    /// Not now; the sentence is the outlook (empty when there is nothing to say).
    Wait(String),
}

fn held(f: &Facts) -> bool {
    // A failed newest build holds until something new lands. Not knowing counts as nothing.
    f.newest.as_ref().is_some_and(|n| n.failed) && !matches!(f.landed, Some(n) if n > 0)
}

/// Does the train build now, and by which trigger?
pub fn decide(s: &Settings, f: &Facts) -> Verdict {
    if !armed(s, f) {
        return Verdict::Wait(outlook(s, f).unwrap_or_default());
    }
    if f.building || held(f) || (f.newest.is_some() && f.landed == Some(0)) {
        return Verdict::Wait(outlook(s, f).unwrap_or_default());
    }
    if let Some(at) = s.nightly_at {
        let start = latest_start(f.now, at, f.tz_min);
        if gap_passed(s, f)
            && due_at(f.last_run, f.now, at, f.tz_min)
            && f.now.saturating_sub(start.max(0) as u64) <= CATCH_UP_MS
        {
            return Verdict::Build(Trigger::Nightly);
        }
    }
    if s.when_drained && drain_wait_ms(s, f) == Some(0) {
        return Verdict::Build(Trigger::Drained);
    }
    Verdict::Wait(outlook(s, f).unwrap_or_default())
}

/// Does the schedule act at all: not switched off, and a repository's waits for a first
/// ready build, so landing a release.toml never starts an unattended first build.
fn armed(s: &Settings, f: &Facts) -> bool {
    s.enabled && (s.source == Source::Registration || f.has_ready)
}

/// Have `every_days` days passed since the newest build? The catch-up window is allowed as
/// slack, so a build that started late one night does not push the next one a day further.
fn gap_passed(s: &Settings, f: &Facts) -> bool {
    match &f.newest {
        Some(n) if s.every_days > 1 => {
            f.now.saturating_sub(n.created_ms) + CATCH_UP_MS >= u64::from(s.every_days) * DAY_MS
        }
        _ => true,
    }
}

/// The date (local) the nightly build is next due, when `every_days` makes it not tomorrow.
fn next_nightly_date(s: &Settings, f: &Facts, at: u32) -> Option<String> {
    let n = f.newest.as_ref()?;
    if s.every_days <= 1 {
        return None;
    }
    let eligible = (n.created_ms + u64::from(s.every_days) * DAY_MS).saturating_sub(CATCH_UP_MS);
    let t = eligible.max(f.now) as i64;
    let off = i64::from(f.tz_min) * 60_000;
    let local = t + off;
    let mut day = local.div_euclid(DAY_MS as i64);
    if local.rem_euclid(DAY_MS as i64) > i64::from(at) * 60_000 {
        day += 1;
    }
    let (y, m, d) = crate::introspect::civil(day);
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

/// How long until a drain build may start; `None` while the train is not drained.
fn drain_wait_ms(s: &Settings, f: &Facts) -> Option<u64> {
    let since = f.drained_since?;
    let mut at = since.saturating_add(s.settle_ms);
    if let Some(n) = &f.newest {
        at = at.max(n.created_ms.saturating_add(s.min_gap_ms));
    }
    if f.last_run > 0 {
        at = at.max(f.last_run.saturating_add(RETRY_MS));
    }
    Some(at.saturating_sub(f.now))
}

fn clock(ms: u64, tz_min: i32) -> String {
    let m = (ms as i64 + i64::from(tz_min) * 60_000).div_euclid(60_000);
    let m = m.rem_euclid(24 * 60);
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// The sidebar's one line for the train, or `None` when no trigger is on.
pub fn outlook(s: &Settings, f: &Facts) -> Option<String> {
    if !s.enabled || (s.nightly_at.is_none() && !s.when_drained) {
        return None;
    }
    if s.source == Source::Repository && !f.has_ready {
        return Some(format!(
            "automatic builds start after the first ready build ({})",
            s.source.tag()
        ));
    }
    if f.building {
        let n = f.newest.as_ref().map(|n| n.build)?;
        return Some(format!("build {n} is running"));
    }
    if let (Some(n), true) = (&f.newest, held(f)) {
        return Some(format!(
            "last build failed at {}",
            clock(n.failed_ms, f.tz_min)
        ));
    }
    if let (Some(n), Some(0)) = (&f.newest, f.landed) {
        return Some(format!("nothing new since build {}", n.build));
    }
    if s.when_drained {
        if let Some(t) = f.busy_task {
            return Some(format!("waiting: held by #{t}"));
        }
        if let Some(ms) = drain_wait_ms(s, f) {
            let min = ms.div_ceil(60_000).max(1);
            return Some(format!("next build in about {min} min"));
        }
    }
    s.nightly_at.map(|a| {
        let on = next_nightly_date(s, f, a)
            .map(|d| format!(" on {d}"))
            .unwrap_or_default();
        format!(
            "next nightly build{on} at {:02}:{:02} ({})",
            a / 60,
            a % 60,
            s.source.tag()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60_000;
    const HOUR: u64 = 60 * MIN;
    const DAY: u64 = 24 * HOUR;
    // A day boundary, UTC; the zone is UTC in these tests.
    const D0: u64 = 20_000 * DAY;

    fn nightly() -> Settings {
        Settings {
            nightly_at: Some(2 * 60 + 30),
            ..Default::default()
        }
    }
    fn drain() -> Settings {
        Settings {
            when_drained: true,
            ..Default::default()
        }
    }
    fn newest(build: u64, created: u64) -> Newest {
        Newest {
            build,
            created_ms: created,
            failed: false,
            failed_ms: 0,
        }
    }
    fn facts(now: u64) -> Facts {
        Facts {
            now,
            last_run: D0 - 10 * DAY,
            landed: Some(3),
            ..Default::default()
        }
    }

    #[test]
    fn a_nightly_fires_once_per_night() {
        let s = nightly();
        let mut f = facts(D0 + 2 * HOUR + 29 * MIN);
        assert!(matches!(decide(&s, &f), Verdict::Wait(_)));
        f.now = D0 + 2 * HOUR + 30 * MIN;
        assert_eq!(decide(&s, &f), Verdict::Build(Trigger::Nightly));
        // The tick stamped it: not again that night, nor later that day.
        f.last_run = f.now;
        f.now += 5 * MIN;
        assert!(matches!(decide(&s, &f), Verdict::Wait(_)));
        f.now = D0 + 20 * HOUR;
        assert!(matches!(decide(&s, &f), Verdict::Wait(_)));
        // The next night it fires again.
        f.now = D0 + DAY + 2 * HOUR + 31 * MIN;
        assert_eq!(decide(&s, &f), Verdict::Build(Trigger::Nightly));
    }

    #[test]
    fn a_nightly_catches_up_inside_the_window_and_not_beyond_it() {
        let s = nightly();
        let late = facts(D0 + 2 * HOUR + 30 * MIN + CATCH_UP_MS);
        assert_eq!(decide(&s, &late), Verdict::Build(Trigger::Nightly));
        let too_late = facts(D0 + 2 * HOUR + 30 * MIN + CATCH_UP_MS + 1);
        assert!(matches!(decide(&s, &too_late), Verdict::Wait(_)));
    }

    #[test]
    fn a_drain_fires_after_the_settle_time_and_not_inside_the_gap() {
        let s = drain();
        let mut f = facts(D0);
        f.drained_since = Some(D0);
        f.newest = Some(newest(14, D0 - 7 * HOUR));
        f.now = D0 + 10 * MIN - 1_000;
        assert!(matches!(decide(&s, &f), Verdict::Wait(_)));
        f.now = D0 + 10 * MIN;
        assert_eq!(decide(&s, &f), Verdict::Build(Trigger::Drained));
        // The newest build is recent: wait for the gap, whatever the settle.
        f.newest = Some(newest(14, D0 + 5 * MIN - 2 * HOUR));
        f.now = D0 + HOUR;
        assert!(matches!(decide(&s, &f), Verdict::Wait(_)));
        f.now = D0 + 5 * MIN - 2 * HOUR + 6 * HOUR;
        f.drained_since = Some(D0);
        assert_eq!(decide(&s, &f), Verdict::Build(Trigger::Drained));
        // Busy work means no drained_since at all.
        f.drained_since = None;
        assert!(matches!(decide(&s, &f), Verdict::Wait(_)));
    }

    #[test]
    fn a_drain_start_is_not_asked_again_at_once() {
        let s = drain();
        let mut f = facts(D0 + HOUR);
        f.drained_since = Some(D0);
        f.last_run = f.now - MIN;
        assert!(matches!(decide(&s, &f), Verdict::Wait(_)));
        f.now = f.last_run + RETRY_MS;
        assert_eq!(decide(&s, &f), Verdict::Build(Trigger::Drained));
    }

    #[test]
    fn nothing_new_means_no_build() {
        let mut f = facts(D0 + 2 * HOUR + 31 * MIN);
        f.newest = Some(newest(14, D0 - DAY));
        f.landed = Some(0);
        f.drained_since = Some(D0);
        assert!(matches!(decide(&nightly(), &f), Verdict::Wait(_)));
        assert!(matches!(decide(&drain(), &f), Verdict::Wait(_)));
    }

    #[test]
    fn a_failed_build_is_not_retried_until_something_lands() {
        let mut f = facts(D0 + 2 * HOUR + 31 * MIN);
        f.newest = Some(Newest {
            failed: true,
            failed_ms: D0 + 2 * HOUR + 20 * MIN,
            ..newest(15, D0 + 2 * HOUR)
        });
        f.drained_since = Some(D0);
        for landed in [Some(0), None] {
            f.landed = landed;
            assert!(matches!(decide(&nightly(), &f), Verdict::Wait(_)));
            assert!(matches!(decide(&drain(), &f), Verdict::Wait(_)));
        }
        // Something new landed.
        f.landed = Some(1);
        assert_eq!(decide(&nightly(), &f), Verdict::Build(Trigger::Nightly));
        // Clearing the failure (the daemon stops marking it failed) lifts the hold.
        f.landed = None;
        f.newest.as_mut().unwrap().failed = false;
        assert_eq!(decide(&nightly(), &f), Verdict::Build(Trigger::Nightly));
    }

    #[test]
    fn a_running_build_blocks_another() {
        let mut f = facts(D0 + 2 * HOUR + 31 * MIN);
        f.building = true;
        f.newest = Some(newest(9, D0));
        assert!(matches!(decide(&nightly(), &f), Verdict::Wait(_)));
    }

    #[test]
    fn each_outlook_string_appears_in_its_case() {
        let say = |s: &Settings, f: &Facts| outlook(s, f).unwrap();
        // next build in about N min
        let mut f = facts(D0 + 6 * MIN);
        f.drained_since = Some(D0);
        f.newest = Some(newest(14, D0 - 8 * HOUR));
        assert_eq!(say(&drain(), &f), "next build in about 4 min");
        // waiting: held by #T
        let mut f = facts(D0);
        f.busy_task = Some(123);
        assert_eq!(say(&drain(), &f), "waiting: held by #123");
        // nothing new since build N
        let mut f = facts(D0);
        f.newest = Some(newest(14, D0 - DAY));
        f.landed = Some(0);
        assert_eq!(say(&drain(), &f), "nothing new since build 14");
        // last build failed at HH:MM
        let mut f = facts(D0 + 5 * HOUR);
        f.newest = Some(Newest {
            failed: true,
            failed_ms: D0 + 3 * HOUR + 31 * MIN,
            ..newest(15, D0 + 3 * HOUR)
        });
        f.landed = Some(0);
        assert_eq!(say(&drain(), &f), "last build failed at 03:31");
        // running, nightly only, and no trigger at all
        f.building = true;
        assert_eq!(say(&drain(), &f), "build 15 is running");
        assert_eq!(
            say(&nightly(), &facts(D0)),
            "next nightly build at 02:30 (from the registration)"
        );
        assert_eq!(outlook(&Settings::default(), &facts(D0)), None);
    }

    fn repo(s: Settings) -> Settings {
        Settings {
            source: Source::Repository,
            ..s
        }
    }

    #[test]
    fn every_days_waits_for_the_days_to_pass() {
        let s = Settings {
            every_days: 2,
            ..nightly()
        };
        let now = D0 + 2 * HOUR + 31 * MIN;
        let mut f = facts(now);
        f.newest = Some(newest(4, now - 30 * HOUR));
        assert!(matches!(decide(&s, &f), Verdict::Wait(_)));
        f.newest = Some(newest(4, now - 47 * HOUR));
        assert_eq!(decide(&s, &f), Verdict::Build(Trigger::Nightly));
    }

    #[test]
    fn a_repository_schedule_waits_for_a_ready_build() {
        let s = repo(nightly());
        let mut f = facts(D0 + 2 * HOUR + 31 * MIN);
        f.newest = Some(newest(4, D0 - 3 * DAY));
        assert!(matches!(decide(&s, &f), Verdict::Wait(_)));
        assert_eq!(
            outlook(&s, &f).unwrap(),
            "automatic builds start after the first ready build (from .mason/release.toml)"
        );
        f.has_ready = true;
        assert_eq!(decide(&s, &f), Verdict::Build(Trigger::Nightly));
        // A registration schedule has no such wait.
        f.has_ready = false;
        assert_eq!(decide(&nightly(), &f), Verdict::Build(Trigger::Nightly));
    }

    #[test]
    fn a_disabled_schedule_never_builds_and_says_nothing() {
        let s = Settings {
            enabled: false,
            ..nightly()
        };
        let mut f = facts(D0 + 2 * HOUR + 31 * MIN);
        f.has_ready = true;
        f.drained_since = Some(D0);
        assert_eq!(decide(&s, &f), Verdict::Wait(String::new()));
        assert_eq!(outlook(&s, &f), None);
    }

    #[test]
    fn the_outlook_names_its_source_and_the_date() {
        let mut f = facts(D0 + 6 * HOUR);
        f.has_ready = true;
        let s = repo(Settings {
            nightly_at: Some(3 * 60 + 30),
            ..Default::default()
        });
        assert_eq!(
            outlook(&s, &f).unwrap(),
            "next nightly build at 03:30 (from .mason/release.toml)"
        );
        let s2 = Settings { every_days: 3, ..s };
        f.newest = Some(newest(4, D0 + 3 * HOUR + 31 * MIN));
        let say = outlook(&s2, &f).unwrap();
        let (y, m, d) = crate::introspect::civil((D0 / DAY) as i64 + 3);
        assert_eq!(
            say,
            format!(
                "next nightly build on {y:04}-{m:02}-{d:02} at 03:30 (from .mason/release.toml)"
            )
        );
    }

    #[test]
    fn the_failure_time_is_shown_in_the_local_zone() {
        assert_eq!(clock(D0 + 3 * HOUR + 31 * MIN, 120), "05:31");
        assert_eq!(clock(D0 + 30 * MIN, -60), "23:30");
    }
}
