// SPDX-License-Identifier: GPL-3.0-or-later

//! MASON working on its own repository (Part 13), as the *running* daemon sees
//! it. A project with a `[self]` section is MASON's own:
//!
//! - **Holds.** Before a self-change joins the landing queue, the running
//!   version's compiled rules (`protect`) look at its diff. If it touches a gate,
//!   guard, budget, verdict or trust file, or weakens one anywhere (a removed
//!   assertion, a raised limit, a broadened skip), the task waits for the owner
//!   (the default, `holds = "owner"`), and the approval is for that exact diff at that exact
//!   commit (its head SHA, resolved once by the landing job and carried to the pin). Under an
//!   explicit `holds = "review"` a protected-only change lands without a wait and a weakening
//!   one goes back to the agent. The owner can approve a task's protected-only change in
//!   advance (`mason task approve-protected`); that never covers a weakening finding or an
//!   unreadable change. An unreadable change waits for the owner whatever `holds` says.
//! - **Every other project** (task 2396). A project without `[self]` holds a change to
//!   `.mason/**` or `.github/workflows/**` for the owner (`protect::MINIMAL_PROTECTED`), with no
//!   weakening scan and no limits. The registration key `protect_minimal = false` turns it off.
//! - **Limits.** Open self-tasks (not those held behind a blocker, nor proposed ones), tasks per week and agent steps per period are
//!   capped for the work MASON starts for itself (agent proposals, self-filed fixes,
//!   outside issues); filing past a cap is refused with the number and the limit.
//!   The owner's own tasks are never counted or refused for how many there are.
//! - **Rollback.** A rollback starts a cooldown during which no self-task may be
//!   filed, and files one proposal (waiting for the owner) saying what failed.

use crate::config::{ProjectCfg, SelfCfg};
use crate::daemon::now_ms;
use crate::jobs::Ctx;
use crate::protect;
use crate::update::{Boots, Runtimes};
use crate::Daemon;
use mason_core::*;
use mason_landing::git;
use std::sync::Arc;
use std::time::Duration;

pub fn is_self(p: &ProjectCfg) -> bool {
    p.self_cfg.is_some()
}

/// The owner's live lift of the nightly-red admission hold (#2425).
pub type Lift = mason_store::NightlyLift;

/// The longest a lift of the nightly hold may last: switches expire.
pub const LIFT_MAX_HOURS: u64 = 24;

/// Why this queued task must wait while the full test is red (#2425), or `None`.
/// `rows` are the project's whole-suite records, newest first (every schedule's rows may be
/// passed; those of any trigger, `nightly`, `quiet` or `manual`, count alike). The newest
/// finished row that was not cut off decides: red holds, green ends the hold, so a green full
/// test of any trigger clears a red nightly. A task of a project that is not MASON's own, an
/// urgent task (the fix: the schedule files its red fixes urgent), and any task while a live
/// lift stands are never held. One cut-off run leaves the previous verdict standing; two in a
/// row count as red ("unfinished is not green").
pub fn nightly_hold(
    rows: &[mason_core::full_test::Tested],
    task: &Task,
    self_project: bool,
    lift: Option<&Lift>,
    now: u64,
) -> Option<String> {
    if !self_project || task.priority == Priority::Urgent || crate::redfix::is_red_fix(task) {
        return None;
    }
    if lift.is_some_and(|l| l.live_at(now)) {
        return None;
    }
    let mut nightly: Vec<&mason_core::full_test::Tested> =
        rows.iter().filter(|r| !r.running()).collect();
    nightly.sort_by_key(|r| std::cmp::Reverse(r.started_ms));
    let cut = |r: &&mason_core::full_test::Tested| r.verdict == "cut off";
    let leading = nightly.iter().take_while(|r| cut(r)).count();
    let counted = nightly.iter().find(|r| !cut(r));
    let (shown, red) = if leading >= 2 {
        // Name the cut-off run: its red jobs are unknown, the last red one's stand in.
        let jobs = counted
            .filter(|r| r.verdict == "red")
            .map_or(0, |r| r.red.len());
        (nightly[0], jobs)
    } else {
        match counted {
            Some(r) if r.verdict == "red" => (*r, r.red.len()),
            _ => return None,
        }
    };
    let what = if leading >= 2 {
        "cut off twice running"
    } else {
        "red"
    };
    Some(format!(
        "the {} full test of {} on {} is {what} ({red} red jobs); only urgent fixes start",
        shown.trigger,
        mason_core::full_test::short(&shown.commit),
        date_text(shown.started_ms)
    ))
}

