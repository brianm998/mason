// SPDX-License-Identifier: GPL-3.0-or-later

//! The one nightly release scheduler (task 4291, decision 4124). Every tick inside
//! `[release_window]` it gathers the trains that have something to build, asks
//! `mason_core::release_night` (the order and start rules) and acts: in `on` it starts builds
//! through the same `releases::commands::start` the owner uses, in `watch` it only records what
//! it would have started. A running build is never cancelled.
//!
//! The owner's requests for one night are in [`requests`] (task 4292). Each input a later task
//! fills has its own file here and answers "unknown" for now.

pub(crate) mod busy;
mod busy_nights;
pub mod card;
pub(crate) mod commit;
pub mod failures;
pub(crate) mod others;
pub mod record;
pub mod requests;
pub mod runners;
mod soon;

use crate::config::{ProjectCfg, ReleaseWindowMode as Mode};
use crate::daemon::Daemon;
use crate::release_schedule::{all_specs, facts};
use crate::releases::commands::{self, StartReq};
use crate::schedule::Spec;
use mason_core::release_auto::{
    armed, gap_passed, held, newer_passed, Settings, AFTER_RUN, NIGHTLY_PINNED,
};
use mason_core::release_night::{self as rules, Action, Candidate, Request, Room, Running, Window};
use mason_core::*;
use mason_engine::World;
use mason_store::ScheduleRow;
use record::{Night, Record};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The schedule row whose line says where the night stands.
pub const ROW: &str = "release-night";
/// How long after a refusal the same train is tried again.
pub const RETRY_MS: u64 = 10 * 60_000;
const DAY_MS: u64 = 24 * 3_600_000;

/// Is there anything for a tick to do: the scheduler is on or watching, or its row still says so.
pub(crate) fn wants_tick(d: &Daemon) -> bool {
    d.cfg.release_window.mode != Mode::Off
        || d.store
            .schedule(ROW)
            .ok()
            .flatten()
            .is_some_and(|r| r.last_status != "off")
}

fn key(project: &str, train: &str) -> String {
    format!("{project}/{train}")
}

/// Why tonight's start of a train was refused, for the line of its release schedule.
pub(crate) fn outlook(
    d: &Daemon,
    project: &ProjectCfg,
    train: Option<&str>,
    now: u64,
) -> Option<String> {
    let r = record::load(d);
    // A night asked about before it opens has nothing to say yet.
    let night = r.nights.iter().rev().find(|n| n.start_ms <= now)?;
    let prefix = format!("{}/", project.id);
    let mut found = night.trains.iter().filter(|(k, _)| match train {
        Some(t) => **k == key(&project.id, t),
        None => k.starts_with(&prefix),
    });
    let (_, t) = found
        .next()
        .filter(|_| train.is_some() || found.next().is_none())?;
    (t.started_at.is_none() && (t.not_before_ms.is_some() || t.why.starts_with("waiting:")))
        .then(|| t.why.clone())
}

/// What acting on one candidate needs beside what the rules read.
struct Extra {
    pinned: Option<String>,
    newest_build: u64,
}

#[derive(Default)]
struct Gathered {
    candidates: Vec<Candidate>,
    extra: BTreeMap<String, Extra>,
    /// Trains that cannot be judged, and why.
    unknown: Vec<(String, String)>,
    /// Trains skipped because a fix task is open, with the line to show.
    skips: BTreeMap<String, String>,
}

/// Tickets landed between the commits `since` and `upto` that the train's users would get: the
/// release accounting's merge-to-task rule, from the last ready build's commit.
fn tickets_since(
    project: &ProjectCfg,
    train: &str,
    since: Option<&str>,
    upto: &str,
) -> Result<u64, String> {
    let cfg = crate::releases::version::config_of(project)?;
    let t = cfg.train(train).ok_or("no such train")?;
    let commits = crate::releases::accounting::commits_range(project, since, upto)?;
    Ok(mason_releases::accounting::landed(t, &commits).tasks.len() as u64)
}

