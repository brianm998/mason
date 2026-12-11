// SPDX-License-Identifier: GPL-3.0-or-later

//! The facts and the playbook of a slowdown investigation (task 2270).
//!
//! The slowdown detector (`timings.rs`, task 2268) files a `slowdown` finding. This module is what
//! a read-only cause session is given for it (`diagcause::start_slowdown` starts the session):
//!
//! * [`gather`] reads the store, git and the CPU and disk histories into [`SlowFacts`];
//! * [`render`] is the facts as the prompt shows them, [`SlowFacts::to_json`] the same as
//!   `facts.json`, which the diagnosis keeps next to `answer.json` so a later eval case can replay
//!   the question after the live tables are pruned;
//! * [`prompt`] is the playbook: the method the owner's recorded reviews follow by hand.
//!
//! Everything but [`gather`] is pure.

use crate::daemon::Daemon;
use mason_core::introspect::*;
use mason_core::*;
use mason_store::FindingRow;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

const DAY_MS: u64 = 24 * HOUR_MS;
/// Hourly rows of the series put in the facts.
const MAX_HOURS: usize = 72;
/// Keys listed in the breakdown.
const MAX_KEYS: usize = 12;
/// Commits listed for one takeover.
const RANGE_COMMITS: usize = 15;

/// One day of the series (from the stored rollups).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayFigure {
    pub day: u64,
    pub n: u64,
    pub median: u64,
    pub p90: u64,
}

/// One hour of the series.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HourFigure {
    pub hour: u64,
    pub n: u64,
    pub median: u64,
}

/// One key's figures before and after the start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyFigure {
    pub key: String,
    pub before: Summary,
    pub after: Summary,
}

/// A candidate cause with what could be read about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CauseFact {
    pub at: u64,
    pub kind: String,
    pub what: String,
    /// A diffstat, or the commits of a takeover's range.
    pub detail: String,
}

/// Everything a slowdown session is given.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlowFacts {
    pub finding: u64,
    pub project: String,
    pub series: String,
    pub key: String,
    pub unit: String,
    pub title: String,
    /// The start the detector found, the hour (UTC) where the series moved.
    pub start: u64,
    pub daily: Vec<DayFigure>,
    pub hourly: Vec<HourFigure>,
    pub keys: Vec<KeyFigure>,
    pub causes: Vec<CauseFact>,
    /// The daemon's CPU share, mean per hour, in permille.
    pub cpu: Vec<(u64, u64)>,
    /// Free space per volume, one line per sampled hour.
    pub disk: Vec<String>,
    /// `(number, project, title)` of open or recently landed tasks that name the series.
    pub related: Vec<(u64, String, String)>,
    pub notes: Vec<String>,
}

// ---- pure ------------------------------------------------------------------------------------

/// The series and key of a finding's subject (`series:key`).
pub fn split_subject(subject: &str) -> Option<(&str, &str)> {
    subject
        .split_once(':')
        .filter(|(s, k)| !s.is_empty() && !k.is_empty())
}

/// Hourly count and median of the samples in `[from, to)`, oldest first, at most [`MAX_HOURS`].
pub fn hourly(samples: &[(u64, u64)], from: u64, to: u64) -> Vec<HourFigure> {
    let mut by: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for (at, v) in samples {
        if *at >= from && *at < to {
            by.entry(at / HOUR_MS * HOUR_MS).or_default().push(*v);
        }
    }
    let mut out: Vec<HourFigure> = by
        .into_iter()
        .map(|(hour, v)| HourFigure {
            hour,
            n: v.len() as u64,
            median: median(v).unwrap_or(0),
        })
        .collect();
    if out.len() > MAX_HOURS {
        out.drain(..out.len() - MAX_HOURS);
    }
    out
}