/// `YYYY-MM-DD` (UTC) of a time in ms.
fn date_text(ms: u64) -> String {
    let z = (ms / 86_400_000) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The owner lifts the nightly-red admission hold of a project for `hours` (1 to 24).
pub fn set_nightly_lift(
    d: &Arc<Daemon>,
    project: ProjectId,
    hours: u64,
    reason: &str,
    who: &str,
    now: u64,
) -> Result<Lift, (u16, String)> {
    if !crate::attention::is_owner(d, who) {
        return Err(refuse_not_owner(d, who));
    }
    let p = d
        .project(project)
        .ok_or((404, "no such project".to_string()))?;
    if !(1..=LIFT_MAX_HOURS).contains(&hours) {
        return Err((400, format!("hours must be 1 to {LIFT_MAX_HOURS}")));
    }
    if reason.trim().is_empty() {
        return Err((400, "say why the hold is lifted".to_string()));
    }
    let expires = now + hours * 3_600_000;
    d.store
        .set_nightly_lift(project.0, who, reason, now, expires)
        .map_err(|e| (500, e.to_string()))?;
    crate::attention::intervene(
        d,
        "nightly_lift",
        None,
        who,
        &format!("{}: nightly hold lifted for {hours} h: {reason}", p.id),
        "",
    );
    d.poke();
    Ok(Lift {
        project: project.0,
        by: who.to_string(),
        reason: reason.to_string(),
        at: now,
        expires_at: expires,
    })
}

/// The owner ends a lift early. False if none was on.
pub fn end_nightly_lift(
    d: &Arc<Daemon>,
    project: ProjectId,
    who: &str,
) -> Result<bool, (u16, String)> {
    if !crate::attention::is_owner(d, who) {
        return Err(refuse_not_owner(d, who));
    }
    let was = d
        .store
        .clear_nightly_lift(project.0)
        .map_err(|e| (500, e.to_string()))?;
    if was {
        crate::attention::intervene(d, "nightly_lift_end", None, who, "nightly lift ended", "");
        d.poke();
    }
    Ok(was)
}

/// The nightly hold's text for a queued task, read from the store (#2425).
pub fn nightly_hold_of(d: &Daemon, t: &Task, now: u64) -> Option<String> {
    nightly_hold_in(d, t, now, None)
}

/// What the nightly hold reads for one project: its full-test rows and the owner's lift.
type NightlyInputs = (Vec<mason_core::full_test::Tested>, Option<Lift>);

/// The nightly hold's store reads, kept per project for one view build, so a sidebar of many
/// queued tasks reads each project's rows once and not once per task. It lives as long as the
/// build that made it (milliseconds), so a row it serves is as fresh as the build.
#[derive(Default)]
pub struct NightlyCache(
    std::sync::Mutex<std::collections::HashMap<u64, std::sync::Arc<NightlyInputs>>>,
);

impl NightlyCache {
    /// How many projects have been read.
    pub fn len(&self) -> usize {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// [`nightly_hold_of`], reading through `cache` when there is one.
pub fn nightly_hold_in(
    d: &Daemon,
    t: &Task,
    now: u64,
    cache: Option<&NightlyCache>,
) -> Option<String> {
    let p = d.project(t.project)?;
    if !is_self(p) {
        return None;
    }
    let read = || -> NightlyInputs {
        let mut names: Vec<String> = p.schedules().into_iter().map(|s| s.name).collect();
        if !names.iter().any(|n| n == "nightly") {
            names.push("nightly".to_string());
        }
        let mut rows = vec![];
        for name in names {
            rows.extend(crate::ci_schedule::tested(
                &d.store.full_tests(&p.id, &name).unwrap_or_default(),
            ));
        }
        let lift = d.store.nightly_lift(t.project.0, now).ok().flatten();
        (rows, lift)
    };
    let inputs = match cache {
        None => std::sync::Arc::new(read()),
        Some(c) => {
            let hit =
                c.0.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&t.project.0)
                    .cloned();
            match hit {
                Some(h) => h,
                None => {
                    // Read outside the lock; a racing read of the same value is harmless.
                    let h = std::sync::Arc::new(read());
                    c.0.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(t.project.0, h.clone());
                    h
                }
            }
        }
    };
    nightly_hold(&inputs.0, t, true, inputs.1.as_ref(), now)
}

pub enum Gate {
    /// Nothing stops it (or the owner approved this diff).
    Go,
    /// The task left the step while it waited.
    Gone,
    /// The change weakens a check: back to development, with what was found.
    SentBack { reason: String, feedback: String },
}

/// The change a task's branch makes against what it lands on.
pub struct Change {
    pub files: Vec<protect::Changed>,
    pub diff: String,
    /// The git range the diff was read from, for the owner to open.
    pub range: String,
}

fn resolves(repo: &std::path::Path, r: &str) -> bool {
    git::run(
        repo,
        &["rev-parse", "--verify", "-q", &format!("{r}^{{commit}}")],
    )
    .is_ok()
}

fn is_ancestor(repo: &std::path::Path, a: &str, b: &str) -> bool {
    git::run(repo, &["merge-base", "--is-ancestor", a, b]).is_ok()
}

/// The ref to diff against: the freshest of the remote-tracking base and the local
/// base (the one whose history holds the other). A stale `origin/develop` would make
/// work that already landed look like this task's change. Never fetches.
pub fn scan_base(repo: &std::path::Path, base_ref: &str, base: &str) -> String {
    if base_ref == base || !resolves(repo, base) {
        return base_ref.to_string();
    }
    if !resolves(repo, base_ref) || is_ancestor(repo, base_ref, base) {
        return base.to_string();
    }
    base_ref.to_string()
}

/// The change `head` (a commit, or a branch) adds to `base_ref` (or the local `base` if that is ahead):
/// only what the branch did since the merge-base, so files that came in by merging
/// the base into the branch do not count.
pub fn change_in(
    repo: &std::path::Path,
    base_ref: &str,
    base: &str,
    head: &str,
) -> Result<Change, String> {
    if head.is_empty() {
        return Err("no commit to read".into());
    }
    let from = scan_base(repo, base_ref, base);
    let range = format!("{from}...{head}");
    read_change(repo, range)
}

/// Read a pinned range with the same flags as the task change scan.
pub(crate) fn read_change(repo: &std::path::Path, range: String) -> Result<Change, String> {
    let names = git::run(
        repo,
        &["diff", "--name-status", "-z", "--no-renames", &range],
    )
    .map_err(|e| e.to_string())?;
    // Fixed flags: no rename folding, binary files read as text, no external diff or
    // textconv driver, and a/ b/ prefixes whatever the repository config says.
    let diff = git::run(
        repo,
        &[
            "-c",
            "diff.noprefix=false",
            "-c",
            "diff.mnemonicPrefix=false",
            "diff",
            "-U0",
            "--no-color",
            "--no-renames",
            "--text",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &range,
        ],
    )
    .map_err(|e| e.to_string())?;
    let mut files = vec![];
    let mut it = names.split('\0').filter(|x| !x.is_empty());
    while let (Some(status), Some(path)) = (it.next(), it.next()) {
        files.push(protect::Changed {
            path: path.to_string(),
            added: status == "A",
        });
    }
    Ok(Change { files, diff, range })
}

pub fn change_of(p: &ProjectCfg, head: &str) -> Result<Change, String> {
    change_in(&p.path, &p.base_ref(), &p.base, head)
}

/// What `submit_change` says about a change before the test step: the weakening findings
/// and the notes, read from the same scan landing runs. `Err` if the change cannot be read.
pub fn submission_scan(
    repo: &std::path::Path,
    base_ref: &str,
    base: &str,
    branch: &str,
) -> Result<(Vec<protect::Finding>, Vec<protect::Finding>), String> {
    let ch = change_in(repo, base_ref, base, branch)?;
    Ok((protect::scan_diff(&ch.diff), protect::scan_notes(&ch.diff)))
}

/// Record the reviewer's approval of a submitted change's weakening findings as a waiver, the
/// same as the owner's (#2940): `approved_by` is `reviewer:<model>`, and the findings are listed
/// so a base merge or a commit that adds no new removal keeps it.
pub fn record_reviewer_waiver(
    d: &Daemon,
    task: TaskId,
    head: &str,
    hash: &str,
    found: &[protect::Finding],
    r: &crate::trustreview::Review,
) {
    let reasons = waiver_reasons(
        &format!(
            "reviewer {} approved: {}",
            r.model,
            r.summary.replace('\n', " ")
        ),
        found,
    );
    if d.store
        .put_hold(task.0, head, hash, &reasons, now_ms())
        .is_ok()
    {
        let _ = d.store.approve_hold(
            task.0,
            &format!("{}{}", crate::submit::REVIEWER_PREFIX, r.model),
            now_ms(),
        );
    }
}

/// Did the reviewer approve exactly this diff of the task? Then a `weakening` question about it
/// is not asked: there is nothing left for the owner to decide (#2940).
pub fn reviewer_approved(d: &Daemon, task: TaskId, hash: &str) -> bool {
    d.store.hold(task.0).ok().flatten().is_some_and(|h| {
        h.diff_hash == hash
            && h.approved_by
                .as_deref()
                .is_some_and(|b| b.starts_with(crate::submit::REVIEWER_PREFIX))
    })
}

/// The hash of the diff `submit_change` judges, the one landing's gate hashes (#1600).
pub fn submission_hash(
    repo: &std::path::Path,
    base_ref: &str,
    base: &str,
    branch: &str,
) -> Result<String, String> {
    Ok(protect::diff_hash(
        &change_in(repo, base_ref, base, branch)?.diff,
    ))
}

/// Is there an owner-approved hold for exactly this diff hash? That is the owner's waiver.
/// Used where no head is known (the submission scan); the gate uses [`waiver_covers_at`].
pub fn waiver_covers(d: &Daemon, task: TaskId, hash: &str) -> bool {
    d.store
        .hold(task.0)
        .ok()
        .flatten()
        .is_some_and(|h| h.approved_by.is_some() && h.diff_hash == hash)
}

/// The owner's waiver for this diff hash at exactly this head commit.
pub fn waiver_covers_at(d: &Daemon, task: TaskId, head: &str, hash: &str) -> bool {
    d.store
        .hold(task.0)
        .ok()
        .flatten()
        .is_some_and(|h| h.approved_by.is_some() && h.diff_hash == hash && h.head == head)
}

/// Marks a waived finding in a hold's reasons (one line each).
const WAIVED_MARK: &str = "\nwaived-finding\t";

/// A finding's identity for a waiver: file, kind, the detail without its numbers, and the
/// first number of the detail (how much was removed). Not the line, which a base merge moves.
fn finding_key(f: &protect::Finding) -> String {
    let first: String = f
        .detail
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let shape: String = f
        .detail
        .chars()
        .filter(|c| !c.is_ascii_digit() && *c != '\t' && *c != '\n')
        .collect();
    format!(
        "{}\t{}\t{}\t{}",
        f.file.replace(['\t', '\n'], " "),
        f.kind,
        shape,
        if first.is_empty() { "0" } else { &first }
    )
}

fn waived_keys(reasons: &str) -> Vec<(String, u64)> {
    reasons
        .split(WAIVED_MARK)
        .skip(1)
        .filter_map(|k| {
            let k = k.lines().next()?;
            let (id, n) = k.rsplit_once('\t')?;
            Some((id.to_string(), n.parse().ok()?))
        })
        .collect()
}

fn split_key(k: &str) -> (String, u64) {
    let (id, n) = k.rsplit_once('\t').unwrap_or((k, "0"));
    (id.to_string(), n.parse().unwrap_or(0))
}

/// Reasons text for an owner waiver: the readable list, then one line per waived finding.
fn waiver_reasons(why: &str, found: &[protect::Finding]) -> String {
    let mut r = why.to_string();
    for f in found {
        r.push_str(WAIVED_MARK);
        r.push_str(&finding_key(f));
    }
    r
}

/// Does the owner's waiver cover every one of these findings (#2794)? Findings are matched by
/// identity, not by head or diff hash, so a base merge or a commit that adds no new removal
/// keeps the waiver; a new or larger removal does not. False for a hold with no waived list.
pub fn waiver_covers_findings(d: &Daemon, task: TaskId, found: &[protect::Finding]) -> bool {
    if found.is_empty() {
        return false;
    }
    let Some(h) = d.store.hold(task.0).ok().flatten() else {
        return false;
    };
    if h.approved_by.is_none() {
        return false;
    }
    let mut left = waived_keys(&h.reasons);
    found.iter().all(|f| {
        let (id, n) = split_key(&finding_key(f));
        match left.iter().position(|(i, m)| *i == id && n <= *m) {
            Some(pos) => {
                left.remove(pos);
                true
            }
            None => false,
        }
    })
}

/// The findings the current scan reports that the owner's waiver does not cover.
pub fn uncovered_findings(
    d: &Daemon,
    task: TaskId,
    found: &[protect::Finding],
) -> Vec<protect::Finding> {
    let mut left = d
        .store
        .hold(task.0)
        .ok()
        .flatten()
        .filter(|h| h.approved_by.is_some())
        .map(|h| waived_keys(&h.reasons))
        .unwrap_or_default();
    let mut out = vec![];
    for f in found {
        let (id, n) = split_key(&finding_key(f));
        match left.iter().position(|(i, m)| *i == id && n <= *m) {
            Some(pos) => {
                left.remove(pos);
            }
            None => out.push(f.clone()),
        }
    }
    out
}

/// The owner waives the weakening findings of a task's branch as it stands now: an approved
/// hold for this diff hash, with the waived findings listed in it. Owner only; a new or larger
/// removal is not in the list and the refusal returns (#2794). Not the debt "waive" of the landing redesign.
pub fn waive_weakening(d: &Arc<Daemon>, task: TaskId, who: &str) -> Result<String, (u16, String)> {
    if !crate::attention::is_owner(d, who) {
        crate::attention::intervene(
            d,
            "refused_answer",
            Some(task),
            who,
            "not the owner's identity",
            "",
        );
        return Err((
            403,
            format!(
                "{who:?} is not the owner's identity; only the owner can waive a weakening finding"
            ),
        ));
    }
    let w = d.world().map_err(|e| (500, e.to_string()))?;
    let t = w
        .tasks
        .get(&task)
        .ok_or((404, format!("no task #{}", task.0)))?;
    let p = d
        .project(t.project)
        .ok_or((404, "the task's project is gone".to_string()))?;
    if p.self_cfg.is_none() {
        return Err((409, "this project has no self-change rules to waive".into()));
    }
    let head = git::rev_parse(&p.path, &p.branch(task.0))
        .map_err(|e| (409, format!("cannot read the branch: {e}")))?;
    let (found, _) = submission_scan(&p.path, &p.base_ref(), &p.base, &head)
        .map_err(|e| (409, format!("cannot read the branch: {e}")))?;
    if found.is_empty() {
        return Err((
            409,
            format!(
                "task #{}'s branch has no weakening finding to waive",
                task.0
            ),
        ));
    }
    let hash = submission_hash(&p.path, &p.base_ref(), &p.base, &head).map_err(|e| (409, e))?;
    let list: Vec<String> = found.iter().map(describe_finding).collect();
    let why = format!("owner waived: {}", list.join("; "));
    let why = waiver_reasons(&why, &found);
    // put_hold keeps a hold for the same diff and head as it is; the waiver's list must land.
    let _ = d.store.clear_hold(task.0);
    d.store
        .put_hold(task.0, &head, &hash, &why, now_ms())
        .map_err(|e| (500, e.to_string()))?;
    d.store
        .approve_hold(task.0, who, now_ms())
        .map_err(|e| (500, e.to_string()))?;
    crate::attention::intervene(d, "weakening_waiver", Some(task), who, &why, "");
    d.landing().wake();
    d.poke();
    Ok(hash)
}

/// The owner turns "approve protected file changes" on or off for a task (task 1714).
/// Returns what the flag does: under an explicit `holds = "review"` nothing, because nothing waits.
pub fn set_protected_approval(
    d: &Arc<Daemon>,
    task: TaskId,
    on: bool,
    who: &str,
) -> Result<&'static str, (u16, String)> {
    if !crate::attention::is_owner(d, who) {
        crate::attention::intervene(
            d,
            "refused_answer",
            Some(task),
            who,
            "not the owner's identity",
            "",
        );
        return Err((
            403,
            format!("{who:?} is not the owner's identity; only the owner can approve protected file changes"),
        ));
    }
    let w = d.world().map_err(|e| (500, e.to_string()))?;
    let t = w
        .tasks
        .get(&task)
        .ok_or((404, format!("no task #{}", task.0)))?;
    let p = d
        .project(t.project)
        .ok_or((404, "the task's project is gone".to_string()))?;
    // A submitted branch (`mason task submit`) is held for protected paths in any project.
    let submitted = crate::submit::is_submitted(d, task.0);
    let cfg = p.self_cfg.as_ref();
    if cfg.is_none() && !submitted && !p.protect_minimal {
        return Err((
            409,
            "this project has no protected files (no [self] section, and protect_minimal = false)"
                .into(),
        ));
    }
    d.store
        .set_protected_approval(task.0, on, who, now_ms())
        .map_err(|e| (500, e.to_string()))?;
    crate::attention::intervene(
        d,
        "protected_approval",
        Some(task),
        who,
        if on { "on" } else { "off" },
        "",
    );
    d.landing().wake();
    d.poke();
    Ok(if cfg.is_none() && p.protect_minimal {
        "in effect: minimal protected set"
    } else if submitted || cfg.is_some_and(|c| c.holds == crate::config::Holds::Owner) {
        "in effect: holds = owner"
    } else {
        "none: holds = review (set explicitly)"
    })
}

/// The most hours a standing approval can be given for; longer means `None` (until turned off).
pub const STANDING_MAX_HOURS: u64 = 168;

/// What a hold approved under a standing approval is recorded as: "<owner> (standing approval)".
fn standing_label(by: &str) -> String {
    format!("{by} (standing approval)")
}

pub(crate) fn refuse_not_owner(d: &Arc<Daemon>, who: &str) -> (u16, String) {
    crate::attention::intervene(
        d,
        "refused_answer",
        None,
        who,
        "not the owner's identity",
        "",
    );
    (
        403,
        format!("{who:?} is not the owner's identity; only the owner can approve protected file changes"),
    )
}

/// The owner allows protected-file changes in `project` for `hours` (1 to 168), or until turned
/// off (`None`) (#2496). It covers a protected-only change, never a weakening finding or an
/// unreadable change, and a task already waiting is released. `now` is the clock.
pub fn set_standing_approval(
    d: &Arc<Daemon>,
    project: ProjectId,
    hours: Option<u64>,
    who: &str,
    now: u64,
) -> Result<mason_store::StandingApproval, (u16, String)> {
    if !crate::attention::is_owner(d, who) {
        return Err(refuse_not_owner(d, who));
    }
    let p = d
        .project(project)
        .ok_or((404, "no such project".to_string()))?;
    if let Some(h) = hours {
        if !(1..=STANDING_MAX_HOURS).contains(&h) {
            return Err((
                400,
                format!(
                    "hours must be 1 to {STANDING_MAX_HOURS}, or null for until you turn it off"
                ),
            ));
        }
    }
    let expires = hours.map(|h| now + h * 3_600_000);
    d.store
        .set_standing_approval(project.0, who, now, expires)
        .map_err(|e| (500, e.to_string()))?;
    let detail = match hours {
        Some(h) => format!("{}: on for {h} h", p.id),
        None => format!("{}: on until turned off", p.id),
    };
    crate::attention::intervene(d, "standing_approval", None, who, &detail, "");
    d.landing().wake();
    d.poke();
    Ok(mason_store::StandingApproval {
        project: project.0,
        by: who.to_string(),
        at: now,
        expires_at: expires,
    })
}

/// The owner turns the standing approval off. False if none was on.
pub fn end_standing_approval(
    d: &Arc<Daemon>,
    project: ProjectId,
    who: &str,
) -> Result<bool, (u16, String)> {
    if !crate::attention::is_owner(d, who) {
        return Err(refuse_not_owner(d, who));
    }
    let p = d
        .project(project)
        .ok_or((404, "no such project".to_string()))?;
    let was = d
        .store
        .clear_standing_approval(project.0)
        .map_err(|e| (500, e.to_string()))?;
    if was {
        crate::attention::intervene(
            d,
            "standing_approval_end",
            None,
            who,
            &format!("{}: turned off", p.id),
            "",
        );
    }
    Ok(was)
}

/// Drop the standing approvals that ran out by `now` and record each end once. A grant that has
/// expired counts as none whether or not this ran; it only keeps the record.
pub fn expire_standing_approvals(d: &Arc<Daemon>, now: u64) {
    for s in d.store.standing_approvals().unwrap_or_default() {
        if s.live_at(now) {
            continue;
        }
        if d.store.clear_standing_approval(s.project).unwrap_or(false) {
            let name = d
                .project(ProjectId(s.project))
                .map_or_else(|| format!("#{}", s.project), |p| p.id.clone());
            crate::attention::intervene(
                d,
                "standing_approval_end",
                None,
                &s.by,
                &format!("{name}: expired"),
                "",
            );
        }
    }
}

/// Who a standing approval in force at `now` names, if there is one for the project.
fn standing_by(d: &Daemon, project: ProjectId, now: u64) -> Option<String> {
    d.store
        .standing_approval(project.0, now)
        .ok()
        .flatten()
        .map(|s| s.by)
}

/// One finding as the agent reads it: file, line and rule.
pub fn describe_finding(f: &protect::Finding) -> String {
    match f.line {
        Some(l) => format!("{}:{l}: {} ({})", f.file, f.kind, f.detail),
        None => format!("{}: {} ({})", f.file, f.kind, f.detail),
    }
}

/// Starts the reason of a hold put by landing on a conflict resolution (task 2393).
pub const RESOLUTION_HOLD: &str = "conflict resolution: ";

/// Who a conflict resolution approved by the standing `migrations` rule is recorded as (#3351).
pub const MIGRATIONS_APPROVER: &str = "standing:migrations-resolver";

/// Standing approval for the mechanical class (#3351): `Some(note)` when every protected file of
/// the resolution (merge commit at `HEAD` of `wt`, first parent = the base side) is one the
/// `migrations` resolver handles, is in `append_only`, keeps the base's lines first and
/// unchanged, and has only well-formed, distinct hash lines. A weakening finding, any other
/// protected file, or `enabled = false` gives `None`: the owner decides as before.
pub fn migrations_resolution_approved(
    wt: &std::path::Path,
    found: &protect::Inspection,
    cfg: &mason_landing::config::LandingConfig,
) -> Option<String> {
    if !cfg.auto_approve_migrations
        || !found.weakening.is_empty()
        || found.protected.is_empty()
    {
        return None;
    }
    let show = |rev: &str, path: &str| {
        mason_landing::git::run(wt, &["show", &format!("{rev}:{path}")]).ok()
    };
    for (path, _) in &found.protected {
        let by_resolver = cfg
            .resolve
            .migrations
            .iter()
            .any(|g| mason_landing::jsonunion::glob_match(g, path));
        if !by_resolver || !cfg.append_only.iter().any(|a| a == path) {
            return None;
        }
        let base = show("HEAD^1", path)?;
        let merged = show("HEAD", path)?;
        if mason_landing::appendonly::first_violation(&base, &merged).is_some() {
            return None;
        }
        // The lock's own shape, as the store's `migration_lock` test reads it.
        let mut seen = std::collections::HashSet::new();
        for l in merged
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
        {
            if l.len() != 16 || !l.bytes().all(|b| b.is_ascii_hexdigit()) || !seen.insert(l) {
                return None;
            }
        }
    }
    let names: Vec<&str> = found.protected.iter().map(|(p, _)| p.as_str()).collect();
    Some(format!(
        "append-only merge of {} by the migrations resolver",
        names.join(", ")
    ))
}

/// A task landing held for its conflict resolution waits here for the owner's approval of the
/// diff that was held. `Gone` when the task left meanwhile; `Go` when there is nothing to wait for.
pub fn wait_for_resolution_hold(c: &Ctx, head: &str) -> Gate {
    match c.d.store.hold(c.task.0).ok().flatten() {
        Some(h) if h.approved_by.is_none() && h.reasons.starts_with(RESOLUTION_HOLD) => {
            wait_for_owner(c, head, &h.reasons, &h.diff_hash, false)
        }
        _ => Gate::Go,
    }
}

/// Run by the landing job before the task joins the queue. `head` is the commit the landing
/// job resolved once; the diff, the hold and the pin all use it.
pub fn gate(c: &Ctx, head: &str) -> Gate {
    let Some(cfg) = c.project.self_cfg.clone() else {
        // Any other project: only the minimal set waits for the owner, with no weakening scan
        // and no limits (task 2396). `protect_minimal = false` keeps the old "no guard".
        if !c.project.protect_minimal {
            return Gate::Go;
        }
        // A submitted branch keeps its own gate (decision 2019 as amended).
        if crate::submit::is_submitted(&c.d, c.task.0) {
            return Gate::Go;
        }
        return gate_with(c, minimal_cfg(), head, protect::ProtectSet::Minimal);
    };
    gate_with(c, cfg, head, protect::ProtectSet::Full)
}

/// The settings a project without `[self]` is judged under: holds for the owner, no extra globs.
fn minimal_cfg() -> SelfCfg {
    SelfCfg {
        protect: vec![],
        max_open: 0,
        per_week: 0,
        max_steps: 0,
        period_h: 0,
        cooldown_h: 0,
        holds: crate::config::Holds::Owner,
        review: crate::config::ReviewBy::Owner,
        review_model: None,
    }
}

/// The gate for a branch handed over with `mason task submit` (task 2202), run before its test
/// step in any project, `[self]` or not. It follows the project's `[self] holds`, and a project
/// without a `[self]` section judges as under `holds = "review"`: a protected-only
/// change goes on to its tests without a wait, and a weakening one goes back. Only under
/// `holds = "owner"` does a protected path (`.github/workflows/**` and the rest of
/// [`protect::PROTECTED`], plus the project's `[self] protect` globs) wait for the owner.
/// A hold approved by "review" never lets the branch's own workflows run in its checks
/// ([`crate::submit::workflows_from_branch`]): that still takes a person's approval (decision 2019).
pub fn gate_submitted(c: &Ctx, head: &str) -> Gate {
    // Unchanged by task 2396: the owner amended decision 2019 so that a project without `[self]`
    // judges a submitted branch as `holds = "review"` with the full list.
    let cfg = c.project.self_cfg.clone().unwrap_or(SelfCfg {
        holds: crate::config::Holds::Review,
        ..minimal_cfg()
    });
    gate_with(c, cfg, head, protect::ProtectSet::Full)
}

fn gate_with(c: &Ctx, cfg: SelfCfg, head: &str, set: protect::ProtectSet) -> Gate {
    let d = &c.d;
    let owner_decides = cfg.holds == crate::config::Holds::Owner;
    let ch = match change_of(&c.project, head) {
        Ok(x) => x,
        Err(e) => {
            // If it cannot be read it cannot be vouched for: it waits for the owner whatever
            // `holds` says. The hold key names the state, so an approval covers this one only
            // (never the bare constant, which would cover every later unreadable state).
            let key = if head.is_empty() {
                format!("unreadable:{}:{}", c.branch, now_ms())
            } else {
                format!("unreadable:{head}")
            };
            return wait_for_owner(
                c,
                head,
                &format!("its change could not be read ({e})"),
                &key,
                false,
            );
        }
    };
    let found = protect::inspect_changed_in(set, &ch.files, &ch.diff, &cfg.protect);
    if found.clean() {
        let _ = d.store.clear_hold(c.task.0);
        return Gate::Go;
    }
    let cmd = format!("git -C {} diff {}", c.project.path.display(), ch.range);
    let mut why = found.short(&cmd);
    // A change to a prompt links the latest eval of its head, if there is one (task 1139).
    let paths: Vec<String> = ch.files.iter().map(|f| f.path.clone()).collect();
    if let Some(note) = crate::prompts_eval::approval_note(&d.cfg.data_dir, &paths, head) {
        why = format!("{why}; {note}");
    }
    // An approval for protected changes only follows the protected hunks, so a rebase or a review
    // round on other files keeps it (#2495). A weakening finding stays an exact-diff approval.
    let hash = if owner_decides && found.weakening.is_empty() {
        let paths: Vec<String> = found.protected.iter().map(|(p, _)| p.clone()).collect();
        protect::protected_diff_hash(&ch.diff, &paths)
    } else {
        protect::diff_hash(&ch.diff)
    };
    // An approval of the protected hunks alone (#2495) is for those hunks, wherever the branch
    // now stands: it follows a rebase to the head this gate judged. Any other hold is for one
    // head and one diff.
    if hash.starts_with("p:") {
        let _ = d.store.rebind_hold_head(c.task.0, &hash, head);
    }
    if owner_decides {
        // An approval that no longer matches says what moved, instead of asking cold.
        if let Ok(Some(old)) = d.store.hold(c.task.0) {
            if old.approved_by.is_some() && old.diff_hash != hash {
                why = format!(
                    "the change moved since your approval (was {}): {why}",
                    old.diff_hash.chars().take(14).collect::<String>()
                );
            }
        }
        // The owner's "approve protected file changes" covers a protected-only change; it never
        // covers a weakening finding (those keep the exact-diff approval or the waiver).
        let coverable = found.weakening.is_empty();
        if coverable {
            if let Ok(Some(by)) = d.store.protected_approval(c.task.0) {
                if d.store
                    .put_hold(c.task.0, head, &hash, &why, now_ms())
                    .is_ok()
                {
                    let _ = d
                        .store
                        .approve_hold(c.task.0, &format!("{by} (in advance)"), now_ms());
                }
                return Gate::Go;
            }
            expire_standing_approvals(d, now_ms());
            if let Some(by) = standing_by(d, c.project_id, now_ms()) {
                if d.store
                    .put_hold(c.task.0, head, &hash, &why, now_ms())
                    .is_ok()
                {
                    let _ = d
                        .store
                        .approve_hold(c.task.0, &standing_label(&by), now_ms());
                }
                return Gate::Go;
            }
        }
        if cfg.review == crate::config::ReviewBy::Agent {
            return agent_review(c, &cfg, &ch, &found, head, &hash, &why, coverable);
        }
        return wait_for_owner(c, head, &why, &hash, coverable);
    }
    let covered = !found.weakening.is_empty()
        && (waiver_covers_at(d, c.task, head, &hash)
            || waiver_covers_findings(d, c.task, &found.weakening));
    if !found.weakening.is_empty() && !covered {
        let list: Vec<String> = found
            .weakening
            .iter()
            .map(|f| match f.line {
                Some(l) => format!("{} at {}:{l} ({})", f.kind, f.file, f.detail),
                None => format!("{} in {} ({})", f.kind, f.file, f.detail),
            })
            .collect();
        let _ = d.store.clear_hold(c.task.0);
        return Gate::SentBack {
            reason: format!("the change weakens a check: {}", list.join("; ")),
            feedback: format!(
                "The change weakens a check, which MASON does not land: {}.\n\nRestore each check, or \
                 reach the same goal without weakening it. If a check was wrong, replace it with one \
                 that is at least as strict and say why in the stage note. Do not skip, loosen or \
                 remove a test, limit or gate to make something pass.",
                list.join("; ")
            ),
        };
    }
    // Only protected files were touched and nothing was weakened: its tests and review have
    // passed, so it lands. The record keeps what it touched (`mason self`), as approved by
    // the review rather than by a person.
    let why = if covered {
        waiver_reasons(&why, &found.weakening)
    } else {
        why
    };
    if d.store
        .put_hold(c.task.0, head, &hash, &why, now_ms())
        .is_ok()
    {
        let _ = d
            .store
            .approve_hold(c.task.0, crate::submit::REVIEWED, now_ms());
    }
    Gate::Go
}

/// The strong reviewing model judges a protected change before the owner is asked (#2939).
/// `approve` records the approval as `reviewer:<model>` (a weakening finding it accepted is
/// recorded as a waiver, as the owner's is); `object`, `unsure`, a failed reviewer and a change to
/// the reviewer's own files ask the owner, with the reviewer's words on the card.
#[allow(clippy::too_many_arguments)]
fn agent_review(
    c: &Ctx,
    cfg: &SelfCfg,
    ch: &Change,
    found: &protect::Inspection,
    head: &str,
    hash: &str,
    why: &str,
    coverable: bool,
) -> Gate {
    let d = &c.d;
    // Approved already for this diff (a restart, or a retry): nothing to judge again.
    if let Ok(Some(h)) = d.store.hold(c.task.0) {
        if h.approved_by.is_some() && h.diff_hash == hash && h.head == head {
            return Gate::Go;
        }
    }
    let own = crate::trustreview::own_files(&ch.files, &ch.diff);
    let input = crate::trustreview::Input {
        found,
        files: &ch.files,
        diff: &ch.diff,
        head,
        hash,
        own: &own,
    };
    match crate::trustreview::review(c, &input, cfg.review_model.as_deref()) {
        Ok(r) => {
            crate::attention::intervene(
                d,
                "trust_review",
                Some(c.task),
                &format!("{}{}", crate::submit::REVIEWER_PREFIX, r.model),
                &format!("{}: {}", r.verdict.name(), r.summary),
                &crate::trustreview::record_json(&r, hash),
            );
            if r.verdict == crate::trustreview::Verdict::Approve && own.is_empty() {
                let mut reasons = format!(
                    "{why}\nreviewer {} approved: {}",
                    r.model,
                    r.summary.replace('\n', " ")
                );
                if !found.weakening.is_empty() {
                    reasons = waiver_reasons(&reasons, &found.weakening);
                }
                if d.store
                    .put_hold(c.task.0, head, hash, &reasons, now_ms())
                    .is_ok()
                {
                    let _ = d.store.approve_hold(
                        c.task.0,
                        &format!("{}{}", crate::submit::REVIEWER_PREFIX, r.model),
                        now_ms(),
                    );
                }
                return Gate::Go;
            }
            let note = crate::trustreview::owner_note(&r, &own);
            wait_for_owner(c, head, &format!("{why}; {note}"), hash, coverable)
        }
        Err(e) => {
            crate::attention::intervene(
                d,
                "trust_review",
                Some(c.task),
                crate::submit::REVIEWER_PREFIX,
                &format!("failed: {e}"),
                &crate::trustreview::failed_json(&e, hash),
            );
            let note = crate::trustreview::failed_note(&e);
            wait_for_owner(c, head, &format!("{why}; {note}"), hash, coverable)
        }
    }
}

/// `flag_releases`: the owner's per-task "approve protected file changes" ends this wait when
/// turned on (false for an unreadable change or one with a weakening finding).
pub(crate) fn wait_for_owner(
    c: &Ctx,
    head: &str,
    why: &str,
    hash: &str,
    flag_releases: bool,
) -> Gate {
    let d = &c.d;
    let hold = match d.store.put_hold(c.task.0, head, hash, why, now_ms()) {
        Ok(h) => h,
        Err(_) => return Gate::Gone,
    };
    if hold.approved_by.is_some() {
        return Gate::Go; // approved before (a restart, or a retry of the same diff)
    }
    let short = mason_core::full_test::short(head);
    let early = c.step.kind == mason_definition::StepType::Test;
    let before = if early { " before its tests" } else { "" };
    let on = format!("waiting for your approval of {short}{before}: {why}");
    let key = format!("self-hold:{}", c.task.0);
    let what = if c.project.self_cfg.is_some() {
        "changes MASON's own rules".to_string()
    } else {
        format!(
            "changes {}'s pipeline files (`.mason/**` or `.github/workflows/**`)",
            c.project.id
        )
    };
    d.landing().raise(
        c.project_id,
        &key,
        "needs_you",
        &format!("Task #{} {} and waits for your approval of {short}{before}: {why}. Approve with `mason task approve {}`, or turn on `mason task approve-protected {}` for a protected-only change, or `mason approve-protected-always --project {} --for 4h` for every one in the project.", c.task.0, what, c.task.0, c.task.0, c.project.id),
    );
    d.poke();
    let waited = c.emit(EventKind::WaitStarted {
        task: c.task,
        on,
        class: Some("approval".into()),
    });
    let result = loop {
        if d.wait_for_shutdown(Duration::from_millis(300))
            || !matches!(d.world(), Ok(w) if w.open_run(c.task) == Some(c.run))
        {
            break Gate::Gone;
        }
        if d.store
            .hold(c.task.0)
            .ok()
            .flatten()
            .is_some_and(|h| h.approved_by.is_some() && h.diff_hash == hash && h.head == head)
        {
            break Gate::Go;
        }
        if flag_releases {
            if let Ok(Some(by)) = d.store.protected_approval(c.task.0) {
                let _ = d
                    .store
                    .approve_hold(c.task.0, &format!("{by} (in advance)"), now_ms());
                break Gate::Go;
            }
            if let Some(by) = standing_by(d, c.project_id, now_ms()) {
                let _ = d
                    .store
                    .approve_hold(c.task.0, &standing_label(&by), now_ms());
                break Gate::Go;
            }
        }
    };
    d.landing().clear(c.project_id, &key);
    if waited && matches!(result, Gate::Go) {
        c.emit(EventKind::WaitEnded { task: c.task });
    }
    d.poke();
    result
}

/// The owner approves a held self-change. Only the owner's identity counts, as
/// for an answer; the approval is for the diff that was held.
pub fn approve(d: &Arc<Daemon>, task: TaskId, who: &str) -> Result<bool, (u16, String)> {
    let Some(hold) = d.store.hold(task.0).map_err(|e| (500, e.to_string()))? else {
        return Ok(false); // not a held task: the ordinary approve applies
    };
    if hold.approved_by.is_some() {
        return Err((
            409,
            format!(
                "task #{} was already approved by {}",
                task.0,
                hold.approved_by.unwrap_or_default()
            ),
        ));
    }
    if !crate::attention::is_owner(d, who) {
        crate::attention::intervene(
            d,
            "refused_answer",
            Some(task),
            who,
            "not the owner's identity",
            "",
        );
        return Err((403, format!("{who:?} is not the owner's identity; only the owner can approve a change to MASON's own rules")));
    }
    // The approval is for the commit the hold names: if the branch has moved since the owner
    // looked, the task is gated again at its new head and the owner looks again.
    if !hold.head.is_empty() {
        let now = d
            .world()
            .ok()
            .and_then(|w| w.tasks.get(&task).map(|t| t.project))
            .and_then(|pid| d.project(pid))
            .and_then(|p| git::rev_parse(&p.path, &p.branch(task.0)).ok());
        if now.as_deref() != Some(hold.head.as_str()) {
            return Err((
                409,
                format!(
                    "the branch moved since you looked (the hold is for {}): re-check",
                    mason_core::full_test::short(&hold.head)
                ),
            ));
        }
    }
    d.store
        .approve_hold(task.0, who, now_ms())
        .map_err(|e| (500, e.to_string()))?;
    crate::attention::intervene(d, "self_approve", Some(task), who, &hold.reasons, "");
    d.landing().wake();
    d.poke();
    Ok(true)
}

// ---- limits ---------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// Tasks doing or about to do work: running, queued and claimable, paused, or waiting
    /// on the owner. Held (blocked) and proposed tasks are not counted.
    pub open: u32,
    /// Tasks held behind unlanded blockers: admitted, but not counted in `open` yet.
    pub held: u32,
    pub week: u32,
    pub steps: u32,
    pub cooldown_until_ms: Option<u64>,
}