/// The trains of a project the night looks at, each with the schedule that speaks for it.
fn scheduled(
    d: &Arc<Daemon>,
    pid: ProjectId,
    project: &ProjectCfg,
) -> Vec<(Spec, Settings, String)> {
    // A fixed-time schedule for the same train must never bypass its named run.
    let mut specs = all_specs(project);
    // Nor a drained one bypass either: the stable sort below keeps the timed ones first.
    specs.sort_by_key(|spec| {
        let release = spec.release.as_ref();
        !release.is_some_and(|r| others::is_timed(&r.settings))
    });
    specs.sort_by_key(|spec| {
        spec.release
            .as_ref()
            .is_none_or(|r| r.settings.after_run.is_none())
    });
    let mut seen = std::collections::BTreeSet::new();
    specs
        .into_iter()
        .filter_map(|spec| {
            let rel = spec.release.as_ref()?;
            let s = rel.settings.clone();
            if !s.enabled || !(others::is_timed(&s) || s.when_drained) {
                return None;
            }
            let train = commands::train_name(d, pid, rel.train.as_deref()).ok()?;
            seen.insert(train.clone()).then_some((spec, s, train))
        })
        .collect()
}

fn builds_of<'a>(
    w: &'a World,
    pid: ProjectId,
    train: &'a str,
) -> impl Iterator<Item = &'a BuildRecord> {
    w.releases
        .values()
        .filter(move |r| r.project == pid && r.train == train)
}

fn last_ready<'a>(w: &'a World, pid: ProjectId, train: &'a str) -> Option<&'a BuildRecord> {
    builds_of(w, pid, train)
        .filter(|r| r.outcome == Some(ReleaseOutcome::Ready))
        .max_by_key(|r| r.build)
}

