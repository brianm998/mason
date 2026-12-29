// SPDX-License-Identifier: GPL-3.0-or-later

//! When a train builds by itself (task 1699, decision 1847). Three optional triggers, all off
//! unless the project's `[schedule.<name>] kind = "release"` entry turns them on: a nightly
//! build, a build once nothing that would ship is still in flight, and (decision 3988) a build of
//! the commit a named workflow run passed on. Each starts a private build; nothing here
//! publishes.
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

/// The `trigger` of a build of the commit an `after_run` run passed on. A build record with it
/// is pinned: its `base_sha` is that commit, not the tip (decision 3988).
pub const AFTER_RUN: &str = "after-run";
/// The `trigger` of a nightly build of a commit other than the tip (task 4296): pinned as
/// [`AFTER_RUN`] is.
pub const NIGHTLY_PINNED: &str = "nightly-pinned";

/// The workflow run an `after_run` schedule waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AfterRun {
    /// The workflow's file, `gherkin.yml`.
    pub workflow: String,
    /// The run's title; a run with another title does not count.
    pub run_name: String,
}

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
    /// Build the commit a green run of this workflow tested. A trigger by itself: it is not
    /// set together with `nightly_at` or `when_drained`.
    pub after_run: Option<AfterRun>,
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
            after_run: None,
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
    /// The commit it was recorded as building.
    pub base_sha: String,
    /// It ended failed and its draft was not cleared: its changes are held back.
    pub failed: bool,
    /// When it failed (UTC ms); shown as `last build failed at 03:31`.
    pub failed_ms: u64,
}

/// What the runs of an `after_run` schedule say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tested {
    /// The runs or the repository cannot be read; why.
    Unreadable(String),
    /// No green run of the name on a commit of the base.
    Nothing,
    /// The newest such commit.
    Commit {
        sha: String,
        /// It descends from the newest build's commit and holds work of its own (more than
        /// MASON's release commits). Ignored when the train has no build.
        descends: bool,
    },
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
    /// For `after_run`: what the runs say; `None` when they were not read.
    pub tested: Option<Tested>,
    /// The last pinned start was refused without a build: the commit and why.
    pub refused: Option<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Nightly,
    Drained,
    AfterRun,
}