const WEEK_MS: u64 = 7 * 24 * 3600 * 1000;

/// What the week's filings come to: `status.week` counts only the work MASON started for
/// itself; `yours` is what the owner filed, or cancelled before it spent anything.
/// `status.open` and `status.steps` also count only that work; `yours_open` is how many
/// of the owner's own tasks are open, shown but never limited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Usage {
    pub status: Status,
    pub yours: u32,
    pub yours_open: u32,
    /// Agent steps of owner-filed tasks in the period: shown, never counted against `max_steps`.
    pub yours_steps: u32,
}

/// Did the owner file this task? The one definition, shared by `count` (per_week) and
/// `count_steps` (max_steps); decision 0022 and 0030.
pub fn is_owner_filed(t: &Task) -> bool {
    t.trust == TrustSource::Owner
}

/// Agent steps started within `period_ms` as `(counted, yours)`: a step counts unless its
/// task was filed by the owner.
pub fn count_steps<'a>(
    runs: impl Iterator<Item = (&'a Task, u64)>,
    now: u64,
    period_ms: u64,
) -> (u32, u32) {
    let (mut counted, mut yours) = (0, 0);
    for (t, _) in runs.filter(|(_, st)| now.saturating_sub(*st) <= period_ms) {
        if is_owner_filed(t) {
            yours += 1;
        } else {
            counted += 1;
        }
    }
    (counted, yours)
}