/// Each key's figures before and after `start`, the busiest keys (most values after) first.
pub fn breakdown(samples: &[(String, u64, u64)], start: u64) -> Vec<KeyFigure> {
    let mut by: BTreeMap<&str, (Vec<u64>, Vec<u64>)> = BTreeMap::new();
    for (k, at, v) in samples {
        let e = by.entry(k.as_str()).or_default();
        if *at < start {
            e.0.push(*v);
        } else {
            e.1.push(*v);
        }
    }
    let mut out: Vec<KeyFigure> = by
        .into_iter()
        .map(|(k, (b, a))| KeyFigure {
            key: k.to_string(),
            before: Summary::of(&b),
            after: Summary::of(&a),
        })
        .collect();
    out.sort_by(|x, y| y.after.n.cmp(&x.after.n).then(x.key.cmp(&y.key)));
    out.truncate(MAX_KEYS);
    out
}

/// Mean per hour of `(at, permille)` readings, oldest first.
pub fn hourly_mean(points: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut by: BTreeMap<u64, (u64, u64)> = BTreeMap::new();
    for (at, v) in points {
        let e = by.entry(at / HOUR_MS * HOUR_MS).or_default();
        e.0 += v;
        e.1 += 1;
    }
    by.into_iter()
        .map(|(h, (s, n))| (h, s / n.max(1)))
        .collect()
}

/// The two short shas of a takeover change (`masond A to B (kind, takeovers row N)`).
pub fn takeover_range(what: &str) -> Option<(String, String)> {
    let rest = what.strip_prefix("masond ")?;
    let (from, rest) = rest.split_once(" to ")?;
    let to = rest.split([' ', '(']).next()?;
    let hex = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_hexdigit());
    (hex(from) && hex(to)).then(|| (from.to_string(), to.to_string()))
}

/// The task number a landed change names (`#N title`).
pub fn landed_task(what: &str) -> Option<u64> {
    let n: String = what
        .strip_prefix('#')?
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    n.parse().ok()
}

/// The percentage change from `before` to `after`, as text.
fn pct(before: u64, after: u64) -> String {
    if before == 0 {
        return "n/a".into();
    }
    format!(
        "{:+.0}%",
        (after as f64 - before as f64) * 100.0 / before as f64
    )
}

impl SlowFacts {
    /// The facts as `facts.json`: the same figures [`render`] shows, as data.
    pub fn to_json(&self) -> Value {
        let sum = |s: &Summary| json!({"n": s.n, "median": s.median, "p90": s.p90});
        json!({
            "finding": self.finding, "project": self.project, "series": self.series,
            "key": self.key, "unit": self.unit, "title": self.title,
            "start": self.start, "start_utc": utc_minute(self.start),
            "daily": self.daily.iter().map(|x| json!({
                "day": x.day, "date": utc_minute(x.day).chars().take(10).collect::<String>(),
                "n": x.n, "median": x.median, "p90": x.p90})).collect::<Vec<_>>(),
            "hourly": self.hourly.iter().map(|x| json!({
                "hour": x.hour, "n": x.n, "median": x.median})).collect::<Vec<_>>(),
            "keys": self.keys.iter().map(|x| json!({
                "key": x.key, "before": sum(&x.before), "after": sum(&x.after)})).collect::<Vec<_>>(),
            "causes": self.causes.iter().map(|x| json!({
                "at": x.at, "kind": x.kind, "what": x.what, "detail": x.detail})).collect::<Vec<_>>(),
            "cpu_permille_by_hour": self.cpu.iter().map(|(h, v)| json!({"hour": h, "permille": v})).collect::<Vec<_>>(),
            "disk": self.disk,
            "related": self.related.iter().map(|(n, p, t)| json!({"task": n, "project": p, "title": t})).collect::<Vec<_>>(),
            "notes": self.notes,
        })
    }
}

