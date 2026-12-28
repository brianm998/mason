// SPDX-License-Identifier: GPL-3.0-or-later
//! The brake on tier budgets (decision 2806, amending 1667): while the backstop that pays what a
//! budget defers is stale, every impact pick runs as it did before budgets.

use mason_testing::ImpactBrake;
use std::time::Duration;

/// What the brake reads, as numbers the caller measured. `None` is "not known", which brakes: a
/// budget needs a backstop it can see.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inputs {
    /// Age of the coverage map, seconds.
    pub map_age_secs: Option<u64>,
    /// Percent of the map's entries that are stale.
    pub stale_pct: Option<u32>,
    /// Time since the last green full test or whole batch, seconds.
    pub since_green_secs: Option<u64>,
    /// Open debts.
    pub open_debts: usize,
}

/// Why budgets are off, or `None` when they apply. Pure; the caller supplies the clock through
/// `Inputs`.
pub fn reason(cfg: &ImpactBrake, i: &Inputs) -> Option<String> {
    let over = |limit: Option<Duration>, got: Option<u64>, what: &str| -> Option<String> {
        let limit = limit?;
        match got {
            None => Some(format!("{what} unknown")),
            Some(g) if g > limit.as_secs() => Some(format!(
                "{what} {} h, over {} h",
                g / 3600,
                limit.as_secs() / 3600
            )),
            _ => None,
        }
    };
    if let Some(r) = over(cfg.map_age, i.map_age_secs, "the coverage map is") {
        return Some(r);
    }
    if let Some(max) = cfg.stale_pct {
        match i.stale_pct {
            None => return Some("the map's staleness is unknown".into()),
            Some(p) if p > max => {
                return Some(format!("{p}% of the map's entries are stale, over {max}%"))
            }
            _ => {}
        }
    }
    if let Some(r) = over(cfg.no_green, i.since_green_secs, "no green full test for") {
        return Some(r);
    }
    if let Some(max) = cfg.debts {
        if i.open_debts > max as usize {
            return Some(format!("{} open debts, over {max}", i.open_debts));
        }
    }
    None
}

/// Seconds since the last green of `rows` (`(finished_ms, verdict)`), at `now_ms`. Only a green
/// counts: a red, a cut-off run or a run still going is neither a green nor a reset, so a host
/// lost mid-run (the infrastructure class of #2833) moves nothing in either direction.
pub fn since_green(rows: &[(u64, String)], now_ms: u64) -> Option<u64> {
    rows.iter()
        .filter(|(_, v)| v == mason_core::full_test::GREEN)
        .map(|(f, _)| *f)
        .max()
        .map(|f| now_ms.saturating_sub(f) / 1000)
}

/// Percent of `total` map entries that are `stale`, rounded up; `None` for an empty map.
pub fn pct(stale: usize, total: usize) -> Option<u32> {
    (total > 0).then(|| (stale * 100).div_ceil(total) as u32)
}

/// Measure the inputs for `project` at `now_ms`: the map loaded for `wt`'s text, the full tests
/// of the project's schedule, and the open debts.
pub fn gather(
    d: &crate::daemon::Daemon,
    project: &str,
    schedule: Option<&str>,
    wt: &std::path::Path,
    now_ms: u64,
) -> Inputs {
    let now = now_ms / 1000;
    let map = crate::covmap::load_fresh(now);
    let (map_age_secs, stale_pct) = match &map {
        Some(m) => {
            let read = |p: &str| std::fs::read_to_string(wt.join(p)).ok();
            let stale = crate::covmap::stale_count(m, &read);
            (
                Some(now.saturating_sub(m.made_at)),
                pct(stale, m.test_keys().count()),
            )
        }
        None => (None, None),
    };
    let rows: Vec<(u64, String)> = schedule
        .map(|s| d.store.full_tests(project, s).unwrap_or_default())
        .unwrap_or_default()
        .into_iter()
        .map(|r| (r.finished_ms, r.verdict))
        .collect();
    Inputs {
        map_age_secs,
        stale_pct,
        since_green_secs: since_green(&rows, now_ms),
        open_debts: d.store.debts(None, true).map_or(0, |v| v.len()),
    }
}