/// The candidates: trains with an enabled release schedule that has `at`, `after_run` or
/// (with no other such schedule for the train) `when_drained`,
/// `every_days` still applying. A train in `done` already had its turn tonight.
/// With `ask_ci_until` (the window's end) a train takes the commit whose CI is green.
fn gather(
    d: &Arc<Daemon>,
    w: &World,
    now: u64,
    tz_min: i32,
    ask_ci_until: Option<u64>,
    done: &dyn Fn(&str) -> bool,
    asked: &dyn Fn(&str) -> Request,
) -> Gathered {
    let mut out = Gathered::default();
    for (pid, project) in d.projects() {
        let mut next = None;
        for (spec, s, train) in scheduled(d, pid, project) {
            let s = &s;
            let k = key(&project.id, &train);
            if done(&k) {
                continue;
            }
            let name = crate::schedule::row_name(&project.id, &spec.name);
            let row = d.store.schedule(&name).ok().flatten().unwrap_or_default();
            let f = match facts(d, project, &spec, &row, now, tz_min) {
                Ok(f) => f,
                Err(e) => {
                    out.unknown.push((k, format!("cannot tell: {e}")));
                    continue;
                }
            };
            if !armed(s, &f) || !gap_passed(s, &f) {
                continue;
            }
            let builds = || builds_of(w, pid, &train);
            let ready = last_ready(w, pid, &train);
            let since = ready.map(|r| r.base_sha.as_str());
            let count = |upto: &str| {
                tickets_since(project, &train, since, upto)
                    .map_err(|e| format!("cannot count its tickets: {e}"))
            };
            let mut tickets = match count(&project.base_ref()) {
                Ok(n) => n,
                Err(e) => {
                    out.unknown.push((k, e));
                    continue;
                }
            };
            let mut pinned = s
                .after_run
                .as_ref()
                .and_then(|_| newer_passed(&f))
                .map(String::from);
            let request = asked(&project.id);
            let failed = failures::judge(w, pid, &train, request);
            if let Some(why) = &failed.skip {
                out.skips.insert(k.clone(), format!("skipped: {why}"));
            }
            // A failed newest build is not tried again until something new has landed.
            let hold = if failed.skip.is_some() {
                failed.skip
            } else if held(&f) {
                Some("the last build failed and nothing has landed since".to_string())
            } else if s.after_run.is_some() && pinned.is_none() {
                Some("no newer commit has passed its run".to_string())
            } else {
                None
            };
            let usual_ms = ready.and_then(|r| crate::releases::lost::usual_ms(w, r));
            // An `after_run` train takes its tested commit; any other, the commit whose CI is
            // green (task 4296).
            if let Some(end_ms) =
                ask_ci_until.filter(|_| hold.is_none() && s.after_run.is_none() && tickets > 0)
            {
                let newest = f.newest.as_ref().map(|n| (n.build, n.base_sha.as_str()));
                let last_safe = end_ms.checked_sub(usual_ms.unwrap_or(rules::DEFAULT_BUILD_MS));
                match commit::choose(d, pid, project, newest, last_safe, now) {
                    Ok(choice) => pinned = choice,
                    Err(why) => {
                        out.unknown.push((k, why));
                        continue;
                    }
                }
            }
            // A pinned build ships only what its commit holds.
            if let Some(sha) = pinned.as_deref().filter(|_| tickets > 0) {
                match count(sha) {
                    Ok(0) => {
                        let short = sha.get(..10).unwrap_or(sha);
                        let why =
                            format!("waiting: {short} holds no ticket since the last ready build");
                        out.unknown.push((k, why));
                        continue;
                    }
                    Ok(n) => tickets = n,
                    Err(e) => {
                        out.unknown.push((k, e));
                        continue;
                    }
                }
            }
            let ticket = *next.get_or_insert_with(|| soon::of(d, w, pid, &project.id, now));
            out.candidates.push(Candidate {
                project: project.id.clone(),
                train: train.clone(),
                priority: d
                    .cfg
                    .release_window
                    .priority
                    .get(&project.id)
                    .copied()
                    .unwrap_or(0),
                request,
                tickets,
                ready_age_ms: ready.map(|r| now.saturating_sub(r.created_at.0)),
                ticket_due_ms: ticket.map(|(at, _)| at),
                ticket_id: ticket.map(|(_, id)| id),
                usual_ms,
                needs: runners::needs(d, &project.id, &train),
                hold,
                not_before_ms: None,
                busy_nights: 0,
                busy: None,
                go_last: failed.go_last,
            });
            out.extra.insert(
                k,
                Extra {
                    pinned,
                    newest_build: builds().map(|r| r.build).max().unwrap_or(0),
                },
            );
        }
    }
    out
}

/// What runs now, and in `watch` what would be running.
fn room(d: &Daemon, w: &World, night: Option<&Night>, watch: bool, now: u64) -> Room {
    let name = |id: ProjectId| d.project(id).map(|p| p.id.clone()).unwrap_or_default();
    let running = |project: String, train: String, owners: bool| Running {
        needs: runners::needs(d, &project, &train),
        project,
        train,
        owners,
    };
    let mut list: Vec<Running> = w
        .releases
        .values()
        .filter(|r| !r.finished())
        .map(|r| {
            let owners = others::owners(&r.trigger);
            running(name(r.project), r.train.clone(), owners)
        })
        .collect();
    for (k, t) in night.filter(|_| watch).into_iter().flat_map(|n| &n.trains) {
        if t.would_until.is_some_and(|u| now < u) {
            if let Some((p, train)) = k.split_once('/') {
                list.push(running(p.into(), train.into(), false));
            }
        }
    }
    let free = runners::free(d, w, now);
    Room {
        running: list,
        free: free.free,
        limits: free.limits,
        unknown: free.unknown,
    }
}