impl SlowFacts {
    /// Read `facts.json` back (the inverse of [`SlowFacts::to_json`]), for a replayed case.
    pub fn from_json(v: &Value) -> Result<SlowFacts, String> {
        let u = |x: &Value, k: &str| x[k].as_u64().ok_or_else(|| format!("`{k}` is missing"));
        let s = |x: &Value, k: &str| x[k].as_str().unwrap_or("").to_string();
        let sum = |x: &Value| -> Result<Summary, String> {
            Ok(Summary {
                n: u(x, "n")?,
                median: u(x, "median")?,
                p90: u(x, "p90")?,
            })
        };
        let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
        let mut f = SlowFacts {
            finding: u(v, "finding")?,
            project: s(v, "project"),
            series: s(v, "series"),
            key: s(v, "key"),
            unit: s(v, "unit"),
            title: s(v, "title"),
            start: u(v, "start")?,
            ..Default::default()
        };
        for x in list("daily") {
            f.daily.push(DayFigure {
                day: u(&x, "day")?,
                n: u(&x, "n")?,
                median: u(&x, "median")?,
                p90: u(&x, "p90")?,
            });
        }
        for x in list("hourly") {
            f.hourly.push(HourFigure {
                hour: u(&x, "hour")?,
                n: u(&x, "n")?,
                median: u(&x, "median")?,
            });
        }
        for x in list("keys") {
            f.keys.push(KeyFigure {
                key: s(&x, "key"),
                before: sum(&x["before"])?,
                after: sum(&x["after"])?,
            });
        }
        for x in list("causes") {
            f.causes.push(CauseFact {
                at: u(&x, "at")?,
                kind: s(&x, "kind"),
                what: s(&x, "what"),
                detail: s(&x, "detail"),
            });
        }
        for x in list("cpu_permille_by_hour") {
            f.cpu.push((u(&x, "hour")?, u(&x, "permille")?));
        }
        let strings = |k: &str| -> Vec<String> {
            list(k)
                .iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        };
        f.disk = strings("disk");
        f.notes = strings("notes");
        for x in list("related") {
            f.related
                .push((u(&x, "task")?, s(&x, "project"), s(&x, "title")));
        }
        Ok(f)
    }
}

/// The facts as the prompt shows them.
pub fn render(f: &SlowFacts) -> String {
    let v = |x: u64| fmt_value(x, &f.unit);
    let mut s = String::new();
    s.push_str(&format!(
        "# The slowdown\nfinding #{}: {}\nseries `{}`, key `{}` ({}), project `{}`\nThe detector found the start at **{}** ({} ms): the hour that best splits the values into a lower and a higher run.\n",
        f.finding, f.title, f.series, f.key, f.unit, f.project, utc_minute(f.start), f.start
    ));
    for n in &f.notes {
        s.push_str(&format!("note: {n}\n"));
    }
    s.push_str("\n# The series per day (stored rollups)\n");
    if f.daily.is_empty() {
        s.push_str("(none)\n");
    }
    for d in &f.daily {
        s.push_str(&format!(
            "- {}: {} values, median {}, p90 {}\n",
            utc_minute(d.day).chars().take(10).collect::<String>(),
            d.n,
            v(d.median),
            v(d.p90)
        ));
    }
    s.push_str("\n# The series per hour around the start\n");
    if f.hourly.is_empty() {
        s.push_str("(none: the samples were pruned or there are none)\n");
    }
    for h in &f.hourly {
        let mark = if h.hour == f.start { "  <- start" } else { "" };
        s.push_str(&format!(
            "- {}: {} values, median {}{mark}\n",
            utc_minute(h.hour),
            h.n,
            v(h.median)
        ));
    }
    s.push_str("\n# Per key, before and after the start (same work slower, or a different mix?)\n");
    if f.keys.is_empty() {
        s.push_str("(none)\n");
    }
    let total_before: u64 = f.keys.iter().map(|k| k.before.n).sum();
    let total_after: u64 = f.keys.iter().map(|k| k.after.n).sum();
    for k in &f.keys {
        let share = |n: u64, t: u64| {
            if t == 0 {
                0.0
            } else {
                n as f64 * 100.0 / t as f64
            }
        };
        s.push_str(&format!(
            "- `{}`: median {} to {} ({}), {} to {} values ({:.0}% to {:.0}% of the series)\n",
            k.key,
            v(k.before.median),
            v(k.after.median),
            pct(k.before.median, k.after.median),
            k.before.n,
            k.after.n,
            share(k.before.n, total_before),
            share(k.after.n, total_after)
        ));
    }
    s.push_str("\n# Candidate causes, with times (from 3 h before the start to 1 h after it)\n");
    if f.causes.is_empty() {
        s.push_str("(none recorded)\n");
    }
    for c in &f.causes {
        let off = (c.at as i64 - f.start as i64) / 60_000;
        s.push_str(&format!(
            "- {} ({off:+} min from the start) {}: {}\n",
            utc_minute(c.at),
            c.kind,
            c.what
        ));
        for l in c.detail.lines() {
            s.push_str(&format!("    {l}\n"));
        }
    }
    s.push_str("\n# The daemon's CPU share per hour (the CPU history)\n");
    if f.cpu.is_empty() {
        s.push_str("(none)\n");
    }
    for (h, p) in &f.cpu {
        s.push_str(&format!("- {}: {:.1}%\n", utc_minute(*h), *p as f64 / 10.0));
    }
    s.push_str("\n# Disk history (free space per volume; no disk-latency history is recorded)\n");
    if f.disk.is_empty() {
        s.push_str("(none)\n");
    }
    for l in &f.disk {
        s.push_str(&format!("- {l}\n"));
    }
    s.push_str("\n# Open or recently landed (marked landed) tasks and proposals that name the series (point to one instead of filing a duplicate)\n");
    if f.related.is_empty() {
        s.push_str("(none)\n");
    }
    for (n, p, t) in &f.related {
        s.push_str(&format!("- #{n} [{p}] {t}\n"));
    }
    s
}

