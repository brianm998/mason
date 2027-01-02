// SPDX-License-Identifier: GPL-3.0-or-later

//! The PROJECTS view (decision 2889): one card per registered project, with its task counts,
//! releases, health, placement and what the Express button needs. It is computed for every
//! project whatever the subscription's project filter says. The health comes from one pure
//! function in `mason_core::project_health`; this module only gathers its facts.

use crate::config::CiKind;
use crate::daemon::Daemon;
use crate::views::Ctx;
use mason_core::project_health::{health, problems, Facts, ReleaseFailure};
use mason_core::{ReleaseStepState, State};
use mason_protocol::{
    CiSetup, CiStatus, ProjectCard, ProjectHealth, ProjectProblem, ProjectReleaseCard,
    ProjectsView, StateCount,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

/// The Project view for every registered project, the self project first.
pub fn projects(ctx: &Ctx) -> ProjectsView {
    cards(ctx, true)
}

/// [`projects`]; `incidents`: list the open incidents of a red base (task 4320) in place of the
/// rows that each route raises for it. The diagnosis reads the rows themselves.
pub(crate) fn cards(ctx: &Ctx, incidents: bool) -> ProjectsView {
    let landing = ctx.landing_scoped("", &[]);
    let self_project =
        crate::proposals::self_project(ctx.d).map_or_else(String::new, |(_, p)| p.id.clone());
    let pauses = ctx.d.store.pauses(ctx.now).unwrap_or_default();
    let known_red = crate::attention::known_red_counts(ctx.d, ctx.w, crate::daemon::now_ms());
    let snaps = ctx.d.release_accounts();
    let mut cards: Vec<ProjectCard> = vec![];
    for p in ctx.d.projects().values() {
        let name = p.id.clone();
        let tasks: Vec<&mason_core::Task> = ctx
            .w
            .tasks
            .values()
            .filter(|t| ctx.matches(t, &name))
            .collect();
        let counts: Vec<StateCount> = crate::views::ORDER
            .iter()
            .copied()
            .chain([State::Canceled])
            .filter_map(|s| {
                let n = tasks.iter().filter(|t| ctx.in_section(t, s)).count() as u32;
                (n > 0).then(|| StateCount {
                    state: mason_store::state_name(s).into(),
                    count: n,
                    wants_you: crate::views::wants_you(s),
                    tooltip: crate::views::tooltip_of(s).into(),
                    label: crate::views::tile_label_of(s),
                })
            })
            .collect();
        let in_flight = tasks.iter().any(|t| t.state.is_step());
        let slow = tasks
            .iter()
            .filter(|t| t.state.is_step() && ctx.row(t).slow)
            .count() as u32;
        let mine: Vec<&mason_store::PauseRow> = pauses
            .iter()
            .filter(|x| x.project.is_empty() || x.project == name)
            .collect();
        let pause_modes: Vec<String> = mine.iter().map(|x| x.mode.clone()).collect();
        let paused = !mine.is_empty();

        let card_landing = landing.cards.iter().find(|c| c.project == name);
        let freeze_rows: Vec<mason_store::FreezeRow> = ctx
            .d
            .store
            .freezes()
            .unwrap_or_default()
            .into_iter()
            .filter(|f| f.project == name)
            .collect();
        let (release, release_failures) = release_card(ctx, &name, snaps.get(&name));
        let ci = ci_card(ctx.d, p);
        let entered = |st: State| -> Vec<(u64, u64)> {
            let mut v: Vec<(u64, u64)> = tasks
                .iter()
                .filter(|t| t.state == st)
                .map(|t| (t.id.0, t.state_entered_at.0))
                .collect();
            v.sort_unstable();
            v
        };
        let red_batch_ids: Vec<(u64, Vec<u64>)> = card_landing.map_or_else(Vec::new, |c| {
            c.batches
                .iter()
                .filter(|b| b.phase == "red" && b.running)
                .map(|b| (b.id, b.tasks.clone()))
                .collect()
        });
        let ci_freeze = freeze_rows.iter().find(|f| f.source == "ci");
        let base_ref = base_ref_of(ctx.d, &name, &ci, ci_freeze);
        let facts = Facts {
            project: name.clone(),
            failed_tasks: entered(State::Failed),
            stuck_tasks: entered(State::NeedsAttention),
            red_batch_ids,
            base_ref,
            freeze_id: freeze_rows
                .iter()
                .find(|f| f.source != "ci")
                .map_or_else(String::new, |f| f.since.to_string()),
            failed: tasks.iter().filter(|t| t.state == State::Failed).count() as u32,
            stuck: tasks
                .iter()
                .filter(|t| t.state == State::NeedsAttention && ctx.answered(t).is_none())
                .count() as u32,
            red_batches: card_landing.map_or(0, |c| {
                c.batches
                    .iter()
                    .filter(|b| b.phase == "red" && b.running)
                    .count() as u32
            }),
            red_base: freeze_rows.iter().any(|f| f.source == "ci") || ci.state == "red",
            frozen: freeze_rows
                .iter()
                .find(|f| f.source != "ci")
                .map(|f| f.reason.clone()),
            releases: release_failures,
            holds: card_landing.map_or_else(Vec::new, |c| c.holds.clone()),
            drain_hold: card_landing.is_some_and(|c| !c.drain_hold.is_empty()),
            ci_warn: ci.state == "warn" || ci.full_state == "warn",
            testing_pause: card_landing
                .and_then(|c| c.testing_pause.as_ref())
                .is_some_and(|t| t.active),
            known_red: known_red.get(&name).copied().unwrap_or(0) as u32,
            slow,
            release_waits: false,
        };
        let mut verdict = health(&facts);
        let mut rows: Vec<ProjectProblem> = problems(&facts)
            .into_iter()
            .map(|p| {
                let fix = crate::problems::fix_state(ctx.d, ctx.w, &p);
                // Nobody on it and something to say: the clients show only the line then. A
                // fix that says more than its first task's link goes on the line too, which
                // wraps (task 3817).
                let more =
                    fix.line.starts_with("Fixing:") && fix.line != format!("Fixing: #{}", fix.task);
                let line = if fix.state == "none" && !fix.line.is_empty() {
                    format!("{}: {}", p.line, fix.line)
                } else if fix.state == "fixing" && more {
                    format!("{}. {}", p.line, fix.line)
                } else {
                    p.line
                };
                ProjectProblem {
                    kind: p.kind.into(),
                    key: p.key,
                    line,
                    open: p.open,
                    fix_state: fix.state.into(),
                    fix_line: fix.line,
                    diagnosis_id: fix.diagnosis,
                    fix_task: fix.task,
                    started_ms: fix.started_ms,
                }
            })
            .collect();
        if incidents {
            incident_rows(ctx, p, &name, &mut verdict, &mut rows);
        }
        cards.push(ProjectCard {
            is_self: name == self_project,
            paused,
            pause_modes,
            active: !paused && (in_flight || release.in_progress),
            counts,
            placement: Some(crate::place::project_placement(ctx.d, &name)),
            health: Some(ProjectHealth {
                level: verdict.level.name().into(),
                line: verdict.line,
                open: verdict.open,
                problems: rows,
            }),
            offer_testing_pause: card_landing.is_some_and(|c| c.offer_testing_pause),
            offer_reason: card_landing.map_or_else(String::new, |c| c.offer_reason.clone()),
            testing_pause: card_landing.and_then(|c| c.testing_pause.clone()),
            develop_flaky: card_landing.and_then(|c| c.develop_flaky.clone()),
            develop_confirming: card_landing
                .map_or_else(String::new, |c| c.develop_confirming.clone()),
            release: Some(release),
            ci: Some(ci),
            project: name,
        });
    }
    // The self project first; the rest keep the registry's order.
    cards.sort_by_key(|c| !c.is_self);
    ProjectsView { cards }
}

/// One row per open incident of the base: its age, fix task and state. They replace the rows of
/// the routes that hold the base red (the base-red freeze and the red CI).
fn incident_rows(
    ctx: &Ctx,
    p: &crate::config::ProjectCfg,
    name: &str,
    verdict: &mut mason_core::project_health::Health,
    rows: &mut Vec<ProjectProblem>,
) {
    let open = crate::incident::open_of(ctx.d, name);
    if open.is_empty() {
        return;
    }
    rows.retain(|r| {
        r.kind != "red_base"
            && !(r.kind == "frozen" && crate::diagproblem::is_red_base(ctx.d, &r.key))
    });
    let mine: Vec<ProjectProblem> = open
        .iter()
        .map(|i| {
            let line = i.line(&p.base, ctx.now);
            let live = i
                .fix
                .and_then(|n| ctx.w.tasks.get(&mason_core::TaskId(n)))
                .is_some_and(|t| !t.state.is_terminal());
            ProjectProblem {
                kind: "incident".into(),
                key: format!("incident:{name}:{}", i.id),
                line: line.clone(),
                open: "mason://landing".into(),
                fix_state: if live { "fixing" } else { "none" }.into(),
                fix_line: line,
                fix_task: i.fix.unwrap_or(0),
                started_ms: i.opened_ms,
                ..Default::default()
            }
        })
        .collect();
    if verdict.level.name() != "error" {
        verdict.level = mason_core::project_health::Level::Error;
        verdict.line = mine[0].line.clone();
        verdict.open = "mason://landing".into();
    }
    rows.splice(0..0, mine);
}

/// The release part of a card: configured, a build running (train, version, step) and the
/// latest result, and each train's current failure (newest first). A failure stands whatever
/// the train's phase: a running build does not hide it.
fn release_card(
    ctx: &Ctx,
    project: &str,
    snap: Option<crate::releases::accounting::ProjectSnap>,
) -> (ProjectReleaseCard, Vec<ReleaseFailure>) {
    let v = crate::releases::view::releases_view(ctx.w, project, snap);
    let configured = v.setup == mason_protocol::SetupState::SetupConfigured as i32;
    let mut out = ProjectReleaseCard {
        configured,
        known: v.setup != mason_protocol::SetupState::SetupUnspecified as i32,
        ..Default::default()
    };
    if !configured {
        return (out, vec![]);
    }
    let pid = ctx
        .w
        .projects
        .values()
        .find(|p| p.name == project)
        .map(|p| p.id);
    let records: Vec<&mason_core::BuildRecord> = ctx
        .w
        .releases
        .values()
        .filter(|r| Some(r.project) == pid)
        .collect();
    // A build MASON has lost track of is not said to be building (task 3759).
    let warnings: Vec<crate::releases::lost::Warning> = ctx
        .d
        .release_cmds
        .lost
        .warnings(ctx.w)
        .into_iter()
        .filter(|x| Some(x.project) == pid)
        .collect();
    if let Some(r) = records
        .iter()
        .filter(|r| !r.finished() && r.cancel_reason.is_empty())
        .filter(|r| !warnings.iter().any(|x| x.lost && x.id == r.id))
        .max_by_key(|r| r.id)
    {
        out.in_progress = true;
        out.train = r.train.clone();
        out.version = r.version.clone();
        out.step = r
            .steps
            .iter()
            .rev()
            .find(|s| s.state == ReleaseStepState::Started)
            .or(r.steps.last())
            .map_or_else(String::new, |s| s.name.clone());
    }
    if let Some(r) = records.iter().filter(|r| r.finished()).max_by_key(|r| r.id) {
        out.latest = format!("{} build {}", r.version, r.build);
    }
    let mut current: Vec<&mason_core::BuildRecord> = v
        .trains
        .iter()
        .filter_map(|t| crate::releases::alerts::current_failure(ctx.w, pid?, &t.name))
        .collect();
    current.sort_by_key(|r| std::cmp::Reverse(r.id));
    let now = crate::daemon::now_ms();
    let mut failures: Vec<ReleaseFailure> = warnings
        .into_iter()
        .rev()
        .map(|x| ReleaseFailure {
            build: x.id.0,
            unconfirmed: true,
            line: x.line,
        })
        .chain(current.into_iter().map(|r| ReleaseFailure {
            build: r.id.0,
            unconfirmed: r.outcome == Some(mason_core::ReleaseOutcome::Unconfirmed),
            line: crate::releases::alerts::card_line(ctx.w, ctx.d.landing(), r, now),
        }))
        .collect();
    // Errors before warnings; within each, the order above.
    failures.sort_by_key(|f| f.unconfirmed);
    if let Some(f) = failures.first() {
        out.latest = f.line.clone();
    }
    out.failed = failures.iter().any(|f| !f.unconfirmed);
    (out, failures)
}

/// What the key of a red base ends in. A red is named by its cause, which a landing does not
/// change (task 3816).
fn base_ref_of(
    d: &Daemon,
    project: &str,
    ci: &CiStatus,
    ci_freeze: Option<&mason_store::FreezeRow>,
) -> String {
    let red = ci.state == "red" || ci.full_state == "red" || ci_freeze.is_some();
    if let Some(c) = red.then(|| crate::basecause::present(d, project)).flatten() {
        c.id
    } else if ci.state == "red" && !ci.sha.is_empty() {
        ci.sha.clone()
    } else if ci.full_state == "red" && !ci.full_sha.is_empty() {
        ci.full_sha.clone()
    } else {
        ci_freeze.map_or_else(String::new, |f| f.reason.clone())
    }
}

/// The red-base problems of `p` as the card keys them, each with its cause in words, without
/// building the card: the alert pass runs far more often than the card is looked at.
pub(crate) fn red_base_problems(
    d: &Daemon,
    p: &crate::config::ProjectCfg,
    freezes: &[mason_store::FreezeRow],
) -> Vec<(String, String)> {
    let ci = ci_card(d, p);
    let mine = || freezes.iter().filter(|f| f.project == p.id);
    let ci_freeze = mine().find(|f| f.source == "ci");
    let mut out = vec![];
    if let Some(f) = mine().find(|f| f.source != "ci") {
        let key = format!("freeze:{}:{}", p.id, f.since);
        if crate::diagproblem::is_red_base(d, &key) {
            out.push((key, format!("Develop is frozen: {}", f.reason)));
        }
    }
    if ci_freeze.is_some() || ci.state == "red" {
        let cause = if ci.state == "red" && !ci.line.is_empty() {
            ci.line.clone()
        } else {
            "The base branch is red".to_string()
        };
        let base_ref = base_ref_of(d, &p.id, &ci, ci_freeze);
        out.push((format!("base:{}:{base_ref}", p.id), cause));
    }
    out
}

/// What the card needs from a project's repository.
#[derive(Clone, Copy, Default)]
struct RepoFacts {
    on_github: bool,
    has_workflow: bool,
}

/// What [`repo_facts`] read, and what it was read at: the base commit, the remote's name, and
/// the size and time of `.git/config` (where the remote's URL lives).
type FactsKey = (String, String, Option<(u64, std::time::SystemTime)>);

/// The facts of `p`'s repository, read again only when the base commit or the repository's
/// config moved, so a view of an unmoved project starts no git process. Never asks GitHub.
fn repo_facts(p: &crate::config::ProjectCfg) -> RepoFacts {
    static KEPT: LazyLock<Mutex<HashMap<PathBuf, (FactsKey, RepoFacts)>>> =
        LazyLock::new(Mutex::default);
    let base_ref = p.base_ref();
    let Some(base) = crate::file_hold::read_ref(&p.path, &base_ref)
        .or_else(|| mason_landing::git::rev_parse(&p.path, &base_ref).ok())
    else {
        return RepoFacts::default();
    };
    let config = std::fs::metadata(p.path.join(".git/config"))
        .ok()
        .and_then(|m| Some((m.len(), m.modified().ok()?)));
    let remote = p.remote.clone().unwrap_or_default();
    let key = (base, remote, config);
    let kept = || KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, facts)) = kept().get(&p.path).filter(|(k, _)| *k == key) {
        return *facts;
    }
    let texts: Vec<String> = mason_adapters::github::workflow_files_at(&p.path, &key.0)
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    let facts = RepoFacts {
        on_github: p
            .remote
            .as_deref()
            .and_then(|r| crate::ssh_keys::remote_url(&p.path, r))
            .is_some_and(|url| crate::ssh_keys::github_repo(&url).is_some()),
        has_workflow: crate::ci_card::has_workflow(&texts, &p.base),
    };
    kept().insert(p.path.clone(), (key, facts));
    facts
}