impl Trigger {
    /// The `trigger` a build record carries.
    pub fn name(self) -> &'static str {
        match self {
            Trigger::Nightly => "nightly",
            Trigger::Drained => "drained",
            Trigger::AfterRun => AFTER_RUN,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Build(Trigger),
    /// Not now; the sentence is the outlook (empty when there is nothing to say).
    Wait(String),
}

pub fn held(f: &Facts) -> bool {
    // A failed newest build holds until something new lands. Not knowing counts as nothing.
    f.newest.as_ref().is_some_and(|n| n.failed) && !matches!(f.landed, Some(n) if n > 0)
}

/// Does the train build now, and by which trigger?
pub fn decide(s: &Settings, f: &Facts) -> Verdict {
    if !armed(s, f) {
        return Verdict::Wait(outlook(s, f).unwrap_or_default());
    }
    if s.after_run.is_some() {
        // Its own rules: the commit, not what has landed since, says whether there is work.
        return match newer_passed(f) {
            Some(_) if !f.building && after_wait_ms(s, f) == 0 => Verdict::Build(Trigger::AfterRun),
            _ => Verdict::Wait(outlook(s, f).unwrap_or_default()),
        };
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
pub fn armed(s: &Settings, f: &Facts) -> bool {
    s.enabled && (s.source == Source::Registration || f.has_ready)
}

/// Have `every_days` days passed since the newest build? The catch-up window is allowed as
/// slack, so a build that started late one night does not push the next one a day further.
pub fn gap_passed(s: &Settings, f: &Facts) -> bool {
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

/// The tested commit a build is due for: any when the train has no build, else one that is
/// ahead of the newest build's. So a train never goes backwards, and one green run starts at
/// most one build, whatever that build's outcome.
pub fn newer_passed(f: &Facts) -> Option<&str> {
    let Some(Tested::Commit { sha, descends }) = &f.tested else {
        return None;
    };
    match &f.newest {
        Some(n) if !descends || n.base_sha == *sha => None,
        _ => Some(sha),
    }
}

/// How long `every_days`, `min_gap` and the retry gap still hold an `after_run` build back.
fn after_wait_ms(s: &Settings, f: &Facts) -> u64 {
    let mut at = 0;
    if let Some(n) = &f.newest {
        at = n.created_ms.saturating_add(s.min_gap_ms);
        if s.every_days > 1 {
            at = at
                .max((n.created_ms + u64::from(s.every_days) * DAY_MS).saturating_sub(CATCH_UP_MS));
        }
    }
    if f.last_run > 0 {
        at = at.max(f.last_run.saturating_add(RETRY_MS));
    }
    at.saturating_sub(f.now)
}

fn after_outlook(a: &AfterRun, s: &Settings, f: &Facts) -> String {
    let name = &a.run_name;
    match &f.tested {
        None => format!("waiting: the runs of {} are not read yet", a.workflow),
        Some(Tested::Unreadable(why)) => {
            format!("waiting: cannot read the runs of {}: {why}", a.workflow)
        }
        Some(Tested::Nothing) => format!("waiting for a green {name} run"),
        Some(Tested::Commit { .. }) => {
            let Some(sha) = newer_passed(f) else {
                let n = f.newest.as_ref().map_or(0, |n| n.build);
                return format!("nothing newer than build {n} has passed {name}");
            };
            if let Some((_, why)) = f.refused.as_ref().filter(|(c, _)| c == sha) {
                return why.clone();
            }
            let short = sha.get(..10).unwrap_or(sha);
            // The retry gap alone is not worth a word: the start is what is going on.
            let held = Facts {
                last_run: 0,
                ..f.clone()
            };
            match after_wait_ms(s, &held).div_ceil(60_000) {
                0 => format!("starting a build of {short}, which passed {name}"),
                min => format!("{short} passed {name}; its build starts in about {min} min"),
            }
        }
    }
}

fn clock(ms: u64, tz_min: i32) -> String {
    let m = (ms as i64 + i64::from(tz_min) * 60_000).div_euclid(60_000);
    let m = m.rem_euclid(24 * 60);
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// The sidebar's one line for the train, or `None` when no trigger is on.
pub fn outlook(s: &Settings, f: &Facts) -> Option<String> {
    if !s.enabled || (s.nightly_at.is_none() && !s.when_drained && s.after_run.is_none()) {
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
    if let Some(a) = &s.after_run {
        return Some(after_outlook(a, s, f));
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
            base_sha: "a".repeat(40),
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

    fn after() -> Settings {
        Settings {
            after_run: Some(AfterRun {
                workflow: "gherkin.yml".into(),
                run_name: "Gherkin: full".into(),
            }),
            ..Default::default()
        }
    }
    fn passed(sha: &str, descends: bool) -> Option<Tested> {
        Some(Tested::Commit {
            sha: sha.repeat(40),
            descends,
        })
    }

    #[test]
    fn after_run_builds_only_a_green_commit_ahead_of_the_newest_build() {
        let s = after();
        let mut f = facts(D0 + HOUR);
        let due = Verdict::Build(Trigger::AfterRun);
        // No build yet: any tested commit. Nothing landed since has no say.
        f.tested = passed("b", false);
        f.landed = Some(0);
        assert_eq!(decide(&s, &f), due);
        assert_eq!(
            outlook(&s, &f).unwrap(),
            "starting a build of bbbbbbbbbb, which passed Gherkin: full"
        );
        f.newest = Some(newest(4, D0 - DAY));
        f.tested = passed("b", true);
        assert_eq!(decide(&s, &f), due);
        // The same commit again, also after a failed build of it, and an older one.
        for (failed, tested) in [
            (false, passed("a", true)),
            (true, passed("a", true)),
            (false, passed("b", false)),
        ] {
            f.newest.as_mut().unwrap().failed = failed;
            f.tested = tested;
            assert!(matches!(decide(&s, &f), Verdict::Wait(_)));
            assert_eq!(
                outlook(&s, &f).unwrap(),
                "nothing newer than build 4 has passed Gherkin: full"
            );
        }
        // A newer commit after a failed build is built.
        f.tested = passed("b", true);
        assert_eq!(decide(&s, &f), due);
        f.building = true;
        assert_eq!(outlook(&s, &f).unwrap(), "build 4 is running");
        assert!(matches!(decide(&s, &f), Verdict::Wait(_)));
        f.building = false;
        for (tested, say) in [
            (
                Some(Tested::Nothing),
                "waiting for a green Gherkin: full run",
            ),
            (
                Some(Tested::Unreadable("HTTP 502".into())),
                "waiting: cannot read the runs of gherkin.yml: HTTP 502",
            ),
        ] {
            f.tested = tested;
            assert_eq!(decide(&s, &f), Verdict::Wait(say.into()));
        }
        // A refused start is said, and asked again after the retry gap.
        f.tested = passed("b", true);
        f.refused = Some(("b".repeat(40), "CI on bbbbbbbbbb is red".into()));
        f.last_run = f.now - MIN;
        assert_eq!(
            decide(&s, &f),
            Verdict::Wait("CI on bbbbbbbbbb is red".into())
        );
        f.now = f.last_run + RETRY_MS;
        assert_eq!(decide(&s, &f), due);
    }

    #[test]
    fn after_run_keeps_every_days_and_min_gap() {
        let mut f = facts(D0 + 2 * DAY);
        f.tested = passed("b", true);
        let due = Verdict::Build(Trigger::AfterRun);
        let s = after();
        f.newest = Some(newest(4, f.now - 5 * HOUR));
        assert!(matches!(decide(&s, &f), Verdict::Wait(_)));
        assert_eq!(
            outlook(&s, &f).unwrap(),
            "bbbbbbbbbb passed Gherkin: full; its build starts in about 60 min"
        );
        f.newest = Some(newest(4, f.now - 6 * HOUR));
        assert_eq!(decide(&s, &f), due);
        let s = Settings {
            every_days: 2,
            ..after()
        };
        f.newest = Some(newest(4, f.now - 30 * HOUR));
        assert!(matches!(decide(&s, &f), Verdict::Wait(_)));
        f.newest = Some(newest(4, f.now - 47 * HOUR));
        assert_eq!(decide(&s, &f), due);
    }

    #[test]
    fn the_failure_time_is_shown_in_the_local_zone() {
        assert_eq!(clock(D0 + 3 * HOUR + 31 * MIN, 120), "05:31");
        assert_eq!(clock(D0 + 30 * MIN, -60), "23:30");
    }
}