/// The playbook, the method of the recorded slowdown reviews.
pub const PLAYBOOK: &str = "\
Follow this playbook, in order, and show each step in the summary:\n\
1. When did it start? Confirm the start from the daily and hourly figures: say whether the \
   series stepped up at that hour or drifted, and whether the detector's hour fits.\n\
2. Which work is affected, and is it the same work slower or a different mix? Read the per-key \
   figures: one key whose own median rose is the same work slower; keys whose medians held while \
   a slow key's share of the values grew is a mix change.\n\
3. One change or a mix of changes? List the candidate causes with their times. For each, ask \
   whether it reached the affected work BEFORE that work got slower: a takeover whose commits do \
   not touch the code the series times, or one that came after the start, did not cause it. A \
   change that only coincides in time is not a cause.\n\
4. What landed or changed then? Use the diffstats and commit ranges given; you may read the \
   repository (read-only) to see whether a change touches what the series measures.\n\
5. Does the cause explain the numbers? Check the size and shape: would that change account for \
   this much, for these keys only, at that hour? CPU and disk figures say whether the machine, \
   not MASON's code, got slower.\n\
6. Rank the causes, most likely first, each with a stated confidence (high, medium or low) and \
   the evidence that would change the ranking. Say plainly when the facts cannot settle it.\n";