/// The week's filings as `(counted, not_counted)`. A task counts unless the owner filed it,
/// or it was cancelled before any agent step started (it spent nothing).
pub fn count<'a>(tasks: impl Iterator<Item = &'a Task>, now: u64) -> (u32, u32) {
    let (mut counted, mut yours) = (0, 0);
    for t in tasks.filter(|t| now.saturating_sub(t.enqueued_at.0) <= WEEK_MS) {
        let unstarted = t.state == State::Canceled && t.attempts.is_empty();
        if is_owner_filed(t) || unstarted {
            yours += 1;
        } else {
            counted += 1;
        }
    }
    (counted, yours)
}

/// `(open, held)` for tasks of one project. `open` is every task whose activity is neither
/// idle (proposed, landed, failed, canceled) nor held (blocked by unlanded tasks); `held` is
/// the held ones. Decision 0032.
pub fn open_counts<'a>(tasks: impl Iterator<Item = &'a Task>) -> (u32, u32) {
    let (mut open, mut held) = (0, 0);
    for t in tasks {
        match t.activity {
            Activity::Idle => {}
            Activity::Held(_) => held += 1,
            _ => open += 1,
        }
    }
    (open, held)
}

pub fn status(d: &Daemon, pid: ProjectId, cfg: &SelfCfg, now: u64) -> Status {
    usage(d, pid, cfg, now).status
}