/// What the CI card reads of the watch's last poll, and whether the watch is off.
pub(crate) fn ci_reading(
    d: &Daemon,
    p: &crate::config::ProjectCfg,
) -> (crate::ci_card::Reading, bool) {
    let interval = p.services.ci.as_ref().map_or(20, |c| c.poll_s);
    let saved = crate::ci_watch::load(d, &p.id);
    let pid = d.project_id_by_name(&p.id);
    let github = matches!(
        p.services.ci.as_ref().map(|c| &c.kind),
        Some(CiKind::GithubActions { .. })
    );
    let watch_off = github && pid.is_some_and(|pid| d.current_def(pid).watch_ci.is_none());
    let r = if watch_off {
        crate::ci_card::watch_off()
    } else {
        crate::ci_card::present(
            p.services.ci.is_some(),
            saved.card.as_ref(),
            crate::daemon::now_ms(),
            interval,
        )
    };
    (r, watch_off)
}

/// The CI card: what the base-branch watch read at its last poll, never a request of its own.
/// A project with no `[ci]` has none; a `github-actions` one with the watch off says so; any
/// other with no reading yet is `unknown`.
fn ci_card(d: &Daemon, p: &crate::config::ProjectCfg) -> CiStatus {
    let pid = d.project_id_by_name(&p.id);
    let (r, watch_off) = ci_reading(d, p);
    let repo = repo_facts(p);
    let setting_up = pid.is_some_and(|pid| {
        d.store
            .open_owner_sessions()
            .unwrap_or_default()
            .iter()
            .any(|s| s.kind == crate::ci_setup::KIND && s.project == Some(pid.0))
    }) && !crate::ci_connect::has_first_reading(d, p);
    let setup = if setting_up {
        CiSetup::SettingUp
    } else if watch_off {
        CiSetup::WatchOff
    } else if p.services.ci.is_some() {
        CiSetup::Configured
    } else if repo.on_github {
        CiSetup::None
    } else {
        CiSetup::Unavailable
    };
    let push_state = r.push_state;
    let f = r.full.unwrap_or_default();
    let full_line = if f.state == "settled" || f.state == "warn" {
        f.line
    } else {
        String::new()
    };
    let mut out = CiStatus {
        state: r.state,
        line: r.line,
        url: r.url,
        sha: r.sha,
        since_ms: r.since_ms,
        full_state: f.state,
        full_url: f.url,
        full_sha: f.sha,
        full_since_ms: f.since_ms,
        full_behind: f.behind,
        full_running: f.running,
        full_line,
        setup: setup.into(),
        has_workflow: repo.has_workflow,
        full_nights: vec![],
    };
    // MASON's own full test (no CI run to read) keeps its warning on the run's row.
    if out.full_state.is_empty() {
        let row = d.store.last_full_test(&p.id).ok().flatten();
        let said = row.as_ref().and_then(|r| {
            let at = r.note.find(crate::warnred::WARNING)?;
            Some((r, r.note[at..].to_string()))
        });
        if let Some((row, said)) = said {
            out.full_state = "warn".into();
            out.full_sha.clone_from(&row.commit);
            out.full_since_ms = row.started_ms;
            out.full_line.clone_from(&said);
            if matches!(out.state.as_str(), "" | "none" | "green") {
                out.state = "warn".into();
                out.line = said;
            }
        }
    }
    own_full_red(d, p, &mut out);
    out.full_nights = full_nights(d, p);
    follow_verdict(d, p, &push_state, &mut out);
    say_goes_on(d, p, &mut out);
    if !watch_off {
        say_untested(d, p, &mut out);
    }
    out
}