/// Fill in what became of the builds, and settle a start a restart cut off.
fn settle(d: &Daemon, w: &World, r: &mut Record) {
    for night in &mut r.nights {
        for (k, t) in &mut night.trains {
            let Some((project, train)) = k.split_once('/') else {
                continue;
            };
            let Some(pid) = d.project_id_by_name(project) else {
                continue;
            };
            let mut builds = w
                .releases
                .values()
                .filter(|b| b.project == pid && b.train == train);
            if t.started_at.is_some() && t.build.is_none() {
                t.build = builds
                    .clone()
                    .filter(|b| {
                        let automatic =
                            ["nightly", NIGHTLY_PINNED, AFTER_RUN].contains(&b.trigger.as_str());
                        b.build > t.before_build && automatic
                    })
                    .map(|b| b.build)
                    .min();
                if t.build.is_none() {
                    // It never began: the train has not had its turn.
                    t.started_at = None;
                }
            }
            if let Some(n) = t.build {
                if let Some(b) = builds.find(|b| b.build == n) {
                    t.outcome = b.outcome.map(|o| o.name().to_string());
                }
            }
        }
    }
}

/// Start `c`, or in `watch` record that it would start now.
#[allow(clippy::too_many_arguments)]
fn attempt(d: &Arc<Daemon>, r: &mut Record, c: &Candidate, extra: &Extra, mode: Mode, now: u64) {
    let k = key(&c.project, &c.train);
    let pinned = extra.pinned.as_deref();
    let refusal = commands::would_refuse(d, &c.project, &c.train, pinned).err();
    let Some(night) = r.nights.last_mut() else {
        return;
    };
    let t = night.trains.entry(k.clone()).or_default();
    if let Some(why) = refusal {
        t.not_before_ms = Some(now + RETRY_MS);
        t.say(now, &why);
        return;
    }
    t.not_before_ms = None;
    if mode == Mode::Watch {
        busy_nights::reset(d, &k);
        t.would_at = Some(now);
        t.would_until = Some(now + c.usual_ms.unwrap_or(rules::DEFAULT_BUILD_MS));
        t.say(now, "it would start now");
        return;
    }
    // Kept before the start, so that a restart during it does not start a second one.
    t.started_at = Some(now);
    t.before_build = extra.newest_build;
    record::save(d, r);
    let said = commands::start(
        d,
        &StartReq {
            project: c.project.clone(),
            train: Some(c.train.clone()),
            trigger: Some(
                extra
                    .pinned
                    .as_ref()
                    .map_or("nightly", |_| NIGHTLY_PINNED)
                    .into(),
            ),
            pinned: extra.pinned.clone(),
            ..Default::default()
        },
    );
    let Some(t) = r.nights.last_mut().and_then(|n| n.trains.get_mut(&k)) else {
        return;
    };
    match said {
        Ok(v) => {
            t.build = v["build"].as_u64();
            t.say(now, "it was started");
        }
        Err(refused) => {
            // A refusal that spent a number is this night's build.
            t.build = refused.extra["build"].as_u64();
            if t.build.is_none() {
                t.started_at = None;
                t.not_before_ms = Some(now + RETRY_MS);
            }
            t.say(now, &refused.reason);
        }
    }
}