pub fn usage(d: &Daemon, pid: ProjectId, cfg: &SelfCfg, now: u64) -> Usage {
    let w = d.world().ok();
    let (mut open, mut held, mut yours_open, mut week, mut yours, mut steps, mut yours_steps) =
        (0, 0, 0, 0, 0, 0, 0);
    if let Some(w) = &w {
        let mine = |t: &&Task| t.project == pid;
        (open, held) = open_counts(
            w.tasks
                .values()
                .filter(mine)
                .filter(|t| t.trust != TrustSource::Owner),
        );
        yours_open = open_counts(
            w.tasks
                .values()
                .filter(mine)
                .filter(|t| t.trust == TrustSource::Owner),
        )
        .0;
        (week, yours) = count(w.tasks.values().filter(|t| t.project == pid), now);
        let period = cfg.period_h * 3600 * 1000;
        (steps, yours_steps) = count_steps(
            w.step_runs
                .values()
                .filter(|r| matches!(r.step, State::Exploring | State::Developing | State::Review))
                .filter_map(|r| {
                    let t = w.tasks.get(&r.task)?;
                    (t.project == pid).then_some((t, r.started_at.0))
                }),
            now,
            period,
        );
    }
    let cooldown_until_ms = Runtimes::new(&d.cfg.data_dir)
        .rollback()
        .map(|(at, ..)| at + cfg.cooldown_h * 3600 * 1000)
        .filter(|until| *until > now);
    Usage {
        status: Status {
            open,
            held,
            week,
            steps,
            cooldown_until_ms,
        },
        yours,
        yours_open,
        yours_steps,
    }
}