/// A workflow that keeps failing without testing is named beside the push result, whose state
/// it does not change (#4813).
fn say_untested(d: &Daemon, p: &crate::config::ProjectCfg, card: &mut CiStatus) {
    if let Some(said) = crate::ci_watch::untested_note(d, &p.id) {
        if !card.line.is_empty() {
            card.line.push_str(" \u{b7} ");
        }
        card.line.push_str(&said);
    }
}

/// A red of MASON's own full test (a `suites` schedule: its newest finished run) shows on the
/// card's full row as a red CI leg would. The macOS tests of the nightly run that way, so the CI
/// full run alone can be green while this Mac found them red.
fn own_full_red(d: &Daemon, p: &crate::config::ProjectCfg, card: &mut CiStatus) {
    use mason_core::full_test as full;
    if card.full_state == "red" {
        return;
    }
    for spec in p.schedules().into_iter().filter(|s| s.kind == "suites") {
        let rows = d.store.full_tests(&p.id, &spec.name).unwrap_or_default();
        let Some(row) = rows
            .iter()
            .find(|r| r.verdict == full::GREEN || r.verdict == full::RED)
            .filter(|r| r.verdict == full::RED)
        else {
            continue;
        };
        let suites: Vec<String> = spec
            .ci
            .iter()
            .flat_map(|c| &c.suites)
            .filter(|n| {
                matches!(d.store.suite_red(&p.id, n), Ok(Some((base, ..))) if base == row.commit)
            })
            .cloned()
            .collect();
        card.full_state = "red".into();
        card.full_url.clear();
        card.full_sha.clone_from(&row.commit);
        card.full_since_ms = row.started_ms;
        card.full_line = format!(
            "Full test `{}` is red at {}: {}",
            spec.name,
            full::short(&row.commit),
            if suites.is_empty() {
                "see its task".to_string()
            } else {
                suites.join(", ")
            }
        );
        return;
    }
}