/// The prompt of a slowdown session. Pure.
pub fn prompt(key: &str, why: &str, facts: &str) -> String {
    format!(
        "A timing series of MASON got slower and no one is watching ({why}). You are the \
         investigation of the slowdown `{key}`: you may not change any file, you have no network \
         and no `gh`; everything MASON knows is below. Put the owner's choice to them as a decision \
         card. End with exactly one call of `submit_diagnosis`: a `summary`, 2 to 4 `options`, \
         exactly one `recommended`, a `cause` and `evidence_lines`. {causes}\n\n\
         {playbook}\n\
         The card's options:\n\
         - file the ticket for the top-ranked cause: `file_task` (`project`, `title`, `body` in the \
           target project's own format; for MASON the CLAUDE.md \"Filing tasks\" format; `evidence` \
           naming the figures). When the cause is outside the code (`environment`, the machine, \
           the network), pair it in one option's `actions` with a fix-now action \
           (`open_session`), so the fix-later ticket and the fix-now step come together;\n\
         - a false alarm: one `close` action with `kind` `already_done` and `evidence` starting \
           `false alarm:` and giving the reason. On this card it closes the finding and nothing \
           else; use it only when the figures show the rise is not real (too few values, one \
           outlier day, a known one-off);\n\
         - `open_session` (`where`: `base`, and a `brief`) to look further with the owner.\n\
         Do not use `retry`, `explore`, `cancel`, `land_now` or `wait_for`: there is no failed \
         task. If an open ticket below covers the cause, say so in the summary and recommend the \
         owner session or the false alarm instead of a duplicate.\n\
         Put the decisive lines that back the cause in `evidence_lines`, and quote one of them in \
         `quote` exactly as it stands in the facts below.\n\n\
         {facts}",
        causes = crate::diagnose::CAUSE_ASK,
        playbook = PLAYBOOK,
    )
}

// ---- gathering -------------------------------------------------------------------------------