/// The budget a task's test step applies to `suite` for a change of `paths` in `wt`.
#[derive(Clone, Debug, Default)]
pub struct Effective {
    /// The limit; `None` runs every pick.
    pub limit: Option<std::time::Duration>,
    /// The tier of the change, when budgets by tier are configured and it is C2 or C3.
    pub tier: Option<mason_definition::code_tiers::Tier>,
    /// Why the brake is on, when it is.
    pub braked: Option<String>,
    /// Whether the limit is a tier budget, so its deferrals are owed as a `tests:list` debt (the
    /// scalar form keeps decision 1667: they wait for the landing batch).
    pub owed: bool,
}

/// The tiers manifest of `wt`; empty when missing or unreadable (nothing can then be placed).
pub fn read_tiers(wt: &std::path::Path) -> mason_definition::code_tiers::Tiers {
    std::fs::read_to_string(wt.join(".mason/tiers.toml"))
        .ok()
        .and_then(|t| mason_definition::code_tiers::Tiers::parse(&t).ok())
        .unwrap_or_default()
}

/// Decide the budget of `suite` for this change: the tier budget when the table form is used and
/// the brake is off, the scalar otherwise.
pub fn effective(
    d: &crate::daemon::Daemon,
    project: &str,
    schedule: Option<&str>,
    suite: &mason_testing::Suite,
    wt: &std::path::Path,
    change_paths: &[String],
    now_ms: u64,
) -> Effective {
    if suite.impact_budget_tiers.is_empty() {
        return Effective {
            limit: suite.impact_budget,
            ..Default::default()
        };
    }
    let tier = crate::affected::change_tier(&read_tiers(wt), change_paths);
    let limit = crate::affected::budget_limit(None, &suite.impact_budget_tiers, tier);
    if limit.is_none() {
        return Effective::default();
    }
    if let Some(cfg) = &suite.impact_brake {
        let braked = reason(cfg, &gather(d, project, schedule, wt, now_ms));
        if braked.is_some() {
            return Effective {
                braked,
                ..Default::default()
            };
        }
    }
    Effective {
        limit,
        tier,
        braked: None,
        owed: true,
    }
}

/// What the pipeline is waiting on right now, as numbers the caller measured (`[flow]`, #3139).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Load {
    /// Task requests waiting for GitHub runner units.
    pub runners_waiting: usize,
    /// Requests of any kind waiting for a slot.
    pub tasks_waiting: usize,
}

/// The load the daemon sees now.
pub fn load_of(d: &crate::daemon::Daemon) -> Load {
    Load {
        runners_waiting: d.broker.gha_task_waiting(),
        tasks_waiting: d.broker.waiting_total(),
    }
}

/// Why the pipeline counts as overloaded, or `None`. A level of 0 is off. Pure.
pub fn overload(cfg: &crate::config::FlowCfg, load: &Load) -> Option<String> {
    if cfg.runners_waiting > 0 && load.runners_waiting >= cfg.runners_waiting {
        return Some(format!(
            "{} requests wait for runners, level {}",
            load.runners_waiting, cfg.runners_waiting
        ));
    }
    if cfg.tasks_waiting > 0 && load.tasks_waiting >= cfg.tasks_waiting {
        return Some(format!(
            "{} requests wait for a slot, level {}",
            load.tasks_waiting, cfg.tasks_waiting
        ));
    }
    None
}

/// The budget under load: while the pipeline is overloaded the test step runs the direct tests
/// only (a limit of 0 defers every indirect pick) and owes the rest as a `tests:list` debt. A
/// brake that runs every pick wins: it exists so the backstop is seen. Returns the effective
/// budget and the overload reason when it applied.
pub fn under_load(
    eff: Effective,
    cfg: &crate::config::FlowCfg,
    load: &Load,
) -> (Effective, Option<String>) {
    if eff.braked.is_some() {
        return (eff, None);
    }
    match overload(cfg, load) {
        Some(why) => (
            Effective {
                limit: Some(std::time::Duration::ZERO),
                owed: true,
                ..eff
            },
            Some(why),
        ),
        None => (eff, None),
    }
}