/// How many of the last nights each full-run schedule (`ci` or `suites`) was green; named when
/// there is more than one such line.
fn full_nights(d: &Daemon, p: &crate::config::ProjectCfg) -> Vec<String> {
    let lines: Vec<(String, String)> = p
        .schedules()
        .into_iter()
        .filter(|s| s.kind == "ci" || s.kind == "suites")
        .filter_map(|s| {
            let rows = d.store.full_tests(&p.id, &s.name).unwrap_or_default();
            Some((crate::ci_schedule::nights_line(&rows)?, s.name.clone()))
        })
        .collect();
    let named = lines.len() > 1;
    lines
        .into_iter()
        .map(|(line, name)| match named {
            true => format!("{name}: {line}"),
            false => line,
        })
        .collect()
}

/// A red project whose known reds have their fix says so, and that it goes on (#4343).
fn say_goes_on(d: &Daemon, p: &crate::config::ProjectCfg, card: &mut CiStatus) {
    let said = d.project_id_by_name(&p.id).and_then(|pid| {
        let w = d.world().ok()?;
        crate::redlane::goes_on(d, &w, pid, crate::daemon::now_ms())
    });
    if let Some(said) = said {
        if !card.line.is_empty() {
            card.line.push_str(" \u{b7} ");
        }
        card.line.push_str(&said);
    }
}

/// The card follows the base commit's verdict (#4318) once there is one: red when it is red,
/// else what the push runs alone say. A red full run stays on its own row and makes nothing red.
fn follow_verdict(
    d: &Daemon,
    p: &crate::config::ProjectCfg,
    push_state: &str,
    card: &mut CiStatus,
) {
    let Some((v, line)) = crate::base_verdict::summary(d, p, crate::daemon::now_ms()) else {
        return;
    };
    if v.state == crate::base_verdict::State::Red {
        card.state = "red".into();
        card.line = line;
        card.sha = v.sha;
        return;
    }
    if card.state == "red" && !push_state.is_empty() && push_state != "red" {
        card.state = push_state.to_string();
        card.line = line;
    } else if card.line.is_empty() {
        card.line = line;
    } else {
        card.line = format!("{} \u{b7} {line}", card.line);
    }
}