/// Read the facts of one slowdown finding at `now`.
pub fn gather(d: &Arc<Daemon>, f: &FindingRow, now: u64) -> SlowFacts {
    let (series, key) = split_subject(&f.subject).unwrap_or(("", ""));
    let mut out = SlowFacts {
        finding: f.id,
        project: f.project.clone(),
        series: series.to_string(),
        key: key.to_string(),
        unit: series_unit(series).to_string(),
        title: f.title.clone(),
        ..Default::default()
    };
    // The start: the finding's body names it, `1970`-less; the detector's own text is
    // `It moved at **<utc minute>**`. Read the stored finding's task body for it.
    let body = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&TaskId(f.task)).map(|t| t.body.clone()))
        .unwrap_or_default();
    out.start = start_of(&body, f.at);
    if out.start == f.at {
        out.notes.push(
            "the start hour could not be read from the finding; the time it was found is used"
                .into(),
        );
    }
    // The daemon's own series are kept under no project.
    let project = if ["daemon_cpu", "daemon_rss"].contains(&series) {
        ""
    } else {
        f.project.as_str()
    };
    let from = out.start.saturating_sub(BASELINE_DAYS * DAY_MS);
    let samples: Vec<TimingSample> = d
        .store
        .timing_samples_between(from, now)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.project == project && s.series == series)
        .collect();
    let own = |s: &&TimingSample| key == "*" || s.key == key;
    let pts: Vec<(u64, u64)> = samples
        .iter()
        .filter(own)
        .map(|s| (s.at, s.value))
        .collect();
    out.hourly = hourly(
        &pts,
        out.start.saturating_sub(24 * HOUR_MS),
        now.saturating_add(HOUR_MS),
    );
    out.keys = breakdown(
        &samples
            .iter()
            .map(|s| (s.key.clone(), s.at, s.value))
            .collect::<Vec<_>>(),
        out.start,
    );
    // Daily figures survive the pruning of the samples.
    let day0 = (now / DAY_MS).saturating_sub(crate::timings::FACT_DAYS) * DAY_MS;
    let mut days: BTreeMap<u64, DayFigure> = BTreeMap::new();
    for r in d.store.timing_rollups_since(day0).unwrap_or_default() {
        if r.project != project || r.series != series || !(key == "*" || r.key == key) {
            continue;
        }
        let e = days.entry(r.day).or_insert(DayFigure {
            day: r.day,
            n: 0,
            median: 0,
            p90: 0,
        });
        // Several keys in a day: the busiest key's median stands for the day.
        if r.n > e.n {
            e.median = r.median;
        }
        e.n += r.n;
        e.p90 = e.p90.max(r.p90);
    }
    out.daily = days.into_values().collect();
    if key == "*" {
        out.notes.push(
            "the series is the whole mix: a day's median is that of its busiest key and its p90 the highest of the keys"
                .into(),
        );
    }
    // Candidate causes, with what can be read about each.
    let repo = crate::proposals::self_project(d).map(|(_, p)| p.path.clone());
    let self_id = crate::proposals::self_project(d).map(|(_, p)| p.id.clone());
    for c in crate::timings::candidates_near(d, out.start, now) {
        let mut detail = String::new();
        if let Some(path) = &repo {
            if c.kind == "takeover" {
                if let Some((a, b)) = takeover_range(&c.what) {
                    detail = mason_landing::git::run(
                        path,
                        &[
                            "log",
                            "--first-parent",
                            "-n",
                            &RANGE_COMMITS.to_string(),
                            "--format=%h %s",
                            &format!("{a}..{b}"),
                        ],
                    )
                    .map(|l| format!("commits {a}..{b}:\n{}", l.trim()))
                    .unwrap_or_else(|e| format!("commits {a}..{b} could not be read: {e}"));
                }
            } else if c.kind == "landed" {
                if let (Some(n), Some(id)) = (landed_task(&c.what), &self_id) {
                    detail = diffstat_of(path, id, n);
                }
            }
        }
        out.causes.push(CauseFact {
            at: c.at,
            kind: c.kind,
            what: c.what,
            detail: detail.chars().take(1500).collect(),
        });
    }
    // The machine around the start.
    let span = now
        .saturating_sub(out.start.saturating_sub(6 * HOUR_MS))
        .min(DAY_MS);
    let cpu: Vec<(u64, u64)> = d
        .cpu_history(now, span)
        .points
        .iter()
        .map(|p| {
            (
                p.at_ms,
                p.shares
                    .iter()
                    .filter(|s| s.kind == "masond")
                    .map(|s| u64::from(s.permille))
                    .sum(),
            )
        })
        .collect();
    out.cpu = hourly_mean(&cpu);
    let disk = d.disk_history(now, span);
    let mut last_hour = 0;
    for p in &disk.points {
        let h = p.at_ms / HOUR_MS;
        if h == last_hour {
            continue;
        }
        last_hour = h;
        let line: Vec<String> = p
            .readings
            .iter()
            .map(|r| {
                format!(
                    "{} {:.0} GiB free",
                    r.volume,
                    r.free_bytes as f64 / 1_073_741_824.0
                )
            })
            .collect();
        out.disk
            .push(format!("{}: {}", utc_minute(h * HOUR_MS), line.join(", ")));
    }
    // Tasks and proposals that already name the series.
    let mut needles = vec![series.replace('_', " "), series.to_string()];
    if key != "*" {
        needles.push(key.to_string());
    }
    let own_pid = crate::proposals::self_project(d).map(|(id, _)| id);
    let pid = d.project_id_by_name(&f.project);
    if let Ok(w) = d.world() {
        let flat: Vec<(u64, String, String, String)> = w
            .tasks
            .values()
            .filter(|t| match t.state {
                State::Canceled => false,
                State::Landed => t.state_entered_at.0 >= now.saturating_sub(14 * DAY_MS),
                _ => true,
            })
            .filter(|t| Some(t.project) == pid || Some(t.project) == own_pid)
            .map(|t| {
                let title = if t.state == State::Landed {
                    format!("(landed) {}", t.title)
                } else {
                    t.title.clone()
                };
                (
                    t.id.0,
                    d.project(t.project).map_or(String::new(), |p| p.id.clone()),
                    title,
                    t.body.clone(),
                )
            })
            .collect();
        let plain: Vec<(u64, String, String)> = flat
            .iter()
            .map(|(n, _, t, b)| (*n, t.clone(), b.clone()))
            .collect();
        out.related = crate::diagcause::related(&plain, &needles, &[f.task])
            .into_iter()
            .map(|(n, title)| {
                let p = flat
                    .iter()
                    .find(|x| x.0 == n)
                    .map(|x| x.1.clone())
                    .unwrap_or_default();
                (n, p, title)
            })
            .collect();
    }
    out
}