/// The scope of the debt that owes a task's deferred tests: `tests:list:` and the hash of the
/// names, so the same deferral is one debt.
pub fn list_scope(names: &[String]) -> String {
    use std::hash::{Hash, Hasher};
    let mut sorted = names.to_vec();
    sorted.sort();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    sorted.hash(&mut h);
    format!("{LIST_SCOPE}{:016x}", h.finish())
}

/// What every `tests:list` scope starts with.
pub const LIST_SCOPE: &str = "tests:list:";

/// The note a test step records for deferred picks.
pub fn deferred_note(
    n: usize,
    debt: Option<u64>,
    tier: Option<mason_definition::code_tiers::Tier>,
) -> String {
    let t = tier.map_or(String::new(), |t| format!(" ({} change)", t.name()));
    match debt {
        Some(id) => format!("{n} tests deferred as debt #{id}{t}"),
        None => format!("{n} tests deferred{t}"),
    }
}

/// Owe the deferred tests of `task`: one open `tests:list` debt per task. The names are written
/// to `deferred-tests.txt` in the task's directory, where [`names_of`] reads them back, and the
/// scope carries their hash. Returns the debt (the open one when this deferral is already owed).
pub fn owe_deferred(
    d: &crate::daemon::Daemon,
    project: &str,
    task: u64,
    names: &[String],
    tier: Option<mason_definition::code_tiers::Tier>,
    now_ms: u64,
) -> Option<u64> {
    owe_deferred_why(d, project, task, names, tier, None, now_ms)
}

/// [`owe_deferred`] naming the overload (`[flow]`) that deferred them, when it was one.
pub fn owe_deferred_why(
    d: &crate::daemon::Daemon,
    project: &str,
    task: u64,
    names: &[String],
    tier: Option<mason_definition::code_tiers::Tier>,
    overload: Option<&str>,
    now_ms: u64,
) -> Option<u64> {
    if names.is_empty() {
        return None;
    }
    let scope = list_scope(names);
    let dir = d.cfg.task_dir(task);
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(NAMES_FILE), names.join("\n") + "\n");
    if let Ok(open) = d.store.debts(Some(task), true) {
        if let Some(x) = open.iter().find(|x| x.scope == scope) {
            return Some(x.id);
        }
    }
    let by = match overload {
        Some(why) => format!("the pipeline load ({why})"),
        None => "the tier budget".to_string(),
    };
    let reason = format!(
        "{} impact-selected tests deferred by {by}{}: a whole batch or the nightly full test runs them",
        names.len(),
        tier.map_or(String::new(), |t| format!(" ({} change)", t.name()))
    );
    d.store
        .add_debt(task, project, &scope, &reason, "mason", true, now_ms)
        .ok()
}

/// The file in a task's directory that holds the deferred names.
pub const NAMES_FILE: &str = "deferred-tests.txt";