/// May a task be filed in this project now? Not for MASON's own repository past a cap
/// or during a cooldown. (Other projects have no such limits.) Strict: the weekly cap
/// applies whoever files; see `check_filing_as`.
pub fn check_filing(d: &Daemon, pid: ProjectId) -> Result<(), String> {
    let Some(p) = d.project(pid) else {
        return Ok(());
    };
    let Some(cfg) = &p.self_cfg else {
        return Ok(());
    };
    check(&status(d, pid, cfg, now_ms()), cfg)
}

/// As `check_filing`, for a task of this trust: the owner's own filings are held to no
/// count at all (open, weekly or steps): those caps bound the work MASON starts for
/// itself. Only the cooldown after a rollback still stops them.
pub fn check_filing_as(d: &Daemon, pid: ProjectId, trust: TrustSource) -> Result<(), String> {
    let Some(p) = d.project(pid) else {
        return Ok(());
    };
    let Some(cfg) = &p.self_cfg else {
        return Ok(());
    };
    let u = usage(d, pid, cfg, now_ms());
    check_as(&u.status, u.yours, cfg, trust)
}

/// A filing by the health session: held to the rollback cooldown, `max_open` and `max_steps`
/// as an agent's is, but the week's count is left out (the health session has its own limit,
/// `[health] health_proposals_per_week`; s1175).
pub fn check_filing_health(d: &Daemon, pid: ProjectId) -> Result<(), String> {
    let Some(p) = d.project(pid) else {
        return Ok(());
    };
    let Some(cfg) = &p.self_cfg else {
        return Ok(());
    };
    let mut u = usage(d, pid, cfg, now_ms());
    u.status.week = 0;
    check_as(&u.status, u.yours, cfg, TrustSource::OwnerAgent)
}

/// A *proposed* filing (a task waiting for the owner's approval) spends nothing, so it is
/// not held to `max_open`, `per_week` or `max_steps`; only the rollback cooldown still
/// refuses it. Decision 0046.
pub fn check_filing_proposal(d: &Daemon, pid: ProjectId) -> Result<(), String> {
    let Some(p) = d.project(pid) else {
        return Ok(());
    };
    let Some(cfg) = &p.self_cfg else {
        return Ok(());
    };
    let s = status(d, pid, cfg, now_ms());
    check_proposal(&s)
}