/// The start the finding's body gives (`It moved at **2026-12-10 09:00 UTC**`), else `fallback`.
pub fn start_of(body: &str, fallback: u64) -> u64 {
    let Some(i) = body.find("It moved at **") else {
        return fallback;
    };
    let rest = &body[i + "It moved at **".len()..];
    let Some(end) = rest.find("**") else {
        return fallback;
    };
    parse_utc_minute(&rest[..end]).unwrap_or(fallback)
}

/// `2026-12-10 09:55 UTC` to milliseconds.
pub fn parse_utc_minute(s: &str) -> Option<u64> {
    let s = s.trim().strip_suffix("UTC")?.trim();
    let (date, time) = s.split_once(' ')?;
    let mut d = date.split('-');
    let (y, m, day): (i64, i64, i64) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    let (hh, mm) = time.split_once(':')?;
    let (hh, mm): (u64, u64) = (hh.parse().ok()?, mm.parse().ok()?);
    // Days since 1970-01-01 (the inverse of the civil date of introspect.rs).
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days)
        .ok()
        .map(|d| d * DAY_MS + hh * HOUR_MS + mm * 60_000)
}

/// The diffstat of the merge of task `n` of project `id` on the repository's current branch.
pub(crate) fn diffstat_of(path: &std::path::Path, id: &str, n: u64) -> String {
    let pat = format!("mason/{id}/t{n}'");
    let Ok(sha) = mason_landing::git::run(
        path,
        &[
            "log",
            "-n",
            "1",
            "--first-parent",
            "--fixed-strings",
            "--grep",
            &pat,
            "--format=%H",
        ],
    ) else {
        return String::new();
    };
    let sha = sha.trim();
    if sha.is_empty() {
        return "the merge commit was not found".into();
    }
    mason_landing::git::run(path, &["diff", "--stat", &format!("{sha}^1"), sha])
        .map(|s| {
            let lines: Vec<&str> = s.lines().collect();
            let keep = lines.len().min(12);
            let mut text = lines[lines.len() - keep..].join("\n");
            if lines.len() > keep {
                text = format!("({} more files)\n{text}", lines.len() - keep);
            }
            text
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> SlowFacts {
        let start = parse_utc_minute("2026-12-09 14:00 UTC").unwrap();
        SlowFacts {
            finding: 7,
            project: "mason".into(),
            series: "step".into(),
            key: "test".into(),
            unit: "ms".into(),
            title: "Slower step `test`: median 10.0 min to 20.0 min since 2026-12-09 14:00 UTC"
                .into(),
            start,
            daily: vec![
                DayFigure {
                    day: start - DAY_MS,
                    n: 40,
                    median: 600_000,
                    p90: 900_000,
                },
                DayFigure {
                    day: start,
                    n: 38,
                    median: 1_200_000,
                    p90: 1_800_000,
                },
            ],
            hourly: vec![
                HourFigure {
                    hour: start - HOUR_MS,
                    n: 3,
                    median: 600_000,
                },
                HourFigure {
                    hour: start,
                    n: 2,
                    median: 1_200_000,
                },
            ],
            keys: vec![KeyFigure {
                key: "test".into(),
                before: Summary {
                    n: 280,
                    median: 600_000,
                    p90: 900_000,
                },
                after: Summary {
                    n: 38,
                    median: 1_200_000,
                    p90: 1_800_000,
                },
            }],
            causes: vec![CauseFact {
                at: start - 30 * 60_000,
                kind: "takeover".into(),
                what: "masond aaaaaaaaa to bbbbbbbbb (auto, takeovers row 3)".into(),
                detail: "commits aaaaaaaaa..bbbbbbbbb:\nbbbbbbb Merge branch 'mason/mason/t100'"
                    .into(),
            }],
            cpu: vec![(start, 450)],
            disk: vec!["2026-12-09 14:00 UTC: sp 120 GiB free".into()],
            related: vec![(55, "mason".into(), "Speed up the test step".into())],
            notes: vec![],
        }
    }

    #[test]
    fn utc_minutes_round_trip() {
        for ms in [
            0,
            86_400_000 + 3_600_000,
            1_796_000_000_000 / 60_000 * 60_000,
        ] {
            assert_eq!(parse_utc_minute(&utc_minute(ms)), Some(ms));
        }
        assert_eq!(parse_utc_minute("nonsense"), None);
    }

    #[test]
    fn the_start_is_read_from_the_finding_body() {
        let b = "x\n\nIt moved at **2026-12-09 14:00 UTC**: the hour that best splits";
        assert_eq!(
            start_of(b, 5),
            parse_utc_minute("2026-12-09 14:00 UTC").unwrap()
        );
        assert_eq!(start_of("no start", 5), 5);
    }

    #[test]
    fn subjects_split_at_the_first_colon() {
        assert_eq!(split_subject("step:test"), Some(("step", "test")));
        assert_eq!(
            split_subject("suite_run:a:b@host"),
            Some(("suite_run", "a:b@host"))
        );
        assert_eq!(split_subject("step"), None);
    }

    #[test]
    fn hours_and_breakdown_use_fixed_data() {
        let pts = [(10, 5), (20, 7), (30, 9), (HOUR_MS + 1, 100)];
        let h = hourly(&pts, 0, 2 * HOUR_MS);
        assert_eq!(h.len(), 2);
        assert_eq!((h[0].n, h[0].median), (3, 7));
        assert_eq!((h[1].hour, h[1].median), (HOUR_MS, 100));
        let s = [
            ("a".to_string(), 1, 10),
            ("a".to_string(), 100, 30),
            ("b".to_string(), 100, 5),
            ("b".to_string(), 101, 5),
        ];
        let k = breakdown(&s, 50);
        assert_eq!(k[0].key, "b");
        assert_eq!((k[0].before.n, k[0].after.n), (0, 2));
        assert_eq!((k[1].before.median, k[1].after.median), (10, 30));
        assert_eq!(hourly_mean(&[(1, 100), (2, 200)]), vec![(0, 150)]);
    }

    #[test]
    fn takeover_and_landed_changes_are_parsed() {
        assert_eq!(
            takeover_range("masond aaaaaaaaa to bbbbbbbbb (auto, takeovers row 3)"),
            Some(("aaaaaaaaa".into(), "bbbbbbbbb".into()))
        );
        assert_eq!(takeover_range("a node was paired"), None);
        assert_eq!(landed_task("#2289 Fix a thing"), Some(2289));
        assert_eq!(landed_task("no number"), None);
    }

    #[test]
    fn the_facts_render_with_the_start_the_causes_and_the_playbook_in_the_prompt() {
        let f = facts();
        let text = render(&f);
        assert!(text.contains("finding #7"));
        assert!(text.contains("2026-12-09 14:00 UTC"));
        assert!(text.contains("<- start"));
        assert!(text.contains("`test`: median 10.0 min to 20.0 min (+100%)"));
        assert!(text.contains("(-30 min from the start) takeover"));
        assert!(text.contains("commits aaaaaaaaa..bbbbbbbbb"));
        assert!(text.contains("45.0%"));
        assert!(text.contains("no disk-latency history"));
        assert!(text.contains("#55 [mason] Speed up the test step"));
        let p = prompt("slow:mason:step:test", "why", &text);
        assert!(p.contains("1. When did it start?"));
        assert!(p.contains("false alarm:"));
        assert!(p.ends_with(&text));
        let j = f.to_json();
        assert_eq!(j["series"], "step");
        assert_eq!(j["start_utc"], "2026-12-09 14:00 UTC");
        assert_eq!(j["causes"][0]["kind"], "takeover");
    }
}