/// The names a `tests:list` debt of `task` owes, as the test step wrote them.
pub fn names_of(d: &crate::daemon::Daemon, task: u64) -> Vec<String> {
    std::fs::read_to_string(d.cfg.task_dir(task).join(NAMES_FILE))
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

/// Whether a green full test (`(commit, verdict)` rows) holds the task's commit `landed`: a
/// green whose commit has `landed` in its history pays the debt. `is_anc(a, b)` is "a is an
/// ancestor of b". Returns the proof text.
pub fn settled_by(
    rows: &[(String, String)],
    landed: &str,
    is_anc: &dyn Fn(&str, &str) -> bool,
) -> Option<String> {
    rows.iter()
        .filter(|(_, v)| v == mason_core::full_test::GREEN)
        .find(|(c, _)| !c.is_empty() && is_anc(landed, c))
        .map(|(c, _)| {
            format!(
                "the full test of {} ran the deferred tests green",
                &c[..c.len().min(10)]
            )
        })
}

/// The green full test that ran the tests a `tests:list` debt of the commit `landed` owes. A full
/// CI schedule whose `inputs` turn macOS off did not run the Mac's tests, so then each `suites`
/// schedule (where they run instead) needs a green holding the commit too.
pub fn full_proof(
    d: &crate::daemon::Daemon,
    p: &crate::config::ProjectCfg,
    landed: &str,
    is_anc: &dyn Fn(&str, &str) -> bool,
) -> Option<String> {
    let schedule = crate::whole_every::schedule_of(p)?;
    let green = |name: &str| {
        let rows: Vec<(String, String)> = d
            .store
            .full_tests(&p.id, name)
            .unwrap_or_default()
            .into_iter()
            .map(|r| (r.commit, r.verdict))
            .collect();
        settled_by(&rows, landed, is_anc)
    };
    let proof = green(&schedule)?;
    let specs = p.schedules();
    let macos_off = specs
        .iter()
        .filter(|s| s.name == schedule)
        .filter_map(|s| s.ci.as_ref())
        .any(|c| c.inputs.iter().any(|(k, v)| k == "macos" && v == "false"));
    if macos_off {
        let mut here = specs.iter().filter(|s| s.kind == "suites").peekable();
        here.peek()?;
        if !here.all(|s| green(&s.name).is_some()) {
            return None;
        }
    }
    Some(proof)
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = 3600;
    fn cfg() -> ImpactBrake {
        ImpactBrake {
            map_age: Some(Duration::from_secs(24 * H)),
            stale_pct: Some(20),
            no_green: Some(Duration::from_secs(36 * H)),
            debts: Some(60),
        }
    }
    fn ok() -> Inputs {
        Inputs {
            map_age_secs: Some(H),
            stale_pct: Some(5),
            since_green_secs: Some(2 * H),
            open_debts: 3,
        }
    }

    #[test]
    fn a_healthy_backstop_leaves_the_budget_on() {
        assert_eq!(reason(&cfg(), &ok()), None);
    }

    #[test]
    fn each_condition_turns_the_budget_off_and_says_why() {
        let c = cfg();
        let old_map = Inputs {
            map_age_secs: Some(25 * H),
            ..ok()
        };
        assert!(reason(&c, &old_map)
            .unwrap()
            .contains("coverage map is 25 h"));
        let stale = Inputs {
            stale_pct: Some(21),
            ..ok()
        };
        assert!(reason(&c, &stale)
            .unwrap()
            .contains("21% of the map's entries"));
        let no_green = Inputs {
            since_green_secs: Some(37 * H),
            ..ok()
        };
        assert!(reason(&c, &no_green)
            .unwrap()
            .contains("no green full test"));
        let debts = Inputs {
            open_debts: 61,
            ..ok()
        };
        assert!(reason(&c, &debts).unwrap().contains("61 open debts"));
    }

    #[test]
    fn something_not_known_brakes_and_a_key_left_out_is_not_checked() {
        let unknown = Inputs {
            since_green_secs: None,
            ..ok()
        };
        assert!(reason(&cfg(), &unknown).is_some());
        let only_debts = ImpactBrake {
            debts: Some(60),
            ..Default::default()
        };
        assert_eq!(reason(&only_debts, &Inputs::default()), None);
    }

    #[test]
    fn a_green_full_test_turns_it_back_on_and_an_infrastructure_red_moves_nothing() {
        let now = 100 * H * 1000;
        let green = (60 * H * 1000, "green".to_string());
        let lost = (99 * H * 1000, "cut off".to_string());
        let red = (99 * H * 1000, "red".to_string());
        // The last green is 40 h old: brake on. A lost run after it changes nothing.
        let old = since_green(&[green.clone(), lost.clone(), red.clone()], now);
        assert_eq!(old, Some(40 * H));
        let c = cfg();
        let at = |s| Inputs {
            since_green_secs: s,
            ..ok()
        };
        assert!(reason(&c, &at(old)).is_some());
        // A new green full test.
        let fresh = (98 * H * 1000, "green".to_string());
        let now_green = since_green(&[green, lost, red, fresh], now);
        assert_eq!(now_green, Some(2 * H));
        assert_eq!(reason(&c, &at(now_green)), None);
        assert_eq!(since_green(&[], now), None);
    }

    #[test]
    fn staleness_is_a_rounded_up_percent() {
        assert_eq!(pct(21, 100), Some(21));
        assert_eq!(pct(1, 3), Some(34));
        assert_eq!(pct(0, 0), None);
    }
}