/// One look inside the window: plan the night and act on it. Returns why the runner counts
/// are unknown, when they are. A `dry` look, for the card, starts nothing and keeps nothing: it
/// does not ask CI for a commit, and before the window it reads as the plan at its opening.
#[allow(clippy::too_many_arguments)]
fn act(
    d: &Arc<Daemon>,
    w: &World,
    r: &mut Record,
    window: Window,
    now: u64,
    tz_min: i32,
    waiting: Option<String>,
    dry: bool,
) -> Option<String> {
    let mode = d.cfg.release_window.mode;
    let at = window.night(now, tz_min);
    if r.nights.last().is_none_or(|n| n.day != at.day) {
        r.nights.push(Night {
            day: at.day,
            ..Default::default()
        });
        r.nights.retain(|n| n.day >= at.day - 1);
    }
    let night = r.nights.last_mut()?;
    night.start_ms = at.start_ms;
    night.end_ms = at.end_ms;
    let had_turn = |t: &record::Train| match mode {
        Mode::Watch => t.would_at.is_some() || t.started_at.is_some(),
        _ => t.started_at.is_some(),
    };
    let mut g = gather(
        d,
        w,
        now,
        tz_min,
        (!dry).then_some(at.end_ms),
        &|k| night.trains.get(k).is_some_and(had_turn),
        &|project| requests::of(night, project),
    );
    let watch = mode == Mode::Watch;
    let day = night.day;
    let inside = (at.start_ms..at.end_ms).contains(&now);
    for c in &mut g.candidates {
        let k = key(&c.project, &c.train);
        c.not_before_ms = night.trains.get(&k).and_then(|t| t.not_before_ms);
        let project = d
            .project_id_by_name(&c.project)
            .and_then(|id| d.project(id));
        let (Some(project), Some(extra)) = (project, g.extra.get(&k)) else {
            continue;
        };
        // What the pipeline does by day says nothing about the night to come.
        c.busy = waiting
            .clone()
            .or_else(|| busy::batch(d, project, &c.train, extra.pinned.as_deref()))
            .filter(|_| inside);
        c.busy_nights = busy_nights::of(
            d,
            &busy_nights::At {
                key: &k,
                day,
                newest_build: extra.newest_build,
                watch,
            },
        );
    }
    let mut room = room(d, w, Some(night), mode == Mode::Watch, now);
    // What runs by day says nothing about what will run when the window opens.
    if !inside {
        room.running.clear();
    }
    let plan_at = now.max(at.start_ms);
    // Said only while there is a release the counts would bear on: a held train cannot start.
    // Nor can a skipped one.
    let startable = g
        .candidates
        .iter()
        .any(|c| c.hold.is_none() && c.request != Request::Skip);
    let unknown = room.unknown.clone().filter(|_| startable);
    let plan = rules::plan(&rules::Input {
        now: plan_at,
        tz_min,
        window,
        room,
        candidates: g.candidates.clone(),
    });
    night
        .order
        .retain(|k| night.trains.get(k).is_some_and(had_turn));
    for (k, why) in &g.unknown {
        let t = night.trains.entry(k.clone()).or_default();
        t.tickets = 0;
        t.state = "unknown".into();
        (t.expected_ms, t.latest_ms) = (None, None);
        t.say(now, why);
        night.order.push(k.clone());
    }
    let mut starting = vec![];
    for e in &plan.entries {
        let k = key(&e.project, &e.train);
        let c = g
            .candidates
            .iter()
            .find(|c| c.project == e.project && c.train == e.train);
        let t = night.trains.entry(k.clone()).or_default();
        t.tickets = c.map_or(0, |c| c.tickets);
        t.ready_ms = c
            .and_then(|c| c.ready_age_ms)
            .map(|a| now.saturating_sub(a));
        (t.state, t.expected_ms) = match e.action {
            Action::Start => ("starting".into(), Some(plan_at)),
            Action::Wait { until_ms } => ("waiting".into(), until_ms),
            Action::Skip => ("skipped".into(), None),
            Action::Done => ("done".into(), None),
        };
        t.latest_ms = e.latest_ms;
        if let Some(extra) = g.extra.get(&k).filter(|_| e.busy_skip && !dry) {
            busy_nights::count(
                d,
                &busy_nights::At {
                    key: &k,
                    day,
                    newest_build: extra.newest_build,
                    watch,
                },
            );
        }
        if !night.order.contains(&k) {
            night.order.push(k.clone());
        }
        // While a refusal waits to be asked again, the refusal is the reason to show.
        let refused =
            t.not_before_ms.is_some_and(|u| u > now) && matches!(e.action, Action::Wait { .. });
        match (e.action, c) {
            (Action::Start, Some(c)) if !dry => starting.push((k, c.clone())),
            _ if refused => {}
            _ => {
                let skip = g.skips.get(&k);
                let skip = skip.filter(|_| c.is_some_and(|c| c.request != Request::Skip));
                t.say(now, skip.unwrap_or(&e.why));
            }
        }
    }
    for (k, c) in starting {
        if let Some(extra) = g.extra.get(&k) {
            attempt(d, r, &c, extra, mode, now);
        }
    }
    unknown
}