pub fn check_proposal(s: &Status) -> Result<(), String> {
    if let Some(until) = s.cooldown_until_ms {
        let hours = until.saturating_sub(now_ms()).div_ceil(3_600_000);
        return Err(format!("self-tasks are cooling down after a rollback, for about {hours} more hour(s); look at the proposal it filed"));
    }
    Ok(())
}

pub fn check(s: &Status, cfg: &SelfCfg) -> Result<(), String> {
    check_as(s, 0, cfg, TrustSource::OwnerAgent)
}

pub fn check_as(s: &Status, yours: u32, cfg: &SelfCfg, trust: TrustSource) -> Result<(), String> {
    if let Some(until) = s.cooldown_until_ms {
        let hours = until.saturating_sub(now_ms()).div_ceil(3_600_000);
        return Err(format!("self-tasks are cooling down after a rollback, for about {hours} more hour(s); look at the proposal it filed"));
    }
    if trust != TrustSource::Owner && s.open >= cfg.max_open {
        return Err(format!(
            "{} self-tasks are open and the limit is {}: let some land first (counted: running, queued, paused or waiting for you; {} held behind others and proposed tasks are not counted)",
            s.open, cfg.max_open, s.held
        ));
    }
    if trust != TrustSource::Owner && s.week >= cfg.per_week {
        return Err(format!(
            "{} self-tasks were filed this week and the limit is {}: {} of the {} are agent or outside tasks, which count; {} of yours do not",
            s.week,
            cfg.per_week,
            s.week,
            s.week + yours,
            yours
        ));
    }
    if trust != TrustSource::Owner && s.steps >= cfg.max_steps {
        return Err(format!(
            "self-tasks have started {} agent steps in the last {} hours and the limit is {}: only agent and outside tasks' steps count, the owner's own are not counted",
            s.steps, cfg.period_h, cfg.max_steps
        ));
    }
    Ok(())
}