pub(super) fn clock(ms: u64, tz_min: i32) -> String {
    let m = (ms as i64 / 60_000 + i64::from(tz_min)).rem_euclid(24 * 60);
    format!("{:02}:{:02}", m / 60, m % 60)
}

fn summary(night: &Night, tz_min: i32) -> String {
    let parts: Vec<String> = night
        .order
        .iter()
        .filter_map(|k| {
            let t = night.trains.get(k)?;
            Some(match (t.build, t.would_at) {
                (Some(n), _) => {
                    let how = t.outcome.as_deref().unwrap_or("running");
                    format!("{k} build {n} {how}")
                }
                (None, Some(at)) => format!("{k} would start at {}", clock(at, tz_min)),
                (None, None) => format!("{k}: {}", t.why.trim_end_matches('.')),
            })
        })
        .collect();
    if parts.is_empty() {
        "nothing to build".into()
    } else {
        parts.join("; ")
    }
}

fn put_row(d: &Daemon, line: &str, now: u64) {
    let found = d.store.schedule(ROW).ok().flatten();
    if found.as_ref().is_some_and(|r| r.last_status == line) {
        return;
    }
    let mut row = found.unwrap_or_else(|| ScheduleRow {
        name: ROW.into(),
        kind: ROW.into(),
        every_ms: DAY_MS,
        ..Default::default()
    });
    row.last_status = line.into();
    row.last_run = now;
    row.runs += 1;
    let _ = d.store.put_schedule(&row);
    d.poke();
}

/// One look at the night at `now` (`tz_min`: the local offset). Returns the line of the row.
pub fn tick(d: &Arc<Daemon>, now: u64, tz_min: i32) -> String {
    let cfg = &d.cfg.release_window;
    if cfg.mode == Mode::Off {
        // A row left from before says so; without one, nothing is written.
        if d.store.schedule(ROW).ok().flatten().is_some() {
            put_row(d, "off", now);
        }
        return "off".into();
    }
    let mut w = match d.world() {
        Ok(w) => w,
        Err(e) => return format!("cannot read the builds: {e}"),
    };
    let window = Window {
        start_min: cfg.start_min,
        end_min: cfg.end_min,
    };
    let mut r = record::load(d);
    settle(d, &w, &mut r);
    runners::learn(d, &w);
    // Looked at outside the window too, so that the window's first tick has one before it.
    let waiting = busy::look(d);
    let at = window.night(now, tz_min);
    let inside = at.contains(now);
    let mut unknown = None;
    if inside {
        unknown = act(d, &w, &mut r, window, now, tz_min, waiting, false);
        // What the starts just recorded.
        if let Ok(updated) = d.world() {
            w = updated;
            settle(d, &w, &mut r);
        }
    }
    record::save(d, &r);
    failures::sync(d, &w);
    card::keep(d, &w, inside, now, tz_min);
    let mode = cfg.mode.name();
    // A night asked about before it opens is not yet "last night".
    let line = match r.nights.iter().rev().find(|n| n.start_ms <= now) {
        Some(n) if inside => format!("{mode}, tonight: {}", summary(n, tz_min)),
        last => {
            let opens = clock(at.start_ms, tz_min);
            let last = last.map_or_else(String::new, |n| {
                format!("; last night: {}", summary(n, tz_min))
            });
            format!("{mode}: the window opens at {opens}{last}")
        }
    };
    let line = match unknown {
        Some(why) => format!("{line} (runner counts unknown: {why}; one release at a time)"),
        None => line,
    };
    put_row(d, &line, now);
    line
}