/// At start: if the last rollback has not been looked into, file one proposal in each
/// of MASON's own projects, waiting for the owner, with what is known.
pub fn on_start(d: &Arc<Daemon>) {
    let rt = Runtimes::new(&d.cfg.data_dir);
    let Some((at, from, to, filed)) = rt.rollback() else {
        return;
    };
    if filed {
        return;
    }
    let boots: Vec<String> = Boots::new(&rt)
        .all()
        .into_iter()
        .filter(|b| b.sha == from)
        .rev()
        .take(8)
        .map(|b| format!("{} {} {}", b.at_ms, &b.sha[..b.sha.len().min(12)], b.event))
        .collect();
    let mut any = false;
    for (pid, p) in &d.projects() {
        if !is_self(p) {
            continue;
        }
        any = true;
        let _ = d.emit(EventKind::TaskFiled {
            project: *pid,
            title: format!("Investigate the rollback from {}", &from[..from.len().min(12)]),
            body: format!(
                "The update to {from} crashed three times in five minutes and the daemon rolled back to {to} (at {at} ms).\\n\\nStarts of that build, newest first:\\n{}\\n\\nFind out why it crashed and fix it. Self-tasks are on hold until the cooldown ends.",
                boots.join("\\n")
            ),
            priority: Priority::High,
            trust: TrustSource::Owner,
            explored: false,
            proposed: true,
            blockers: vec![],
            not_before: None,
        });
    }
    if any {
        rt.mark_rollback_filed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> SelfCfg {
        SelfCfg {
            protect: vec![],
            max_open: 3,
            per_week: 10,
            max_steps: 40,
            period_h: 24,
            cooldown_h: 24,
            holds: crate::config::Holds::Review,
            review: crate::config::ReviewBy::Agent,
            review_model: None,
        }
    }

    fn st(open: u32, week: u32, steps: u32, cooldown: Option<u64>) -> Status {
        Status {
            open,
            held: 0,
            week,
            steps,
            cooldown_until_ms: cooldown,
        }
    }

    #[test]
    fn each_limit_refuses_with_its_number_and_its_limit() {
        let c = cfg();
        assert!(check(&st(2, 9, 39, None), &c).is_ok());
        let e = check(&st(3, 0, 0, None), &c).unwrap_err();
        assert!(
            e.contains("3 self-tasks are open") && e.contains("limit is 3"),
            "{e}"
        );
        let e = check(&st(0, 10, 0, None), &c).unwrap_err();
        assert!(
            e.contains("10 self-tasks were filed this week") && e.contains("limit is 10"),
            "{e}"
        );
        let e = check(&st(0, 0, 40, None), &c).unwrap_err();
        assert!(
            e.contains("40 agent steps in the last 24 hours") && e.contains("limit is 40"),
            "{e}"
        );
    }

    fn with_activity(a: Activity, state: State) -> Task {
        let mut t = task(TrustSource::OwnerAgent, state, false, 0);
        t.activity = a;
        t
    }

    #[test]
    fn running_and_queued_count_held_and_proposed_do_not() {
        let blockers: std::collections::BTreeSet<TaskId> = [TaskId(9)].into();
        let ts = [
            with_activity(Activity::Running, State::Developing),
            with_activity(Activity::Waiting(WaitReason::Slot), State::Queued),
            with_activity(Activity::Paused, State::Queued),
            with_activity(Activity::Held(blockers.clone()), State::Queued),
            with_activity(Activity::Held(blockers.clone()), State::Queued),
            with_activity(Activity::Idle, State::Proposed),
            with_activity(Activity::Idle, State::Landed),
        ];
        assert_eq!(open_counts(ts.iter()), (3, 2));
        // Released: the same task, no longer held, counts once.
        let mut released = ts[3].clone();
        released.activity = Activity::Waiting(WaitReason::Slot);
        let after = [ts[0].clone(), ts[1].clone(), released];
        assert_eq!(open_counts(after.iter()), (3, 0));
    }

    #[test]
    fn ten_held_do_not_block_filing_but_three_counted_do() {
        let c = cfg();
        let blockers: std::collections::BTreeSet<TaskId> = [TaskId(9)].into();
        let mut ts: Vec<Task> = (0..10)
            .map(|_| with_activity(Activity::Held(blockers.clone()), State::Queued))
            .collect();
        ts.push(with_activity(Activity::Running, State::Developing));
        let (open, held) = open_counts(ts.iter());
        assert_eq!((open, held), (1, 10));
        let s = Status {
            open,
            held,
            ..st(0, 0, 0, None)
        };
        assert!(check(&s, &c).is_ok());
        let s = Status {
            open: 3,
            held: 10,
            ..st(0, 0, 0, None)
        };
        let e = check(&s, &c).unwrap_err();
        assert!(
            e.contains("3 self-tasks are open")
                && e.contains("limit is 3")
                && e.contains("10 held behind others")
                && e.contains("not counted"),
            "{e}"
        );
    }

    #[test]
    fn a_cooldown_comes_first_and_says_how_long() {
        let until = now_ms() + 5 * 3_600_000 - 1000;
        let e = check(&st(99, 99, 99, Some(until)), &cfg()).unwrap_err();
        assert!(
            e.contains("cooling down after a rollback") && e.contains("5 more hour"),
            "{e}"
        );
    }

    pub(super) fn task(trust: TrustSource, state: State, started: bool, at: u64) -> Task {
        let mut t = Task {
            approved_text: None,
            id: TaskId(0),
            project: ProjectId(0),
            title: String::new(),
            body: String::new(),
            priority: Priority::Normal,
            trust,
            enqueued_at: Timestamp(at),
            state_entered_at: Timestamp(at),
            state,
            activity: Activity::Idle,
            landed: None,
            explored: false,
            blockers: Default::default(),
            needed: Default::default(),
            not_before: None,
            paused: false,
            failures: 0,
            attempts: Default::default(),
            decision: None,
            cancel_keeps_branch: true,
            failure: None,
            failure_class: None,
            failure_cause: None,
            def: String::new(),
            step: String::new(),
            step_attempts: Default::default(),
            route: None,
            explore_returns: 0,
            approved: false,
            force_explore: false,
            refine: None,
            split_into: vec![],
            started_at: None,
            state_log: vec![],
        };
        if started {
            t.attempts.insert(State::Developing, 1);
        }
        t
    }

    #[test]
    fn only_work_masons_starts_for_itself_counts() {
        let now = 10 * WEEK_MS;
        let ts = [
            task(TrustSource::Owner, State::Queued, false, now),
            task(TrustSource::Owner, State::Landed, true, now),
            task(TrustSource::OwnerAgent, State::Queued, false, now),
            task(TrustSource::Outside, State::Queued, false, now),
            task(TrustSource::Outside, State::Canceled, false, now),
            task(TrustSource::OwnerAgent, State::Canceled, true, now),
            task(
                TrustSource::OwnerAgent,
                State::Queued,
                false,
                now - WEEK_MS - 1,
            ),
        ];
        assert_eq!(count(ts.iter(), now), (3, 3));
    }

    #[test]
    fn steps_count_only_agent_and_outside_work() {
        let now = 10_000_000_000;
        let o = task(TrustSource::Owner, State::Developing, true, now);
        let a = task(TrustSource::OwnerAgent, State::Developing, true, now);
        let x = task(TrustSource::Outside, State::Developing, true, now);
        let period = 24 * 3600 * 1000;
        let runs = vec![
            (&o, now),
            (&o, now),
            (&a, now),
            (&x, now),
            (&a, now - period - 1), // outside the period
        ];
        assert_eq!(count_steps(runs.into_iter(), now, period), (2, 2));
        let c = cfg();
        let s = st(0, 0, 40, None);
        assert!(check_as(&s, 0, &c, TrustSource::OwnerAgent).is_err());
        assert!(check_as(&s, 0, &c, TrustSource::Outside).is_err());
        assert!(check_as(&s, 0, &c, TrustSource::Owner).is_ok());
    }

    #[test]
    fn the_limit_refuses_at_ten_counted_but_not_the_owner() {
        let c = cfg();
        let now = 10 * WEEK_MS;
        let mut ts: Vec<Task> = (0..10)
            .map(|_| task(TrustSource::OwnerAgent, State::Queued, false, now))
            .collect();
        ts.extend((0..5).map(|_| task(TrustSource::Owner, State::Queued, false, now)));
        let (week, yours) = count(ts.iter(), now);
        assert_eq!((week, yours), (10, 5));
        let s = st(0, week, 0, None);
        let e = check_as(&s, yours, &c, TrustSource::OwnerAgent).unwrap_err();
        assert!(
            e.contains("10 self-tasks were filed this week")
                && e.contains("limit is 10")
                && e.contains("10 of the 15 are agent or outside tasks")
                && e.contains("5 of yours do not"),
            "{e}"
        );
        assert!(check_as(&s, yours, &c, TrustSource::Outside).is_err());
        assert!(check_as(&s, yours, &c, TrustSource::Owner).is_ok());
        // No count stops the owner; the same counts still stop everyone else.
        assert!(check_as(&st(99, 99, 99, None), 0, &c, TrustSource::Owner).is_ok());
        assert!(check_as(&st(3, 0, 0, None), 0, &c, TrustSource::OwnerAgent).is_err());
        assert!(check_as(&st(3, 0, 0, None), 0, &c, TrustSource::Outside).is_err());
        assert!(check_as(&st(0, 0, 40, None), 0, &c, TrustSource::OwnerAgent).is_err());
        assert!(check_as(&st(0, 0, 40, None), 0, &c, TrustSource::Outside).is_err());
        // A cooldown after a rollback is not a count: it stops the owner too.
        let until = now_ms() + 3_600_000;
        assert!(check_as(&st(0, 0, 0, Some(until)), 0, &c, TrustSource::Owner).is_err());
    }
}

#[cfg(test)]
mod nightly_hold_tests {
    use super::*;
    use mason_core::full_test::{RedJob, Tested};

    fn row(at: u64, verdict: &str) -> Tested {
        Tested {
            commit: "abcdef1234567".into(),
            trigger: "nightly".into(),
            started_ms: at,
            finished_ms: at + 1,
            verdict: verdict.into(),
            red: if verdict == "red" {
                vec![RedJob::default(); 2]
            } else {
                vec![]
            },
        }
    }
    fn task(p: Priority) -> Task {
        let mut t = super::tests::task(TrustSource::Owner, State::Queued, false, 0);
        t.priority = p;
        t
    }
    fn lift(exp: u64) -> Lift {
        Lift {
            project: 1,
            by: "o".into(),
            reason: "r".into(),
            at: 0,
            expires_at: exp,
        }
    }
    const NOW: u64 = 1_800_000_000_000;

    #[test]
    fn green_is_none() {
        let rows = [row(NOW - 10, "green")];
        assert_eq!(
            nightly_hold(&rows, &task(Priority::Normal), true, None, NOW),
            None
        );
    }
    #[test]
    fn red_holds_a_normal_task() {
        let rows = [row(NOW - 10, "red"), row(NOW - 20, "green")];
        let h = nightly_hold(&rows, &task(Priority::Normal), true, None, NOW).unwrap();
        assert!(
            h.contains("is red (2 red jobs); only urgent fixes start"),
            "{h}"
        );
        assert!(h.contains("abcdef1"), "{h}");
    }
    #[test]
    fn red_lets_an_urgent_fix_start() {
        let rows = [row(NOW - 10, "red")];
        assert_eq!(
            nightly_hold(&rows, &task(Priority::Urgent), true, None, NOW),
            None
        );
    }
    #[test]
    fn a_live_lift_admits() {
        let rows = [row(NOW - 10, "red")];
        let l = lift(NOW + 1);
        assert_eq!(
            nightly_hold(&rows, &task(Priority::Normal), true, Some(&l), NOW),
            None
        );
    }
    #[test]
    fn an_expired_lift_holds() {
        let rows = [row(NOW - 10, "red")];
        let l = lift(NOW);
        assert!(nightly_hold(&rows, &task(Priority::Normal), true, Some(&l), NOW).is_some());
    }
    #[test]
    fn one_cut_off_after_green_is_none() {
        let rows = [row(NOW - 10, "cut off"), row(NOW - 20, "green")];
        assert_eq!(
            nightly_hold(&rows, &task(Priority::Normal), true, None, NOW),
            None
        );
    }
    #[test]
    fn one_cut_off_after_red_stays_red() {
        let rows = [row(NOW - 10, "cut off"), row(NOW - 20, "red")];
        assert!(nightly_hold(&rows, &task(Priority::Normal), true, None, NOW).is_some());
    }
    #[test]
    fn two_cut_offs_hold() {
        let rows = [
            row(NOW - 10, "cut off"),
            row(NOW - 20, "cut off"),
            row(NOW - 30, "green"),
        ];
        let h = nightly_hold(&rows, &task(Priority::Normal), true, None, NOW).unwrap();
        assert!(h.contains("cut off twice running"), "{h}");
    }
    #[test]
    fn not_a_self_project_is_none() {
        let rows = [row(NOW - 10, "red")];
        assert_eq!(
            nightly_hold(&rows, &task(Priority::Normal), false, None, NOW),
            None
        );
    }
    #[test]
    fn a_red_row_of_any_trigger_holds() {
        let mut r = row(NOW - 10, "red");
        r.trigger = "manual".into();
        let h = nightly_hold(&[r], &task(Priority::Normal), true, None, NOW).unwrap();
        assert!(h.contains("manual full test"), "{h}");
    }
    #[test]
    fn a_green_non_nightly_row_newer_than_a_red_nightly_clears_it() {
        let mut g = row(NOW - 10, "green");
        g.trigger = "manual".into();
        let rows = [g, row(NOW - 20, "red")];
        assert_eq!(
            nightly_hold(&rows, &task(Priority::Normal), true, None, NOW),
            None
        );
    }
    #[test]
    fn a_red_non_nightly_row_newer_than_a_green_keeps_holding() {
        let mut r = row(NOW - 10, "red");
        r.trigger = "quiet".into();
        let rows = [r, row(NOW - 20, "green")];
        assert!(nightly_hold(&rows, &task(Priority::Normal), true, None, NOW).is_some());
    }
    #[test]
    fn a_cut_off_non_nightly_row_leaves_the_red_nightly_standing() {
        let mut c = row(NOW - 10, "cut off");
        c.trigger = "manual".into();
        let rows = [c, row(NOW - 20, "red")];
        assert!(nightly_hold(&rows, &task(Priority::Normal), true, None, NOW).is_some());
    }
    #[test]
    fn a_running_row_does_not_decide() {
        let mut r = row(NOW - 10, "green");
        r.finished_ms = 0;
        let rows = [r, row(NOW - 20, "red")];
        assert!(nightly_hold(&rows, &task(Priority::Normal), true, None, NOW).is_some());
    }
    #[test]
    fn dates_read_right() {
        assert_eq!(date_text(0), "1970-01-01");
        assert_eq!(date_text(1_796_947_200_000), "2026-12-11");
    }
}
