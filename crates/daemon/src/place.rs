// SPDX-License-Identifier: GPL-3.0-or-later

//! Where a suite or a check runs (#698): on this Mac or on GitHub Actions.
//!
//! One decision, [`decide`], from plain facts, so a table test can cover every row. The facts
//! come from [`facts_for`]: the global switch (`remote.toml`, read live on every call, so a
//! change needs no restart and no `project reload`), the task's own choice (#699, its `run_on` override), the project's `[remote_runs]` or `[placement]`, and the suite's `remote`, `runs_on`, environment and
//! `uses`. Moving a run changes no gate: the same command is judged by the same parser and
//! minimum.
//!
//! A project with no `[remote_runs]` but a `[placement] mode` (#1150) is **nodes only**: GitHub
//! is not one of its targets. In `remote` mode its runs never run here; with no node that has
//! room the placement is a [`Place::Node`] that waits for one ([`wait_nid`]).
//!
//! The switch lives in `<config>/remote.toml`:
//!
//! ```toml
//! default = "github"   # or "local"; a missing file means local
//! changed_by = "brian" # who made the last change
//! changed_at = 1763600000000
//! ```
//!
//! It is edited with `toml_edit` (comments and other keys survive) and each change is also
//! appended to `<config>/remote-changes.log`.

use crate::daemon::{now_ms, Daemon};
use mason_landing::git;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Instant;
use toml_edit::{value, DocumentMut};

/// The placement mode (#831): where runs go. Set for all of MASON (`remote.toml`), per project
/// (`[remote_runs] mode` or `[placement] mode`) and per task (`run_on`); the most specific level that is set wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Everything on this machine.
    Local,
    /// Everything on GitHub.
    Remote,
    /// Here until this machine is overloaded, then GitHub.
    FavorLocal,
    /// GitHub until it is overloaded, then here.
    FavorRemote,
}

impl Mode {
    pub const ALL: [Mode; 4] = [
        Mode::Local,
        Mode::Remote,
        Mode::FavorLocal,
        Mode::FavorRemote,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Mode::Local => "local",
            Mode::Remote => "remote",
            Mode::FavorLocal => "favor-local",
            Mode::FavorRemote => "favor-remote",
        }
    }

    /// The four names, and the old `github` (= `remote`).
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "local" => Some(Mode::Local),
            "remote" | "github" => Some(Mode::Remote),
            "favor-local" => Some(Mode::FavorLocal),
            "favor-remote" => Some(Mode::FavorRemote),
            _ => None,
        }
    }
}

/// Where a decision came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Task,
    Project,
    Global,
    Suite,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Task => "task",
            Source::Project => "project",
            Source::Global => "global switch",
            Source::Suite => "suite rule",
        }
    }

    /// The level's name in JSON: `task`, `project`, `global`, `suite`.
    pub fn key(self) -> &'static str {
        match self {
            Source::Task => "task",
            Source::Project => "project",
            Source::Global => "global",
            Source::Suite => "suite",
        }
    }
}

/// Everything the decision reads.
#[derive(Clone, Debug)]
pub struct Facts {
    /// The task's own mode (its `run_on` override); `None` for a task that has none and for a run
    /// no task owns.
    pub task: Option<Mode>,
    /// The project's own mode ([`project_mode`]); `None`: it follows global (with
    /// `[remote_runs]`) or always runs here (without).
    pub project: Option<Mode>,
    pub global: Mode,
    /// The project's `[remote_runs] runs_on`; `None` when the project has no `[remote_runs]`.
    pub project_runs_on: Option<String>,
    /// The project's `[remote_runs] overflow`; see [`Facts::overflow_off`].
    pub overflow: bool,
    /// `remote = false` on the suite keeps it here.
    pub suite_remote: bool,
    /// `github = false` on the suite rules GitHub out: a node or this machine only (#1993).
    pub suite_github: bool,
    /// `github_only = true` on the suite: GitHub under every mode, never here or on a node.
    pub suite_github_only: bool,
    pub suite_runs_on: Option<String>,
    /// Its environment leases a device, simulator or emulator.
    pub device: bool,
    /// It uses `exclusive`.
    pub exclusive: bool,
    /// The project's remote setup check (#703) failed: why.
    pub setup_failed: Option<String>,
    /// What `favor-local` weighs (#832); `None` reads as "this machine has room".
    pub spill: Option<Spill>,
    /// What `favor-remote` weighs (#833); `None` reads as "GitHub had room".
    pub remote_spill: Option<RemoteSpill>,
    /// The nodes that could take this run now, already filtered (accepting, the toolchains it
    /// needs, a free unit). Empty: no node is in play, and the decision is exactly what it was
    /// before nodes existed.
    pub nodes: Vec<NodeRoom>,
    /// `[nodes] prefer = "github"`: GitHub is tried before a node.
    pub prefer_github: bool,
    /// What a `build` or `unit` check weighs (#1677); `None` for every other run.
    pub warm: Option<Warm>,
    /// `[nodes] coordinator_only`: this Mac only coordinates, so it is never a target. See
    /// [`decide`].
    pub coordinator_only: bool,
    /// Why a node with room was left out of `nodes` (its run times against GitHub's, or limit
    /// hits, #2029): said in the `where` line when the run goes to GitHub instead.
    pub slow_notes: Vec<String>,
    /// The task's diff touches `.github/workflows/**` and the owner has not approved the edit:
    /// a GitHub run would overlay the base's workflows, so a check of the edited workflow would
    /// read the old copy. Such a run goes to a node (whose tree is the task's own) or waits.
    pub workflow_edit_unapproved: bool,
    /// The task whose run this is, for the command that approves its workflow edit.
    pub task_id: Option<u64>,
    /// With an unapproved workflow edit and a suite that names an OS: no node, busy or free,
    /// could take this run, so it waits for the approval and not for a node.
    pub no_node_fits: bool,
    /// The OS of the machine a run kept here would use: [`crate::nodes::host_os`] in the daemon.
    /// A Windows or Linux suite never runs on a machine of another OS. A field, not a call, so
    /// the decision is the same whatever machine runs the tests.
    pub host_os: crate::nodes::Os,
}

/// What a `build` or `unit` check weighs when it is placed: the host of the task's last check
/// and this machine's load. Those checks go to a host with a warm build before GitHub.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Warm {
    /// The node that ran the task's last such check.
    pub last_nid: Option<String>,
    /// This machine's load for the slots the check needs.
    pub local: LocalLoad,
}

/// The `build` or `unit` check's place, or `None` to decide as for any run: the node that ran the
/// task's last check if it has room, then the best node with room, then this machine when it has
/// room (no hold for heat or CPU, a free slot), and only then (`None`) GitHub's turn. Not under
/// `remote` (where the run goes off this machine), `local` (always here), a nodes-only project, or
/// a suite that must stay here. Pure.
pub fn warm_place(f: &Facts) -> Option<Place> {
    let w = f.warm.as_ref()?;
    let (mode, from) = f.effective();
    if mode == Mode::Remote
        || mode == Mode::Local
        || (f.project_runs_on.is_none() && f.project.is_some())
        || shared_stay(f).is_some()
        || f.suite_github_only
    {
        return None;
    }
    let node = |n: &NodeRoom, why: String| Place::Node {
        nid: n.nid.clone(),
        name: n.name.clone(),
        from,
        why,
    };
    if let Some(n) = w
        .last_nid
        .as_ref()
        .and_then(|l| f.nodes.iter().find(|n| &n.nid == l))
    {
        return Some(node(
            n,
            format!("warm build: node {} ran its last check", n.name),
        ));
    }
    if let Some(n) = best_node(&f.nodes) {
        return Some(node(
            n,
            format!("build/unit check: node {} had room", n.name),
        ));
    }
    // This Mac is never a target when it only coordinates (#3155).
    if f.coordinator_only {
        return None;
    }
    w.local.no_room(false).is_none().then(|| Place::Local {
        why: "build/unit check: this machine had room".into(),
        from,
    })
}

/// A node with room for a run (the multi-machine plan, §3.9).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeRoom {
    pub nid: String,
    pub name: String,
    /// Units free for this coordinator's runs.
    pub free: u32,
    /// The node holds a slot checkout of this project already, so its build is warm.
    pub warm: bool,
    pub die_c: Option<f32>,
    /// The OS the node reports (a node that reports none is a Mac).
    pub os: crate::nodes::Os,
}

/// The best of the nodes with room: a warm one first, then the most free units, then the cooler
/// die, then the name, so the same facts always give the same node. Pure.
pub fn best_node(rooms: &[NodeRoom]) -> Option<&NodeRoom> {
    rooms.iter().min_by(|a, b| {
        b.warm
            .cmp(&a.warm)
            .then(b.free.cmp(&a.free))
            .then(
                a.die_c
                    .unwrap_or(f32::MAX)
                    .partial_cmp(&b.die_c.unwrap_or(f32::MAX))
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(a.name.cmp(&b.name))
    })
}

/// A reading of this machine's load, built from the scheduler's state (#832). Only the slots a
/// run needs are in `free`, `waiting` and `oldest_wait_ms`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalLoad {
    /// An active hold ("held for heat (die 99 °C)", "held for CPU (87% busy, limit 50%)").
    pub held: Option<String>,
    /// Free units of each slot the run needs.
    pub free: BTreeMap<String, u32>,
    /// Requests already waiting for any of those slots.
    pub waiting: u32,
    /// A waiting exclusive request (label): everything behind it waits for the machine to
    /// drain, so there is no room here whatever the free units say (2026-11-23).
    pub exclusive_waiting: Option<String>,
    /// The longest any of them has waited, in ms.
    pub oldest_wait_ms: u64,
}

impl LocalLoad {
    /// Build it from a scheduler reading, for a run that needs `needs`.
    pub fn from_reading(r: &crate::sched::LoadReading, needs: &[String]) -> LocalLoad {
        let mut load = LocalLoad {
            held: r.held.clone(),
            exclusive_waiting: r.exclusive_waiting.clone(),
            ..LocalLoad::default()
        };
        for n in needs {
            let used = r.used.get(n).copied().unwrap_or(0);
            let free = match r.limits.get(n) {
                Some(l) => l.saturating_sub(used),
                None => 1,
            };
            load.free.insert(n.clone(), free);
        }
        for (names, waited) in &r.waiting {
            if names.iter().any(|x| needs.contains(x)) {
                load.waiting += 1;
                load.oldest_wait_ms = load.oldest_wait_ms.max(*waited);
            }
        }
        load
    }

    /// Why this machine is overloaded, or `None`: a hold is active; or none of the needed slots
    /// is free and requests are already waiting; or the oldest wait is over `spill_after_ms`.
    /// Pure.
    pub fn overloaded(&self, spill_after_ms: u64) -> Option<String> {
        if let Some(h) = &self.held {
            return Some(format!("this machine {h}"));
        }
        if let Some(x) = &self.exclusive_waiting {
            return Some(format!("an exclusive request ({x}) is waiting here"));
        }
        let full = !self.free.is_empty() && self.free.values().all(|n| *n == 0);
        if full && self.waiting > 0 {
            let names: Vec<&str> = self.free.keys().map(String::as_str).collect();
            return Some(format!(
                "no {} slot free and {} waiting",
                names.join("/"),
                self.waiting
            ));
        }
        if self.waiting > 0 && self.oldest_wait_ms > spill_after_ms {
            return Some(format!(
                "the oldest local wait is {} s, over {} s",
                self.oldest_wait_ms / 1000,
                spill_after_ms / 1000
            ));
        }
        None
    }

    /// What a run that stays here although this machine is overloaded waits for.
    pub fn waits_for(&self) -> String {
        if self.held.is_some() {
            "the hold to end".into()
        } else if let Some(x) = &self.exclusive_waiting {
            format!("the exclusive request ({x}) to finish")
        } else {
            let names: Vec<&str> = self.free.keys().map(String::as_str).collect();
            format!("a {} slot", names.join("/"))
        }
    }

    /// Whether a run can start here now (#833): no hold is active and, when slots are named, one
    /// of them is free.
    pub fn has_room(&self) -> bool {
        self.held.is_none()
            && self.exclusive_waiting.is_none()
            && (self.free.is_empty() || self.free.values().any(|n| *n > 0))
    }

    /// Why a run that would hold the slots in `free` cannot start here now, or `None` when it
    /// can: a hold is active, or one of those slots has no free unit. `covered`: the caller
    /// already holds those slots for this very run (a landing batch, s911), so their use is not
    /// counted against it; a hold still is, since new work is not welcome while it lasts. Pure.
    pub fn no_room(&self, covered: bool) -> Option<String> {
        if let Some(h) = &self.held {
            return Some(format!("this machine {h}"));
        }
        if covered {
            return None;
        }
        // An exclusive request at the head of the queue blocks every other request until the
        // machine drains, so nothing placed here would start.
        if let Some(x) = &self.exclusive_waiting {
            return Some(format!(
                "an exclusive request ({x}) is waiting here and blocks the queue"
            ));
        }
        // Room means a grant now (#1025): a free unit for each slot beyond the requests already
        // waiting for any of them, which the same gate holds back.
        let waiting = self.waiting;
        let blocked: Vec<String> = self
            .free
            .iter()
            .filter(|(_, n)| **n <= waiting)
            .map(|(k, n)| {
                if *n == 0 {
                    format!("{k} slot free")
                } else {
                    format!("{k} unit beyond the {waiting} waiting ({n} free)")
                }
            })
            .collect();
        (!blocked.is_empty()).then(|| format!("no {} here", blocked.join(", no ")))
    }

    /// "2 compile slots free" for the local reason.
    pub fn room_text(&self) -> String {
        let free: Vec<String> = self
            .free
            .iter()
            .filter(|(_, n)| **n > 0)
            .map(|(k, n)| format!("{n} {k} slot{} free", if *n == 1 { "" } else { "s" }))
            .collect();
        if free.is_empty() {
            "this machine had room".into()
        } else {
            free.join(", ")
        }
    }
}

/// A reading of GitHub's load (#833). Pure data, so a table test covers the decision.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteLoad {
    /// Free units of the `gha` pool (and `gha-macos` for a macOS runner).
    pub pool_free: u32,
    /// Requests waiting for those units.
    pub pool_waiting: u32,
    /// Jobs queued on the whole account; `None` until something counts them (#819).
    pub account_queued: Option<u32>,
    /// The median pickup time of the last few runs, in seconds.
    pub recent_pickup_s: Option<u64>,
}

impl RemoteLoad {
    /// Why GitHub is overloaded, or `None`: no free pool unit with others already waiting; more
    /// than `queue_max` jobs queued on the account; or recent pickups slower than `spill_after_s`.
    pub fn overloaded(&self, queue_max: u32, spill_after_s: u64) -> Option<String> {
        if self.pool_free == 0 && self.pool_waiting > 0 {
            return Some(format!(
                "the runner pool is full with {} waiting",
                self.pool_waiting
            ));
        }
        if let Some(q) = self.account_queued.filter(|q| *q > queue_max) {
            return Some(format!("GitHub had {q} queued"));
        }
        if let Some(p) = self.recent_pickup_s.filter(|p| *p > spill_after_s) {
            return Some(format!("recent pickups took {p} s, over {spill_after_s} s"));
        }
        None
    }
}

/// The inputs of the `favor-remote` rules (#833).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteSpill {
    pub local: LocalLoad,
    pub remote: RemoteLoad,
    pub queue_max: u32,
    pub spill_after_s: u64,
}

/// Why a run bound for GitHub cannot be taken back by this machine now, or `None` when it can
/// (a room check for `remote::fallback_lease`): no CPU or thermal hold is active, and each slot
/// the fallback would hold for `uses` has a free unit. The same slots that lease asks for, so
/// "room" here means the lease would be granted at once. `covered`: see
/// [`LocalLoad::no_room`]. `exclusive` is not looked at. Pure.
pub fn no_room_for(
    r: &crate::sched::LoadReading,
    uses: &BTreeMap<String, u32>,
    covered: bool,
) -> Option<String> {
    let needs: Vec<String> = uses
        .iter()
        .filter(|(k, n)| **n > 0 && k.as_str() != "exclusive")
        .map(|(k, _)| k.clone())
        .collect();
    LocalLoad::from_reading(r, &needs).no_room(covered)
}

/// Why this machine cannot run a run that `uses` slots at all now, or `None` when it can: a hold
/// is active ("this machine held for heat (die 94 C)", the wording [`LocalLoad::no_room`] uses),
/// or a slot the run needs has a limit of 0. Unlike [`no_room_for`] a slot that is merely busy
/// is no reason: it frees. A run bound for GitHub that has come back is sent here only when this
/// says `None`, and otherwise waits on GitHub. Pure.
pub fn cannot_run_here(
    r: &crate::sched::LoadReading,
    uses: &BTreeMap<String, u32>,
) -> Option<String> {
    if let Some(h) = &r.held {
        return Some(format!("this machine {h}"));
    }
    local_needs(uses)
        .into_iter()
        .find(|n| r.limits.get(n) == Some(&0))
        .map(|n| format!("{n} limit 0"))
}

/// The slots a local run of a suite needs: compile and what the suite `uses`.
pub fn local_needs(uses: &BTreeMap<String, u32>) -> Vec<String> {
    let mut needs = vec![mason_scheduler::COMPILE.to_string()];
    needs.extend(
        uses.iter()
            .filter(|(k, n)| {
                **n > 0 && k.as_str() != mason_scheduler::COMPILE && k.as_str() != "exclusive"
            })
            .map(|(k, _)| k.clone()),
    );
    needs
}

/// The inputs of the `favor-local` rules besides the mode itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spill {
    pub load: LocalLoad,
    /// GitHub has a free `gha` unit (and `gha-macos` for a macOS runner).
    pub github_room: bool,
    pub spill_after_ms: u64,
}

/// A local run already queued for `waited_ms` while a hold is active moves to GitHub when GitHub
/// has room and the wait is over `spill_after_ms`. Returns why. Pure (#832).
pub fn replace_waiting(waited_ms: u64, sp: &Spill) -> Option<String> {
    let held = sp.load.held.as_ref()?;
    if sp.github_room && waited_ms > sp.spill_after_ms {
        Some(format!(
            "waited {} s here while this machine {held}",
            waited_ms / 1000
        ))
    } else {
        None
    }
}

impl Facts {
    /// A project with a `[remote_runs]` and a suite with no rules of its own.
    pub fn plain(global: Mode) -> Facts {
        Facts {
            task: None,
            project: None,
            global,
            project_runs_on: Some("ubuntu-latest".into()),
            overflow: true,
            suite_remote: true,
            suite_github: true,
            suite_github_only: false,
            suite_runs_on: None,
            device: false,
            exclusive: false,
            setup_failed: None,
            spill: None,
            remote_spill: None,
            nodes: vec![],
            prefer_github: false,
            warm: None,
            coordinator_only: false,
            slow_notes: vec![],
            workflow_edit_unapproved: false,
            task_id: None,
            no_node_fits: false,
            host_os: crate::nodes::host_os(),
        }
    }

    /// Is this a `favor-local` run of a project that says `overflow = false`? Then this
    /// machine's load never sends it to GitHub.
    pub fn overflow_off(&self) -> bool {
        !self.overflow && self.effective().0 == Mode::FavorLocal
    }

    /// The mode in force and the level that set it: task, then project, then global.
    pub fn effective(&self) -> (Mode, Source) {
        if let Some(m) = self.task {
            (m, Source::Task)
        } else if let Some(m) = self.project {
            (m, Source::Project)
        } else {
            (self.global, Source::Global)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Local {
        why: String,
        from: Source,
    },
    GitHub {
        runs_on: String,
        from: Source,
        /// For a balancing mode: why GitHub ("favor-remote, GitHub had room"). Empty otherwise.
        why: String,
    },
    /// On another Mac running `masond` as a node (the multi-machine plan). For a nodes-only
    /// project in `remote` mode the `nid` is a [`wait_nid`]: the run waits for a node with room
    /// and never comes back here.
    Node {
        nid: String,
        name: String,
        from: Source,
        why: String,
    },
}

impl Place {
    pub fn is_github(&self) -> bool {
        matches!(self, Place::GitHub { .. })
    }

    /// Is this a nodes-only run that waits until some node has room (no node is named yet)?
    pub fn waits_for_node(&self) -> bool {
        matches!(self, Place::Node { nid, .. } if wait_for(nid) == Some(""))
    }

    /// Is this a `github_only` run that waits for the approval, for no node?
    pub fn waits_for_approval(&self) -> bool {
        matches!(self, Place::Node { nid, .. } if wait_for(nid) == Some(AWAITS_APPROVAL))
    }

    /// Does the run leave this machine (GitHub or a node)? What decides that a run needs none
    /// of this Mac's `compile` or `test-suite` slots and no CPU or heat gate.
    pub fn is_off_machine(&self) -> bool {
        !matches!(self, Place::Local { .. })
    }

    /// "this Mac, because ..." / "GitHub (macos-15), from the global switch".
    pub fn text(&self) -> String {
        match self {
            Place::Local { why, .. } => format!("on this Mac: {why}"),
            Place::GitHub { runs_on, from, why } if why.is_empty() => {
                format!("on GitHub ({runs_on}), from the {}", from.label())
            }
            Place::GitHub { runs_on, from, why } => {
                format!("on GitHub ({runs_on}), from the {}: {why}", from.label())
            }
            Place::Node { from, why, .. } if self.waits_for_approval() => {
                format!("waiting, from the {}: {why}", from.label())
            }
            Place::Node { from, why, .. } if self.waits_for_node() => {
                format!(
                    "on a node, once one has room, from the {}: {why}",
                    from.label()
                )
            }
            Place::Node {
                name, from, why, ..
            } if why.is_empty() => {
                format!("on node {name}, from the {}", from.label())
            }
            Place::Node {
                name, from, why, ..
            } => format!("on node {name}, from the {}: {why}", from.label()),
        }
    }

    pub fn from(&self) -> Source {
        match self {
            Place::Local { from, .. } | Place::GitHub { from, .. } | Place::Node { from, .. } => {
                *from
            }
        }
    }
}

/// What marks the node id of a run that must not come back to this machine (#1150).
const WAIT: &str = "wait:";

/// The node id of a nodes-only run in `remote` mode: `nid` is the node chosen now, empty when
/// none has room yet. The node executor (`node_exec::execute`) waits for a node for such a run
/// instead of handing it back to be run here.
pub fn wait_nid(nid: &str) -> String {
    format!("{WAIT}{nid}")
}

/// Inside [`wait_nid`]: a `github_only` run that waits for the owner's approval of the workflow
/// edit. It names no node, holds no node's unit, and `node_exec` refuses to run it (#3737).
pub const AWAITS_APPROVAL: &str = "approval";

/// The node chosen for a run marked by [`wait_nid`] (empty: none yet); `None` for any other id.
pub fn wait_for(nid: &str) -> Option<&str> {
    nid.strip_prefix(WAIT)
}

/// What marks the node id of a run that must go to that node and no other (s1468).
const ONLY: &str = "only:";

/// The node id of a run that waits for node `nid` and is never sent to another: the base check
/// of a red found there.
pub fn only_nid(nid: &str) -> String {
    wait_nid(&format!("{ONLY}{nid}"))
}

/// The node of a run marked by [`only_nid`], given the id inside its wait mark.
pub fn only_for(chosen: &str) -> Option<&str> {
    chosen.strip_prefix(ONLY)
}

/// What every reason of a nodes-only run that found no node ends in.
/// What a placement says when the suite's `github = false` ruled GitHub out.
const NOT_GITHUB: &str = "not on GitHub: the suite rules it out";

const NO_GITHUB: &str = "this project has no GitHub setup";

/// The decision for a nodes-only project (#1150): no `[remote_runs]`, but a mode of its own.
/// The shared stay rules hold; GitHub is never a target. With a node that has room the modes mean
/// what they mean elsewhere. With none, `remote` waits for one and the balancing modes run here
/// under the usual limits.
fn decide_nodes_only(f: &Facts, mode: Mode, from: Source) -> Place {
    if let Some(why) = shared_stay(f) {
        return Place::Local {
            why,
            from: Source::Suite,
        };
    }
    if f.nodes.is_empty() {
        return match mode {
            Mode::Remote => Place::Node {
                nid: wait_nid(""),
                name: String::new(),
                from,
                why: format!("no node has room yet; {NO_GITHUB}"),
            },
            _ => Place::Local {
                why: format!("{}, no node had room; {NO_GITHUB}", mode.name()),
                from,
            },
        };
    }
    match decide_with_nodes(f, mode, from) {
        Place::Node {
            nid,
            name,
            from,
            why,
        } if mode == Mode::Remote => Place::Node {
            nid: wait_nid(&nid),
            name,
            from,
            why,
        },
        other => other,
    }
}

/// The two balancing modes (#831). Called only for `favor-local` and `favor-remote`, after the
/// suite's own rules have let the run go to GitHub. `favor-local` runs here unless this machine
/// is overloaded and GitHub has room (#832); `favor-remote` is `remote`; the bounded fallback to this machine after `pickup_timeout`
/// (s812, `remote::fallback_lease`) is what spills `favor-remote` over. The load rules of the
/// follow-up tickets replace this body.
pub fn balance(mode: Mode, f: &Facts, runs_on: &str, from: Source) -> Place {
    match mode {
        Mode::FavorLocal => {
            let local = |why: String| Place::Local {
                why: format!("favor-local, {why}"),
                from,
            };
            let Some(sp) = &f.spill else {
                return local("this machine had room".into());
            };
            match sp.load.overloaded(sp.spill_after_ms) {
                None => local(sp.load.room_text()),
                Some(why) if f.overflow_off() => local(format!(
                    "{why}; overflow to GitHub is off, so it waits here for {}",
                    sp.load.waits_for()
                )),
                Some(why) if sp.github_room => Place::GitHub {
                    runs_on: runs_on.to_string(),
                    from,
                    why: format!("favor-local, {why}"),
                },
                Some(why) => local(format!("{why}, and GitHub is full too, so it queues here")),
            }
        }
        _ => {
            let github = |why: String| Place::GitHub {
                runs_on: runs_on.to_string(),
                from,
                why,
            };
            let suffix = if f.suite_runs_on.is_some() {
                " (suite runner)"
            } else {
                ""
            };
            let Some(sp) = &f.remote_spill else {
                return github(format!("favor-remote, GitHub had room{suffix}"));
            };
            match sp.remote.overloaded(sp.queue_max, sp.spill_after_s) {
                None => github(format!("favor-remote, GitHub had room{suffix}")),
                Some(why) if sp.local.has_room() => Place::Local {
                    why: format!("favor-remote, {why}; this machine had room"),
                    from,
                },
                Some(why) => {
                    let busy = sp
                        .local
                        .held
                        .clone()
                        .or_else(|| {
                            sp.local
                                .exclusive_waiting
                                .as_ref()
                                .map(|x| format!("has an exclusive request ({x}) waiting"))
                        })
                        .unwrap_or_else(|| "has no slot free".into());
                    github(format!(
                        "favor-remote, {why}, but this machine {busy}, so it waits on GitHub{suffix}"
                    ))
                }
            }
        }
    }
}

/// May this run leave this machine at all? `Err` names why it stays: the project has no
/// `[remote_runs]` section, the suite says `remote = false`, its environment leases a device, it
/// uses `exclusive`, or the remote setup check failed. These are the rules every off-machine
/// target shares.
fn may_leave(f: &Facts) -> Result<&String, String> {
    let Some(project_runs_on) = &f.project_runs_on else {
        return Err("the project has no [remote_runs] section".into());
    };
    if !f.suite_remote {
        return Err("the suite says remote = false".into());
    }
    if f.device {
        return Err("its environment leases a device, simulator or emulator".into());
    }
    if f.exclusive {
        return Err("it uses `exclusive`, which only this machine can give".into());
    }
    if let Some(why) = &f.setup_failed {
        return Err(format!("the project's remote setup check failed: {why}"));
    }
    Ok(project_runs_on)
}

/// Where a run that may leave this machine goes. GitHub is the only target so far; nodes join
/// it here (the multi-machine plan, §3.9).
fn off_machine(f: &Facts, project_runs_on: &String, mode: Mode, from: Source) -> Place {
    let runs_on = f.suite_runs_on.as_ref().unwrap_or(project_runs_on);
    match mode {
        Mode::Remote => Place::GitHub {
            runs_on: runs_on.clone(),
            from,
            why: String::new(),
        },
        _ => balance(mode, f, runs_on, from),
    }
}

/// The one decision. The mode comes from the task, else the project, else the global switch.
/// Two questions follow, in this order: may the run leave this machine (`may_leave`), and where
/// off it (`off_machine`). The reason is always given.
pub fn decide(f: &Facts) -> Place {
    // A suite that names an OS is never placed on a node that runs another: its result would be
    // thrown away ("ran on macOS, not Linux").
    if let Some(os) = f.suite_runs_on.as_deref().and_then(crate::nodes::os_of) {
        if f.nodes.iter().any(|n| n.os != os) {
            let mut g = f.clone();
            g.nodes.retain(|n| n.os == os);
            return decide(&g);
        }
    }
    let place = decide_base(f);
    if f.workflow_edit_unapproved && place.is_github() {
        return without_github(f);
    }
    place
}

/// What a run waits for when its task's workflow edit is not approved and no node can take it.
pub const WAITS_FOR_WORKFLOW_APPROVAL: &str = mason_core::health::WORKFLOW_APPROVAL_MARK;

/// [`WAITS_FOR_WORKFLOW_APPROVAL`] with what to do about it. An approval covers the workflow
/// files as they were committed when it was given.
pub fn waits_for_workflow_approval(task: Option<u64>) -> String {
    let task = task.map_or_else(|| "<id>".to_string(), |t| t.to_string());
    format!(
        "{WAITS_FOR_WORKFLOW_APPROVAL} as it is now (commit it, then run `mason task \
         approve-protected {task}`; again if it was approved before the files changed)"
    )
}

/// The place of a run that GitHub would have taken but must not (an unapproved workflow edit,
/// where GitHub's overlay shows the base's workflows): a node if one has room, else a wait. A
/// `github_only` suite has no node: it waits for the approval itself (#3737).
fn without_github(f: &Facts) -> Place {
    if f.suite_github_only {
        return Place::Node {
            nid: wait_nid(AWAITS_APPROVAL),
            name: String::new(),
            from: Source::Suite,
            why: waits_for_workflow_approval(f.task_id),
        };
    }
    let mut g = f.clone();
    g.suite_github = false;
    g.workflow_edit_unapproved = false;
    match decide_base(&g) {
        Place::Node { nid, name, from, why } if wait_for(&nid) != Some("") => Place::Node {
            nid,
            name,
            from,
            why: format!("{why}; the task edits a workflow the owner has not approved, so GitHub would run the base's"),
        },
        // With no node that could ever take it, a wait for a node would not see the approval:
        // the run is handed back to be placed again, as a `github_only` one is.
        _ => Place::Node {
            nid: wait_nid(if f.no_node_fits {
                AWAITS_APPROVAL
            } else {
                ""
            }),
            name: String::new(),
            from: f.effective().1,
            why: waits_for_workflow_approval(f.task_id),
        },
    }
}

/// Does `task`'s diff touch `.github/workflows/**` with no approval of the branch's workflows?
fn workflow_edit_unapproved(d: &Daemon, project: &str, task: u64) -> bool {
    let Some(p) = d.project_id_by_name(project).and_then(|i| d.project(i)) else {
        return false;
    };
    if p.services.remote.is_none() {
        return false;
    }
    let submitted = crate::submit::is_submitted(d, task);
    let (wt, base) = (p.worktree(&d.cfg, task), p.base_ref());
    if submitted && crate::submit::workflows_from_branch(d, task) {
        return false;
    }
    let now = Instant::now();
    let touches = workflow_touch_in(&WORKFLOW_TOUCH, &p.path, &wt, &base, now, || {
        workflow_paths_touched(&wt, &base)
    })
    // Git could not say: asked again after `WORKFLOW_TOUCH_TTL`.
    .unwrap_or(false);
    if !touches || submitted {
        return touches;
    }
    // The content a person approved, against the content here now.
    let Ok(Some((approved, by))) = d.store.workflow_approval(task) else {
        return true;
    };
    crate::submit::is_reviewed_by(&by)
        || workflow_touch_in(&WORKFLOW_CONTENT, &p.path, &wt, &base, now, || {
            crate::remote::workflow_content(&wt, &base).ok()
        })
        .is_none_or(|content| content != approved)
}

/// Does the worktree differ under `.github/workflows` from the merge base with `base`, its
/// uncommitted and new files included? `None` when any of the git reads failed, unlike
/// [`crate::suites::worktree_paths`], which takes a failed listing of new files for none.
fn workflow_paths_touched(wt: &std::path::Path, base: &str) -> Option<bool> {
    let from = git::run(wt, &["merge-base", base, "HEAD"]).ok()?;
    if touches_workflows(&crate::definition_selection::diff_paths(wt, &[from.trim()]).ok()?) {
        return Some(true);
    }
    let new = git::run(wt, &["ls-files", "--others", "--exclude-standard"]).ok()?;
    Some(
        new.lines()
            .any(|l| touches_workflows(std::slice::from_ref(&l.to_string()))),
    )
}

/// How long a worktree's workflow answer is reused when it cannot be kept for longer: the
/// commits it was computed at cannot be read without git, or a git read failed.
const WORKFLOW_TOUCH_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// Worktree and base pairs kept per cache; the one asked for longest ago makes room.
const WORKFLOW_SLOTS: usize = 512;

type WorkflowStamp = Vec<(String, u64, u64, u64)>;

struct WorkflowEntry<T> {
    stamp: WorkflowStamp,
    /// The (base, `HEAD`) commits, when they could be read.
    commits: Option<(String, String)>,
    /// `None`: the computation failed.
    value: Option<T>,
    at: Instant,
}

/// One worktree and base. Its lock is held while the answer is computed.
type WorkflowSlot<T> = std::sync::Arc<Mutex<Option<WorkflowEntry<T>>>>;

/// Each slot with when it was last asked for, on a counter of the asks.
type WorkflowSlots<T> = (
    u64,
    BTreeMap<(std::path::PathBuf, String), (u64, WorkflowSlot<T>)>,
);

struct WorkflowCache<T = bool>(Mutex<WorkflowSlots<T>>);

impl<T> WorkflowCache<T> {
    const fn new() -> Self {
        WorkflowCache(Mutex::new((0, BTreeMap::new())))
    }

    fn slot(&self, wt: &std::path::Path, base: &str) -> WorkflowSlot<T> {
        let key = (wt.to_path_buf(), base.to_string());
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (asks, slots) = &mut *g;
        *asks += 1;
        if slots.len() >= WORKFLOW_SLOTS && !slots.contains_key(&key) {
            let oldest = slots
                .iter()
                .min_by_key(|(_, v)| v.0)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                slots.remove(&k);
            }
        }
        let used = slots.entry(key).or_default();
        used.0 = *asks;
        used.1.clone()
    }
}

static WORKFLOW_TOUCH: WorkflowCache = WorkflowCache::new();
/// The workflow content of a worktree with an approval to check it against. A stale answer here
/// only places the run: the snapshot checks the content it keeps.
static WORKFLOW_CONTENT: WorkflowCache<String> = WorkflowCache::new();

/// Size, modified time and (on unix) change time: an edit that puts the old modified time back
/// still moves the change time.
fn stat_stamp(m: &std::fs::Metadata) -> (u64, u64, u64) {
    let modified = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |t| t.as_nanos() as u64);
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::MetadataExt;
        (m.ctime() as u64)
            .wrapping_mul(1_000_000_000)
            .wrapping_add(m.ctime_nsec() as u64)
    };
    #[cfg(not(unix))]
    let changed = 0;
    (m.len(), modified, changed)
}

/// The git directory of the worktree `wt`, whose `.git` is a file naming it.
fn worktree_gitdir(wt: &std::path::Path) -> Option<std::path::PathBuf> {
    match std::fs::read_to_string(wt.join(".git")) {
        Ok(t) => t.trim().strip_prefix("gitdir:").map(|g| wt.join(g.trim())),
        Err(_) => Some(wt.join(".git")),
    }
}

fn stamp_file(out: &mut WorkflowStamp, path: &std::path::Path) {
    let (len, modified, changed) =
        std::fs::symlink_metadata(path).map_or((0, 0, 0), |m| stat_stamp(&m));
    out.push((path.display().to_string(), len, modified, changed));
}

fn stamp_tree(out: &mut WorkflowStamp, dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            stamp_tree(out, &e.path());
        } else {
            stamp_file(out, &e.path());
        }
    }
}

/// What a worktree's workflow answer depends on besides the commits, read without running git:
/// every file under `.github/workflows`, the ignore files that can hide a new one, and the
/// worktree's own `HEAD` and `index`. Empty when the answer cannot be keyed.
fn workflow_stamp(repo: &std::path::Path, wt: &std::path::Path) -> WorkflowStamp {
    let Some(gitdir) = worktree_gitdir(wt) else {
        return vec![];
    };
    let mut out = vec![];
    stamp_tree(&mut out, &wt.join(".github/workflows"));
    for f in [
        wt.join(".gitignore"),
        wt.join(".github/.gitignore"),
        repo.join(".git/info/exclude"),
        gitdir.join("HEAD"),
        gitdir.join("index"),
    ] {
        stamp_file(&mut out, &f);
    }
    out
}

/// The commits `base` and the worktree's `HEAD` name, read from the ref files of `repo`: a
/// branch moves without its worktree's `HEAD` file changing. `None` when git would be needed.
fn workflow_commits(
    repo: &std::path::Path,
    wt: &std::path::Path,
    base: &str,
) -> Option<(String, String)> {
    let head = std::fs::read_to_string(worktree_gitdir(wt)?.join("HEAD")).ok()?;
    let head = head.trim();
    let head = match head.strip_prefix("ref:") {
        Some(name) => crate::file_hold::read_ref(repo, name.trim())?,
        None if head.len() >= 40 && head.bytes().all(|b| b.is_ascii_hexdigit()) => head.to_string(),
        None => return None,
    };
    Some((crate::file_hold::read_ref(repo, base)?, head))
}

/// `compute`, unless this worktree's stamp and commits are the ones the last answer was
/// computed under: the placement of every waiting check asks this each tick. A failed
/// computation, or one whose commits cannot be read, is reused for [`WORKFLOW_TOUCH_TTL`] only.
/// Callers that miss together wait for the one computing and take its answer.
fn workflow_touch_in<T: Clone>(
    cache: &WorkflowCache<T>,
    repo: &std::path::Path,
    wt: &std::path::Path,
    base: &str,
    now: Instant,
    compute: impl FnOnce() -> Option<T>,
) -> Option<T> {
    let slot = cache.slot(wt, base);
    // A computation that panicked left the entry before it, which is checked like any other.
    let mut entry = slot.lock().unwrap_or_else(|e| e.into_inner());
    // Read before computing: a change in between leaves a key older than the answer.
    let stamp = workflow_stamp(repo, wt);
    if stamp.is_empty() {
        drop(entry);
        return compute();
    }
    let commits = workflow_commits(repo, wt, base);
    if let Some(e) = entry.as_ref() {
        let lasting = e.commits.is_some() && e.value.is_some();
        if e.stamp == stamp
            && e.commits == commits
            && (lasting || now.saturating_duration_since(e.at) < WORKFLOW_TOUCH_TTL)
        {
            return e.value.clone();
        }
    }
    let value = compute();
    *entry = Some(WorkflowEntry {
        stamp,
        commits,
        value: value.clone(),
        at: now,
    });
    value
}

/// Does any of `paths` lie under `.github/workflows/`? Pure.
pub fn touches_workflows(paths: &[String]) -> bool {
    paths.iter().any(|p| p.starts_with(".github/workflows/"))
}

fn decide_base(f: &Facts) -> Place {
    if f.suite_github_only {
        return decide_github_only(f);
    }
    let place = if f.coordinator_only {
        decide_off_mac(f)
    } else {
        decide_here_or_off(f)
    };
    // A node that had room but is slower than GitHub for this suite: say so (#2029).
    match place {
        Place::GitHub { runs_on, from, why } if !f.slow_notes.is_empty() => Place::GitHub {
            runs_on,
            from,
            why: if why.is_empty() {
                f.slow_notes.join("; ")
            } else {
                format!("{why}; {}", f.slow_notes.join("; "))
            },
        },
        other => other,
    }
}

/// A `github_only` suite: GitHub whatever the mode. Without `[remote_runs]` there is no GitHub to
/// send it to; it then stays here and says why (its command will refuse, loudly).
fn decide_github_only(f: &Facts) -> Place {
    let Some(project_runs_on) = &f.project_runs_on else {
        return Place::Local {
            why: "the suite is github_only but the project has no [remote_runs] section".into(),
            from: Source::Suite,
        };
    };
    Place::GitHub {
        runs_on: f
            .suite_runs_on
            .clone()
            .unwrap_or_else(|| project_runs_on.clone()),
        from: Source::Suite,
        why: "the suite runs only on GitHub (github_only)".into(),
    }
}

/// Is `[nodes] coordinator_only` on: this Mac only coordinates and runs nothing of the pipeline?
/// Read live, like the rest of `[nodes]`.
pub fn coordinator_only(d: &Daemon) -> bool {
    d.nodes.cfg(&d.cfg.config_dir).coordinator_only
}

/// Under `[nodes] coordinator_only`, why a `mason run` that asks for `uses` can never start on
/// this Mac: it needs a class whose limit is 0 (`test-suite`, `test-small`, `compile`, ...).
/// `None` when the switch is off (a limit of 0 is then an owner's pause, and the request
/// waits) or every class it names can be granted. Read live, like the switch (#2198).
pub fn lease_refusal(d: &Daemon, uses: &BTreeMap<String, u32>) -> Option<String> {
    if !coordinator_only(d) {
        return None;
    }
    refusal_text(uses, |c| d.broker.limit(c))
}

/// [`lease_refusal`]'s sentence for the classes of `uses` whose `limit` is 0. Pure.
pub fn refusal_text(
    uses: &BTreeMap<String, u32>,
    limit: impl Fn(&str) -> Option<u32>,
) -> Option<String> {
    let zero: Vec<&str> = uses
        .iter()
        .filter(|(c, n)| **n > 0 && limit(c) == Some(0))
        .map(|(c, _)| c.as_str())
        .collect();
    if zero.is_empty() {
        return None;
    }
    let (names, whose) = if zero.len() == 1 {
        (format!("`{}`", zero[0]), "whose limit is")
    } else {
        (
            zero.iter()
                .map(|c| format!("`{c}`"))
                .collect::<Vec<_>>()
                .join(", "),
            "whose limits are",
        )
    };
    Some(format!(
        "refused: this needs {names}, {whose} 0 here, and this Mac only coordinates \
         ([nodes] coordinator_only), so it can never start here. Run it through the pipeline \
         (run_check, the test step or landing), which places it on a node or on GitHub."
    ))
}

/// What every wait of a run that this Mac must not take says first.
pub const COORDINATES: &str = "this Mac only coordinates ([nodes] coordinator_only)";

/// [`decide`] under `[nodes] coordinator_only`: never [`Place::Local`]. The run is placed as in
/// `remote` mode whatever the task, the project or the global switch say (a `local` pin, a
/// `favor-*` mode, a project with no `[remote_runs]`), with the project read as nodes only when
/// the suite says `remote = false` (that rule then means "not GitHub", not "this Mac"). A run
/// that no node or GitHub can ever take (a device, `exclusive`) waits for a node, with why. The
/// level that set the mode is kept as the source, so the views still say where the choice came
/// from. Pure.
fn decide_off_mac(f: &Facts) -> Place {
    let (_, from) = f.effective();
    let overridden = !f.suite_remote;
    let mut g = f.clone();
    g.coordinator_only = false;
    g.task = None;
    g.project = Some(Mode::Remote);
    g.global = Mode::Remote;
    g.spill = None;
    g.remote_spill = None;
    if !g.suite_remote {
        // "Not GitHub": a node the project may use is the only target.
        g.suite_remote = true;
        g.project_runs_on = None;
        g.suite_runs_on = None;
    }
    match decide_here_or_off(&g) {
        Place::Local { why, .. } => Place::Node {
            nid: wait_nid(""),
            name: String::new(),
            from,
            why: with_override(
                overridden,
                format!("{COORDINATES}; it would have stayed here: {why}"),
                None,
            ),
        },
        Place::GitHub { runs_on, why, .. } => Place::GitHub { runs_on, from, why },
        Place::Node { nid, name, why, .. } => {
            let node = (!name.is_empty() && wait_for(&nid) != Some("")).then(|| name.clone());
            Place::Node {
                nid,
                name,
                from,
                why: with_override(overridden, why, node.as_deref()),
            }
        }
    }
}

/// What a placement says when `[nodes] coordinator_only` moved a `remote = false` suite.
pub const OVERRIDDEN: &str = "`remote = false` overridden: [nodes] coordinator_only";

/// Put [`OVERRIDDEN`] (and the node it ran on, if chosen) before `why`, when the suite said
/// `remote = false`. Pure.
fn with_override(overridden: bool, why: String, node: Option<&str>) -> String {
    if !overridden {
        return why;
    }
    let head = match node {
        Some(n) => format!("{OVERRIDDEN}, ran on node {n}"),
        None => format!("{OVERRIDDEN}, waits for a node"),
    };
    if why.is_empty() {
        head
    } else {
        format!("{head}; {why}")
    }
}

/// The task view's placement line under `[nodes] coordinator_only`. Pure.
pub fn coordinator_line() -> String {
    format!(
        "runs on: a node or GitHub, never this Mac ({COORDINATES}); a suite's `remote = false` \
         is overridden ({OVERRIDDEN}) and runs on a node"
    )
}

fn decide_here_or_off(f: &Facts) -> Place {
    let (mode, from) = f.effective();
    if mode == Mode::Local {
        return Place::Local {
            why: match from {
                Source::Task => "the task asked to run here".into(),
                Source::Project => "the project's mode is local".into(),
                _ => "the global switch is off".into(),
            },
            from,
        };
    }
    // A Windows or Linux suite never runs on this Mac: GitHub, or (with none) a wait that ends
    // as "no result (infrastructure)" in the caller. A suite that must stay on this machine
    // (`remote = false`, a device, `exclusive`) is not a Linux suite because the project's default
    // runner is: only a runner the suite names itself says what it needs.
    let stays = shared_stay(f).is_some();
    // Under `favor-local` the project's default runner says where a run goes once this machine is
    // full, not what it needs, so it does not send the run off before this machine is asked.
    let runner = if stays || mode == Mode::FavorLocal {
        f.suite_runs_on.as_deref()
    } else {
        f.suite_runs_on.as_deref().or(f.project_runs_on.as_deref())
    };
    if let Some(r) = runner {
        if let Some(os) = crate::nodes::os_of(r) {
            if os != crate::nodes::Os::Macos
                && os != f.host_os
                && f.suite_github
                && f.setup_failed.is_none()
            {
                // A node with room may take it before GitHub (#3461). A runner the suite names
                // itself needs a node of that OS; the project's default label is only a default,
                // so any node may take it. Nothing is eligible: GitHub, as before.
                let own = f.suite_runs_on.is_some() && !stays;
                let eligible: Vec<NodeRoom> = f
                    .nodes
                    .iter()
                    .filter(|n| !own || n.os == os)
                    .filter(|n| own || os != crate::nodes::Os::Windows || n.os == os)
                    .cloned()
                    .collect();
                if eligible.is_empty() {
                    return Place::GitHub {
                        runs_on: r.to_string(),
                        from,
                        why: format!("the suite runs on {r}, which this machine cannot give"),
                    };
                }
                let mut g = f.clone();
                g.nodes = eligible;
                return decide_past_runner(&g, mode, from);
            }
        }
    }
    decide_past_runner(f, mode, from)
}

fn decide_past_runner(f: &Facts, mode: Mode, from: Source) -> Place {
    if f.project_runs_on.is_none() && f.project.is_some() {
        return decide_nodes_only(f, mode, from);
    }
    if let Some(p) = warm_place(f) {
        return p;
    }
    if !f.nodes.is_empty() {
        return decide_with_nodes(f, mode, from);
    }
    if !f.suite_github {
        // A node is the only place off this machine it may go to, and none has room.
        let why = if f.suite_remote {
            format!("{NOT_GITHUB}, and no node can take it")
        } else {
            "the suite says remote = false and github = false".into()
        };
        return Place::Local {
            why,
            from: Source::Suite,
        };
    }
    match may_leave(f) {
        Err(why) => Place::Local {
            why,
            from: Source::Suite,
        },
        Ok(project_runs_on) => off_machine(f, project_runs_on, mode, from),
    }
}

/// The rules a run answers to whatever off-machine target it would go to.
pub(crate) fn shared_stay(f: &Facts) -> Option<String> {
    if !f.suite_remote {
        Some("the suite says remote = false".into())
    } else if f.device {
        Some("its environment leases a device, simulator or emulator".into())
    } else if f.exclusive {
        Some("it uses `exclusive`, which only this machine can give".into())
    } else {
        None
    }
}

/// The node with room for a run of `suite` of `project`, if the suite may go to a node at all
/// (the shared stay rules: `remote = false`, a device, `exclusive`), whatever the placement mode
/// and wherever the run was placed. For a run queued for GitHub that could take a node's free
/// unit instead. `None`: no node has room, or the suite must stay on this machine.
pub fn node_room_for(
    d: &Daemon,
    project: &str,
    task: Option<u64>,
    suite: &mason_testing::Suite,
) -> Option<NodeRoom> {
    node_room_or_why(d, project, task, suite).ok()
}

/// [`node_room_for`] with the reason there is no room: what a waiting check says the first time
/// it looks for a node and finds none (the stay rules, `prefer = "github"`, the run-time rule
/// that left a node out, or what the nodes' own state says).
pub fn node_room_or_why(
    d: &Daemon,
    project: &str,
    task: Option<u64>,
    suite: &mason_testing::Suite,
) -> Result<NodeRoom, String> {
    let f = facts_for(d, project, task, suite);
    if let Some(why) = shared_stay(&f) {
        return Err(why);
    }
    // `prefer = "github"` holds for a waiting check as for a new run, where it has a GitHub to
    // wait for (#2029).
    if crate::placetimes::holds_for_github(
        if f.prefer_github {
            crate::config::Prefer::Github
        } else {
            crate::config::Prefer::Nodes
        },
        f.project_runs_on.is_some(),
    ) {
        return Err("`prefer = \"github\"` keeps a waiting check on GitHub".into());
    }
    match best_node(&f.nodes) {
        Some(n) => Ok(n.clone()),
        None => {
            let (enabled, allowed, cands) =
                crate::nodes::candidates_for(d, project, &suite.name, &suite.command);
            Err(no_room_text(
                &f.slow_notes,
                crate::nodewait::diagnose(enabled, allowed, &cands).map(|w| w.text()),
            ))
        }
    }
}

/// The node whose line a landing batch's queued run joins (#3885): one with a unit free, else
/// one that covers the suite and has all its units held by the broker, so one will free. The
/// stay rules, `prefer = "github"` and the Xcode requirement hold as for a free node.
pub fn node_line_room(
    d: &Daemon,
    project: &str,
    suite: &mason_testing::Suite,
) -> Result<NodeRoom, String> {
    let why = match node_room_or_why(d, project, None, suite) {
        Ok(n) => return Ok(n),
        Err(why) => why,
    };
    let f = facts_for(d, project, None, suite);
    let holds_for_github = crate::placetimes::holds_for_github(
        if f.prefer_github {
            crate::config::Prefer::Github
        } else {
            crate::config::Prefer::Nodes
        },
        f.project_runs_on.is_some(),
    );
    if shared_stay(&f).is_some() || holds_for_github {
        return Err(why);
    }
    let macos = suite.runs_on.as_ref().is_some_and(|r| r.contains("macos"));
    let mut full = crate::nodes::rooms_with_full(d, project, Some(suite));
    full.retain(|n| {
        d.broker.used(&crate::nodes::resource(&n.nid)) > 0
            && (!macos || crate::nodes::has_xcode(d, &n.nid))
    });
    best_node(&full).cloned().ok_or(why)
}

/// Does a node with `free` units have one for a check that is not yet in its line, with
/// `waiting` requests already queued for the node's units? Pure.
pub fn unspoken_for(free: u32, waiting: u32) -> bool {
    free > waiting
}

/// The reason no node has room for a waiting check: what left a node out for its run times
/// (`notes`), and what the nodes themselves say (`diagnosis`; `None` when a node reports a free
/// job, so something else left it out). Pure.
pub fn no_room_text(notes: &[String], diagnosis: Option<String>) -> String {
    let mut parts: Vec<String> = notes.to_vec();
    match diagnosis {
        Some(w) => parts.push(w),
        None if parts.is_empty() => parts.push(
            "a node reports a free job, but it is refused this suite or has no room by the \
             broker's count"
                .into(),
        ),
        None => {}
    }
    parts.join("; ")
}

/// The node a suite request that waits for GitHub runner units may move to now, or `None`
/// (`[nodes] prefer = "github"`, a suite that must stay on this machine or is placed here, a
/// macOS suite and no node with Xcode, no node covering it or none with a unit left after
/// `spoken_for` (the units already promised to other requests, by node id)). The node chosen is
/// the one [`best_node`] picks, so a warm node comes first.
pub fn hop_room(
    d: &Daemon,
    project: &str,
    task: Option<u64>,
    suite: &mason_testing::Suite,
    spoken_for: &dyn Fn(&str) -> u32,
    displaces: &dyn Fn(&str) -> bool,
) -> Option<NodeRoom> {
    let mut f = facts_for(d, project, task, suite);
    // A node whose units are all held is still a target for a request that `displaces` the
    // work holding them (a landing batch): it queues there at its own rank.
    let full = crate::nodes::rooms_with_full(d, project, Some(suite));
    for n in full {
        if displaces(&n.nid) && !f.nodes.iter().any(|x| x.nid == n.nid) {
            f.nodes.push(n);
        }
    }
    if f.prefer_github || shared_stay(&f).is_some() || matches!(decide(&f), Place::Local { .. }) {
        return None;
    }
    let macos = suite.runs_on.as_ref().is_some_and(|r| r.contains("macos"));
    f.nodes.retain_mut(|n| {
        n.free = n.free.saturating_sub(spoken_for(&n.nid));
        (n.free > 0 || displaces(&n.nid)) && (!macos || crate::nodes::has_xcode(d, &n.nid))
    });
    best_node(&f.nodes).cloned()
}

/// The decision when at least one node has room. A project need not have a `[remote_runs]`: a
/// node is a target by itself. The modes keep their meaning, with "remote" read as "off this
/// machine": `remote` is a node, else GitHub; `favor-local` stays here until this machine is
/// overloaded and then goes to a node, else GitHub; `favor-remote` is a node, else what it was
/// (GitHub, spilling over here when GitHub is full and this machine has room).
fn decide_with_nodes(f: &Facts, mode: Mode, from: Source) -> Place {
    if let Some(why) = shared_stay(f) {
        return Place::Local {
            why,
            from: Source::Suite,
        };
    }
    // GitHub, under exactly its own rules, when the project has the section and its setup works.
    let github = |why: String| -> Option<Place> {
        let runs_on = f.suite_runs_on.as_ref().or(f.project_runs_on.as_ref())?;
        if !f.suite_github {
            return None;
        }
        f.setup_failed.is_none().then(|| Place::GitHub {
            runs_on: runs_on.clone(),
            from,
            why,
        })
    };
    let node = |why: String| -> Place {
        let n = best_node(&f.nodes).expect("nodes is not empty");
        let why = match (f.suite_github, why.is_empty()) {
            (true, _) => why,
            (false, true) => NOT_GITHUB.to_string(),
            (false, false) => format!("{why}; {NOT_GITHUB}"),
        };
        Place::Node {
            nid: n.nid.clone(),
            name: n.name.clone(),
            from,
            why,
        }
    };
    match mode {
        Mode::Remote => match (f.prefer_github, github(String::new())) {
            (true, Some(g)) => g,
            _ => node(String::new()),
        },
        Mode::FavorLocal => {
            let local = |why: String| Place::Local {
                why: format!("favor-local, {why}"),
                from,
            };
            let Some(sp) = &f.spill else {
                return local("this machine had room".into());
            };
            match sp.load.overloaded(sp.spill_after_ms) {
                None => local(sp.load.room_text()),
                Some(why) => match (
                    f.prefer_github && sp.github_room && !f.overflow_off(),
                    github(String::new()),
                ) {
                    (true, Some(g)) => match g {
                        Place::GitHub { runs_on, from, .. } => Place::GitHub {
                            runs_on,
                            from,
                            why: format!("favor-local, {why}"),
                        },
                        other => other,
                    },
                    _ => node(format!("favor-local, {why}")),
                },
            }
        }
        _ => {
            if f.prefer_github {
                if let Some(Place::GitHub { runs_on, .. }) = github(String::new()) {
                    return balance(mode, f, &runs_on, from);
                }
            }
            let n = best_node(&f.nodes).expect("nodes is not empty");
            node(format!("favor-remote, node {} had room", n.name))
        }
    }
}

// ---- the global switch --------------------------------------------------------------------

pub fn remote_path(d: &Daemon) -> std::path::PathBuf {
    d.cfg.config_dir.join("remote.toml")
}

/// What `remote.toml` says now. Read on every call. A missing file is local; so is one that
/// cannot be read or says something else, with the problem in the second part.
pub fn read_global(d: &Daemon) -> (Mode, Option<String>) {
    let text = match std::fs::read_to_string(remote_path(d)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Mode::Local, None),
        Err(e) => return (Mode::Local, Some(format!("remote.toml: {e}"))),
    };
    match parse_default(&text) {
        Ok(g) => (g, None),
        Err(e) => (Mode::Local, Some(e)),
    }
}

/// The mode in `remote.toml`: `mode = "<mode>"`, else the old `default = "local" | "github"`.
pub fn parse_default(text: &str) -> Result<Mode, String> {
    let doc: DocumentMut = text.parse().map_err(|e| format!("remote.toml: {e}"))?;
    if let Some(i) = doc.get("mode") {
        return i.as_str().and_then(Mode::parse).ok_or_else(|| {
            "remote.toml: `mode` must be \"local\", \"remote\", \"favor-local\" or \"favor-remote\""
                .to_string()
        });
    }
    match doc.get("default") {
        None => Ok(Mode::Local),
        Some(i) => match i.as_str() {
            Some("local") => Ok(Mode::Local),
            Some("github") => Ok(Mode::Remote),
            _ => Err("remote.toml: `default` must be \"local\" or \"github\"".into()),
        },
    }
}

static EDITING: Mutex<()> = Mutex::new(());

/// Change the switch. The file's comments and other keys stay; who and when are recorded in it
/// and in `remote-changes.log`.
pub fn set_global(d: &Daemon, to: Mode, who: &str) -> Result<Value, (u16, String)> {
    let _one = EDITING.lock().unwrap_or_else(|e| e.into_inner());
    let path = remote_path(d);
    let old = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err((500, format!("remote.toml: {e}"))),
    };
    let mut doc: DocumentMut = old
        .parse()
        .map_err(|e| (400, format!("remote.toml: {e}")))?;
    let was = parse_default(&old).unwrap_or(Mode::Local);
    let now = now_ms();
    doc["mode"] = value(to.name());
    // The old key would be shadowed by `mode`; drop it so the file says one thing.
    doc.remove("default");
    doc["changed_by"] = value(who);
    doc["changed_at"] = value(i64::try_from(now).unwrap_or(i64::MAX));
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, doc.to_string()).map_err(|e| (500, format!("{}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        (500, format!("{}: {e}", path.display()))
    })?;
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(d.cfg.config_dir.join("remote-changes.log"))
    {
        let _ = writeln!(f, "{now} {who} {} -> {}", was.name(), to.name());
    }
    Ok(
        json!({"mode": to.name(), "default": to.name(), "was": was.name(), "changed_by": who, "changed_at": now}),
    )
}

/// The project's own mode: `[remote_runs] mode`, else the old `fallback` (`local` is
/// `favor-remote`, `none` is `remote`), else `[placement] mode` (#1150). `None`: none is set.
pub fn project_mode(d: &Daemon, project: &str) -> Option<Mode> {
    let s = &d
        .project_id_by_name(project)
        .and_then(|p| d.project(p))?
        .services;
    s.remote
        .as_ref()
        .and_then(|r| r.mode.as_deref())
        .or(s.placement.as_deref())
        .and_then(Mode::parse)
}

/// Is `project` nodes only (#1150): no `[remote_runs]`, but a `[placement] mode`?
pub fn nodes_only(d: &Daemon, project: &str) -> bool {
    // A coordinator has no local way to run anything, so a project with no `[remote_runs]` is
    // nodes only whatever it says.
    !has_remote(d, project) && (project_mode(d, project).is_some() || coordinator_only(d))
}

/// The project's effective mode and where it came from, before any task's choice: for
/// `mason remote status`. A project with neither `[remote_runs]` nor `[placement]` is local.
pub fn project_effective(d: &Daemon, project: &str) -> (Mode, &'static str) {
    match project_mode(d, project) {
        Some(m) => (m, "project"),
        None if has_remote(d, project) => (read_global(d).0, "global"),
        None => (Mode::Local, "no [remote_runs]"),
    }
}

/// For `mason remote status` and the Settings page.
pub fn status(d: &Daemon) -> Value {
    let (g, problem) = read_global(d);
    let doc: Option<DocumentMut> = std::fs::read_to_string(remote_path(d))
        .ok()
        .and_then(|t| t.parse().ok());
    let by = doc
        .as_ref()
        .and_then(|d| d.get("changed_by"))
        .and_then(|i| i.as_str())
        .map(str::to_string);
    let at = doc
        .as_ref()
        .and_then(|d| d.get("changed_at"))
        .and_then(|i| i.as_integer());
    let projects: Vec<Value> = d
        .projects()
        .values()
        .map(|p| {
            let (mode, source) = project_effective(d, &p.id);
            json!({"project": p.id, "remote": p.services.remote.is_some(),
                   "nodes_only": nodes_only(d, &p.id),
                   "runs_on": p.services.remote.as_ref().map(|r| r.runs_on.clone()),
                   "mode": mode.name(), "source": source})
        })
        .collect();
    json!({"mode": g.name(), "default": if g == Mode::Remote { "github" } else { g.name() },
           "problem": problem, "changed_by": by, "changed_at": at, "projects": projects})
}

/// Set the project's mode in its registration file and re-read it (like `project reload`):
/// `[remote_runs] mode`, or `[placement] mode` for a project with no `[remote_runs]` (#1150).
/// The file's comments and other keys stay.
pub fn set_project_mode(d: &Daemon, project: &str, to: Mode) -> Result<Value, (u16, String)> {
    write_project_mode(d, project, Some(to))
}

/// Remove the project's own mode (`[remote_runs] mode` and the old `fallback`, and `[placement]
/// mode`). With `[remote_runs]` it follows the global mode again ("Follow MASON" in the
/// monitors); without, it always runs here again.
pub fn clear_project_mode(d: &Daemon, project: &str) -> Result<Value, (u16, String)> {
    write_project_mode(d, project, None)
}

fn write_project_mode(d: &Daemon, project: &str, to: Option<Mode>) -> Result<Value, (u16, String)> {
    let _one = EDITING.lock().unwrap_or_else(|e| e.into_inner());
    if d.project_id_by_name(project).is_none() {
        return Err((404, format!("no project {project:?}")));
    }
    let path = d
        .cfg
        .config_dir
        .join("projects")
        .join(format!("{project}.toml"));
    let old =
        std::fs::read_to_string(&path).map_err(|e| (500, format!("{}: {e}", path.display())))?;
    let mut doc: DocumentMut = old
        .parse()
        .map_err(|e| (400, format!("{}: {e}", path.display())))?;
    edit_project_mode(&mut doc, to).map_err(|e| (400, format!("{}: {e}", path.display())))?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, doc.to_string()).map_err(|e| (500, format!("{}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        (500, format!("{}: {e}", path.display()))
    })?;
    let changed = d
        .reload_registration(project)
        .map_err(|e| (400, e.join("; ")))?;
    let (mode, source) = project_effective(d, project);
    Ok(json!({"project": project, "mode": mode.name(), "source": source, "changed": changed}))
}

/// The edit [`write_project_mode`] makes to a registration file. Pure.
fn edit_project_mode(doc: &mut DocumentMut, to: Option<Mode>) -> Result<(), String> {
    if let Some(t) = doc
        .get_mut("remote_runs")
        .and_then(|i| i.as_table_like_mut())
    {
        match to {
            Some(m) => {
                t.insert("mode", value(m.name()));
            }
            None => {
                t.remove("mode");
                t.remove("fallback");
                drop_placement_mode(doc);
            }
        }
        return Ok(());
    }
    let Some(m) = to else {
        drop_placement_mode(doc);
        return Ok(());
    };
    doc.entry("placement")
        .or_insert_with(toml_edit::table)
        .as_table_like_mut()
        .ok_or("`placement` is not a table")?
        .insert("mode", value(m.name()));
    Ok(())
}

/// Remove `[placement] mode`, and the table when nothing else is in it.
fn drop_placement_mode(doc: &mut DocumentMut) {
    let Some(t) = doc.get_mut("placement").and_then(|i| i.as_table_like_mut()) else {
        return;
    };
    t.remove("mode");
    if t.is_empty() {
        doc.remove("placement");
    }
}

/// The placement of a task as the views carry it: the mode in force and the level that set it.
/// `project` is the task's project name; `None` for no task.
pub fn task_placement(d: &Daemon, project: &str, task: u64) -> mason_protocol::Placement {
    let mut f = Facts::plain(read_global(d).0);
    f.task = task_choice(d, Some(task));
    f.project = project_mode(d, project);
    let (m, s) = if has_remote(d, project) || nodes_only(d, project) {
        f.effective()
    } else {
        (Mode::Local, Source::Project)
    };
    mason_protocol::Placement {
        mode: m.name().into(),
        source: s.key().into(),
        own: f.task.is_some(),
        settable: true,
    }
}

/// A project's placement: its own mode, else the global one (with `[remote_runs]`) or local
/// (without). Every project can be set.
pub fn project_placement(d: &Daemon, project: &str) -> mason_protocol::Placement {
    let own = project_mode(d, project);
    let (m, s) = project_effective(d, project);
    mason_protocol::Placement {
        mode: m.name().into(),
        source: if own.is_none() && !has_remote(d, project) {
            "project".into()
        } else {
            s.to_string()
        },
        own: own.is_some(),
        settable: true,
    }
}

/// The global placement, for the home view.
pub fn global_placement(d: &Daemon) -> mason_protocol::Placement {
    mason_protocol::Placement {
        mode: read_global(d).0.name().into(),
        source: "global".into(),
        own: true,
        settable: true,
    }
}

/// The project's `[remote_runs] overflow`; `true` without the section.
fn overflow_of(d: &Daemon, project: &str) -> bool {
    d.project_id_by_name(project)
        .and_then(|p| d.project(p))
        .and_then(|p| p.services.remote.as_ref().map(|r| r.overflow))
        .unwrap_or(true)
}

fn has_remote(d: &Daemon, project: &str) -> bool {
    d.project_id_by_name(project)
        .and_then(|p| d.project(p))
        .is_some_and(|p| p.services.remote.is_some())
}

// ---- the facts of a real run ---------------------------------------------------------------

/// The task's own mode: its `run_on` override, read live so a change applies from the next suite
/// or check. Nothing, or a value that is no mode, is no choice. The old `github` is `remote`.
pub fn task_choice(d: &Daemon, task: Option<u64>) -> Option<Mode> {
    let v = d.store.task_overrides(task?).ok()?;
    Mode::parse(
        v.iter()
            .find(|(k, _)| k == mason_definition::layers::RUN_ON)?
            .1
            .as_str(),
    )
}

/// The place of a run no suite describes (a landing check, the checks of a task's develop step,
/// the whole step in `pool_needs`): the task's mode when `task` is given, else the project's,
/// else the global one; the project's `[remote_runs]` and the setup check; nothing of a suite's
/// own.
pub fn plain_place(d: &Daemon, project: &str, task: Option<u64>) -> Place {
    let pid = d.project_id_by_name(project);
    let mut f = Facts::plain(read_global(d).0);
    f.task = task_choice(d, task);
    f.project = project_mode(d, project);
    f.project_runs_on = pid
        .and_then(|p| d.project(p))
        .and_then(|p| p.services.remote.as_ref().map(|r| r.runs_on.clone()));
    f.overflow = overflow_of(d, project);
    let (nodes, prefer_github) = crate::nodes::rooms_for(d, project, None);
    f.nodes = nodes;
    f.prefer_github = prefer_github;
    f.coordinator_only = coordinator_only(d);
    decide(&f)
}

/// Do the checks of `task` in `project` go to GitHub (#704)? Whether a suite then stays here
/// for its own reasons does not matter: the agent is told to use `run_check` either way.
pub fn task_checks_on_github(d: &Daemon, project: &str, task: u64) -> bool {
    plain_place(d, project, Some(task)).is_off_machine()
}

/// "runs on: GitHub (task choice)" / "runs on: this Mac (global switch)": the place a task's
/// runs go before the suite's own rules, and where that came from. For `mason task show` and
/// the task detail the monitors read.
pub fn effective_line(d: &Daemon, task: u64) -> Value {
    let project = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&mason_core::TaskId(task)).map(|t| t.project))
        .and_then(|p| d.project(p))
        .map(|p| p.id.clone());
    if coordinator_only(d) {
        return json!({
            "mode": Mode::Remote.name(),
            "where": "node",
            "from": Source::Global.key(),
            "line": coordinator_line(),
        });
    }
    let choice = task_choice(d, Some(task));
    let mut f = Facts::plain(read_global(d).0);
    f.task = choice;
    f.project = project.as_deref().and_then(|p| project_mode(d, p));
    let (m, s) = f.effective();
    let only = project.as_deref().is_some_and(|p| nodes_only(d, p));
    let here_only = !only && project.as_deref().is_some_and(|p| !has_remote(d, p));
    let (mode, from, why) = if here_only {
        (Mode::Local, Source::Project, Some("no [remote_runs]"))
    } else {
        (m, s, None)
    };
    let label = match (from, why) {
        (_, Some(w)) => w.to_string(),
        (Source::Task, _) => "task choice".to_string(),
        (s, _) => s.label().to_string(),
    };
    let line = match mode {
        Mode::Local => format!("runs on: this Mac ({label})"),
        Mode::Remote if only => format!("runs on: a node ({label}; no GitHub setup)"),
        Mode::FavorLocal if only => {
            format!("runs on: favor-local, this Mac first, then a node ({label})")
        }
        Mode::FavorRemote if only => {
            format!("runs on: favor-remote, a node first ({label})")
        }
        Mode::Remote => format!("runs on: GitHub ({label})"),
        Mode::FavorLocal if project.as_deref().is_some_and(|p| !overflow_of(d, p)) => {
            format!("runs on: favor-local, this Mac first; overflow to GitHub is off ({label})")
        }
        Mode::FavorLocal => format!("runs on: favor-local, this Mac first ({label})"),
        Mode::FavorRemote => format!("runs on: favor-remote, GitHub first ({label})"),
    };
    json!({
        "mode": mode.name(),
        "where": match mode {
            Mode::Remote | Mode::FavorRemote if only => "node",
            Mode::Remote | Mode::FavorRemote => "github",
            _ => "local",
        },
        "from": from.key(),
        "line": line,
    })
}

/// The facts for a suite of a project. `task` is the task whose run it is (its own choice
/// comes from it).
pub fn facts_for(
    d: &Daemon,
    project: &str,
    task: Option<u64>,
    suite: &mason_testing::Suite,
) -> Facts {
    let pid = d.project_id_by_name(project);
    let device = pid.is_some_and(|p| {
        d.current_def(p)
            .testing
            .environment(&suite.env)
            .is_some_and(|e| mason_testing::env::device_of(e).is_some())
    });
    let mut f = Facts {
        task: task_choice(d, task),
        project: project_mode(d, project),
        global: read_global(d).0,
        project_runs_on: pid
            .and_then(|p| d.project(p))
            .and_then(|p| p.services.remote.as_ref().map(|r| r.runs_on.clone())),
        overflow: overflow_of(d, project),
        suite_remote: suite.remote,
        suite_github: suite.github,
        suite_github_only: suite.github_only,
        suite_runs_on: suite.runs_on.clone(),
        device,
        exclusive: suite.uses.get("exclusive").is_some_and(|n| *n > 0),
        setup_failed: None,
        spill: None,
        remote_spill: None,
        nodes: vec![],
        prefer_github: false,
        warm: None,
        coordinator_only: coordinator_only(d),
        slow_notes: vec![],
        workflow_edit_unapproved: !suite.base_run
            && task.is_some_and(|t| workflow_edit_unapproved(d, project, t)),
        task_id: task,
        no_node_fits: false,
        host_os: crate::nodes::host_os(),
    };
    let r = crate::nodes::rooms_with_notes(d, project, Some(suite));
    f.nodes = r.rooms;
    f.prefer_github = r.prefer_github;
    f.slow_notes = r.notes;
    if f.workflow_edit_unapproved
        && suite
            .runs_on
            .as_deref()
            .and_then(crate::nodes::os_of)
            .is_some()
    {
        let (enabled, allowed, cands) =
            crate::nodes::candidates_for(d, project, &suite.name, &suite.command);
        f.no_node_fits = !enabled || !allowed || !cands.iter().any(|c| c.usable && c.covers);
    }
    // A `build` or `unit` check belongs to its own suites (`check = ...`).
    if suite.check.is_some() {
        f.warm = Some(Warm {
            last_nid: task.and_then(|t| last_warm_node(project, t)),
            local: LocalLoad::from_reading(
                &d.broker.load_reading(now_ms()),
                &local_needs(&suite.uses),
            ),
        });
    }
    match f.effective().0 {
        Mode::FavorLocal => f.spill = spill_for(d, project, suite, !f.nodes.is_empty()),
        Mode::FavorRemote => f.remote_spill = remote_spill_for(d, project, suite),
        _ => {}
    }
    f
}

/// Where a run goes whose lease already holds a slot of this machine for it: here, under
/// `favor-local`, when only this machine's load would send it away. Asked again as it starts, a
/// run that had queued for its slot saw the others still waiting and left for GitHub with the
/// slot in hand, and so did the rerun of its failures: the slot stood unused until GitHub
/// answered, which kept the line long for the next one. `None`: place it as any other run. Only
/// the CPU hold is passed over (the run is part of that load); a heat hold still sends it away.
/// Pure.
pub fn in_held_slot(f: &Facts) -> Option<Place> {
    here_under_load(f, "it already holds a slot here")
}

/// Where a run no task owns goes (a landing batch's, a debt's): here, under `favor-local`,
/// however long the line is. A landing goes to the front of it, so what others have waited says
/// nothing about it, and a debt has all the time there is. GitHub is left as the fallback for a
/// heat hold, and then only while it has room ([`balance`]). `None`: place it as any other. Pure.
/// A batch leaves a full machine for a node by its home ([`home_batch_when_full`]), not here.
pub fn landing_here(f: &Facts) -> Option<Place> {
    here_under_load(f, "landing runs here first, whatever waits")
}

/// Why this machine is full for a landing suite that would run here, or `None` when it is not: the
/// CPU hold is on, an exclusive request blocks the line, or a slot the suite uses has no free unit
/// (`compile` counts only for a suite that uses nothing else: every run may build). Who waits says
/// nothing, for a landing goes to the front of the line. Pure.
fn full_for_landing(f: &Facts) -> Option<String> {
    landing_here(f)?;
    let load = &f.spill.as_ref()?.load;
    if let Some(h) = &load.held {
        return Some(format!("this machine {h}"));
    }
    if let Some(x) = &load.exclusive_waiting {
        return Some(format!("an exclusive request ({x}) is waiting here"));
    }
    let only_compile = load.free.keys().all(|k| k == mason_scheduler::COMPILE);
    load.free
        .iter()
        .find(|(k, n)| **n == 0 && (only_compile || k.as_str() != mason_scheduler::COMPILE))
        .map(|(k, _)| format!("no {k} slot is free here"))
}

/// The node a landing suite overflows to when this machine is full for it, and why: one with room
/// that takes the suite. `None`: it stays here, or goes where [`decide`] sends it. Pure.
pub fn landing_overflow(f: &Facts) -> Option<(NodeRoom, String)> {
    if f.prefer_github || shared_stay(f).is_some() {
        return None;
    }
    let why = full_for_landing(f)?;
    best_node(&f.nodes).map(|n| (n.clone(), why))
}

/// Give landing batch `batch` a home node when this machine is full for one of `suites` and a node
/// has room for it, before the batch builds or takes slots for them. Without it a batch had a home
/// only if its first check happened to go to a node, and else every suite queued here while the
/// node stood idle. A batch that has a home, has left one, or has a run going on this machine
/// keeps what it has. Returns the line for the batch's notes.
pub fn home_batch_when_full(
    d: &Daemon,
    project: &str,
    batch: u64,
    suites: &[&mason_testing::Suite],
) -> Option<String> {
    use crate::batch_home as bh;
    let data = &d.cfg.data_dir;
    if batch == 0 || bh::get(data, project, batch).is_some() || d.broker.batch_has_host(batch) {
        return None;
    }
    let (node, why) = suites
        .iter()
        .find_map(|s| landing_overflow(&facts_for(d, project, None, s)))?;
    bh::put(
        data,
        project,
        batch,
        bh::Home::new(&node.nid, &node.name, now_ms(), vec![]),
    );
    let line = format!(
        "{why}, so the batch's suites go to node {} where it takes them",
        node.name
    );
    tracing::info!(batch, "{line}");
    Some(line)
}

/// Here, for `why`, when `f` would run here but for this machine's queue or CPU.
fn here_under_load(f: &Facts, why: &str) -> Option<Place> {
    let (mode, from) = f.effective();
    if mode != Mode::FavorLocal {
        return None;
    }
    let held = f.spill.as_ref().and_then(|s| s.load.held.as_deref());
    if held.is_some_and(|h| !h.starts_with("held for CPU")) {
        return None;
    }
    let idle = Facts {
        spill: None,
        ..f.clone()
    };
    matches!(decide(&idle), Place::Local { .. }).then(|| Place::Local {
        why: format!("favor-local, {why}"),
        from,
    })
}

/// The load and GitHub's room for a suite of `project`, read from the scheduler (#832).
fn spill_for(
    d: &Daemon,
    project: &str,
    suite: &mason_testing::Suite,
    nodes_in_play: bool,
) -> Option<Spill> {
    let cfg = d
        .project_id_by_name(project)
        .and_then(|p| d.project(p))
        .and_then(|p| p.services.remote.clone());
    // A project with no `[remote_runs]` has nothing to weigh unless a node can take the run.
    if cfg.is_none() && !nodes_in_play {
        return None;
    }
    let needs = local_needs(&suite.uses);
    let room = |name: &str| d.broker.limit(name).is_none_or(|l| d.broker.used(name) < l);
    let (github_room, spill_after_ms) = match cfg {
        Some(cfg) => {
            let runs_on = suite.runs_on.clone().unwrap_or(cfg.runs_on);
            (
                room(mason_scheduler::GHA)
                    && (!runs_on.contains("macos") || room(mason_scheduler::GHA_MACOS)),
                cfg.spill_after_s.saturating_mul(1000),
            )
        }
        None => (false, 120_000),
    };
    Some(Spill {
        load: LocalLoad::from_reading(&d.broker.load_reading(now_ms()), &needs),
        github_room,
        spill_after_ms,
    })
}

/// GitHub's load and this machine's, for a `favor-remote` suite of `project` (#833).
fn remote_spill_for(
    d: &Daemon,
    project: &str,
    suite: &mason_testing::Suite,
) -> Option<RemoteSpill> {
    let cfg = d
        .project_id_by_name(project)
        .and_then(|p| d.project(p))
        .and_then(|p| p.services.remote.clone())?;
    let runs_on = suite.runs_on.clone().unwrap_or(cfg.runs_on);
    let mut pools = vec![mason_scheduler::GHA];
    if runs_on.contains("macos") {
        pools.push(mason_scheduler::GHA_MACOS);
    }
    let reading = d.broker.load_reading(now_ms());
    let pool_free = pools
        .iter()
        .map(|n| match d.broker.limit(n) {
            Some(l) => l.saturating_sub(d.broker.used(n)),
            None => u32::MAX,
        })
        .min()
        .unwrap_or(u32::MAX);
    let pool_waiting = reading
        .waiting
        .iter()
        .filter(|(names, _)| names.iter().any(|n| pools.contains(&n.as_str())))
        .count() as u32;
    Some(RemoteSpill {
        local: LocalLoad::from_reading(&reading, &local_needs(&suite.uses)),
        remote: RemoteLoad {
            pool_free,
            pool_waiting,
            account_queued: None,
            recent_pickup_s: crate::remote::recent_pickup_s(),
        },
        queue_max: cfg.remote_queue_max,
        spill_after_s: cfg.spill_after_s,
    })
}

// ---- what is running where, for status and task show -----------------------------------------

#[derive(Clone, Debug)]
pub struct Seen {
    pub project: String,
    pub task: Option<u64>,
    pub name: String,
    pub kind: &'static str,
    pub place: Place,
    pub at: u64,
}

static SEEN: Mutex<BTreeMap<(String, u64, String), Seen>> = Mutex::new(BTreeMap::new());

/// Remember where a run went, for `mason status` and `mason task show`. Newest 300 kept.
pub fn note(project: &str, task: Option<u64>, name: &str, kind: &'static str, place: &Place) {
    let mut m = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let at = now_ms();
    m.insert(
        (
            project.to_string(),
            task.unwrap_or(0),
            format!("{kind}:{name}"),
        ),
        Seen {
            project: project.into(),
            task,
            name: name.into(),
            kind,
            place: place.clone(),
            at,
        },
    );
    while m.len() > 300 {
        let oldest = m.iter().min_by_key(|(_, s)| s.at).map(|(k, _)| k.clone());
        match oldest {
            Some(k) => {
                m.remove(&k);
            }
            None => break,
        }
    }
}

fn seen_json(s: &Seen) -> Value {
    json!({
        "project": s.project, "task": s.task, "name": s.name, "kind": s.kind,
        "where": match &s.place { Place::GitHub { .. } => "github", Place::Node { .. } => "node", Place::Local { .. } => "local" },
        "runs_on": match &s.place { Place::GitHub { runs_on, .. } => json!(runs_on), _ => Value::Null },
        "why": s.place.text(), "from": s.place.from().label(), "at": s.at,
    })
}

/// One run of a landing batch (a tier, a rerun, a bisect half): its id, which starts `b<batch>-`,
/// its suite and where it ran, with the run's link when it ran on GitHub (#702).
type LandingRun = (String, String, String, String, u64);
static LANDING_RUNS: Mutex<Vec<LandingRun>> = Mutex::new(Vec::new());

/// Remember where a run no task owns ran. Newest 200 kept.
pub fn note_landing_run(project: &str, id: &str, suite: &str, text: &str) {
    let mut v = LANDING_RUNS.lock().unwrap_or_else(|e| e.into_inner());
    v.retain(|r| !(r.0 == project && r.1 == id));
    v.push((
        project.into(),
        id.into(),
        suite.into(),
        text.into(),
        now_ms(),
    ));
    let n = v.len();
    if n > 200 {
        v.drain(..n - 200);
    }
}

/// The recent landing runs, oldest first, for `GET /landing`.
pub fn landing_runs() -> Vec<Value> {
    LANDING_RUNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(p, id, suite, text, at)| {
            json!({"project": p, "id": id, "suite": suite, "where": text, "at": at})
        })
        .collect()
}

/// The recent decisions, of one task or (None) all of them.
pub fn seen(task: Option<u64>) -> Vec<Value> {
    let m = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let mut v: Vec<&Seen> = m
        .values()
        .filter(|s| task.is_none() || s.task == task)
        .collect();
    v.sort_by_key(|s| s.at);
    v.into_iter().map(seen_json).collect()
}

/// How long a `favor-local` placement stands, so the several calls one run makes (is it remote?
/// then the run itself) agree, and a run queued here is only re-placed by [`keep_or_move`].
const STICKY_MS: u64 = 600_000;

/// The daemon's data folder first, as in [`crate::step_home`]: another daemon in the process (the
/// tests run many, each with a project `scratch` and tasks from 0) has placements of its own.
type StickyKey = (String, String, u64, String, &'static str);

/// Whether `key` is this run, whichever daemon placed it.
fn same_run(
    key: &StickyKey,
    project: &str,
    task: Option<u64>,
    suite: &str,
    kind: &'static str,
) -> bool {
    (key.1.as_str(), key.2, key.3.as_str(), key.4) == (project, task.unwrap_or(0), suite, kind)
}

static STICKY: Mutex<BTreeMap<StickyKey, (Place, u64)>> = Mutex::new(BTreeMap::new());

/// The node that ran each task's last `build` or `unit` check, for the next one's warm build.
static LAST_WARM: Mutex<BTreeMap<(String, u64), String>> = Mutex::new(BTreeMap::new());

/// The node that ran `task`'s last `build` or `unit` check (#1677).
pub fn last_warm_node(project: &str, task: u64) -> Option<String> {
    LAST_WARM
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(project.to_string(), task))
        .cloned()
}

/// Drop what is remembered of `task`'s checks: its worktree, and so its warm build, is gone.
pub fn forget_task(task: u64) {
    crate::step_home::forget_task(task);
    LAST_WARM
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(_, t), _| *t != task);
}

/// Forget the standing placement of a run that is over, so the next one is decided afresh.
pub fn forget(project: &str, task: Option<u64>, suite: &str, kind: &'static str) {
    for map in [&MOVED, &STICKY] {
        map.lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|k, _| !same_run(k, project, task, suite, kind));
    }
}

/// A `favor-local` run placed at `placed_at` stays where it was, except that one placed here
/// and waiting longer than `spill_after` while a hold is active moves to GitHub when GitHub has
/// room (#832). `now` is given, so a test fixes the clock. `None`: decide afresh.
///
/// A wait for the owner's approval of the workflow edit is never kept: it names no host, and it
/// ends when the owner approves, not ten minutes after it was decided. Nor is a place on GitHub
/// kept once the workflow edit has no approval: [`decide`] sends no such run there.
pub fn keep_or_move(prev: &(Place, u64), now: u64, f: &Facts) -> Option<Place> {
    let (place, at) = prev;
    if now.saturating_sub(*at) > STICKY_MS {
        return None;
    }
    if place.waits_for_approval() || (f.workflow_edit_unapproved && place.is_github()) {
        return None;
    }
    let Place::Local { from, .. } = place else {
        // With overflow turned off since, an earlier move to GitHub does not stand.
        return (!(f.overflow_off() && place.is_github())).then(|| place.clone());
    };
    if f.overflow_off() {
        return Some(place.clone());
    }
    if !f.suite_github {
        return None;
    }
    let (Some(sp), Some(runs_on)) = (
        &f.spill,
        f.suite_runs_on.as_ref().or(f.project_runs_on.as_ref()),
    ) else {
        return Some(place.clone());
    };
    match replace_waiting(now.saturating_sub(*at), sp) {
        Some(why) => Some(Place::GitHub {
            runs_on: runs_on.clone(),
            from: *from,
            why: format!("favor-local, {why}"),
        }),
        None => Some(place.clone()),
    }
}

/// How long a move from the GitHub line to a node stands: the run goes where it was moved, so the
/// calls it makes agree with the unit its lease holds.
const MOVED_MS: u64 = 600_000;

static MOVED: Mutex<BTreeMap<StickyKey, (Place, u64)>> = Mutex::new(BTreeMap::new());

/// Record that a test step's run waiting for GitHub runner units was moved to node `nid`, after
/// `waited_ms`. It is the run's placement from now on ([`place_of`]) and shows in [`seen`] with
/// the reason. `data` is the daemon's data folder. Returns the placement.
pub fn moved_to_node(
    data: &str,
    project: &str,
    task: Option<u64>,
    suite: &str,
    nid: &str,
    name: &str,
    waited_ms: u64,
) -> Place {
    let place = Place::Node {
        nid: nid.to_string(),
        name: name.to_string(),
        from: Source::Suite,
        why: format!(
            "moved from the GitHub line to node {name}: it had room after {} min",
            waited_ms / 60_000
        ),
    };
    MOVED.lock().unwrap_or_else(|e| e.into_inner()).insert(
        (
            data.to_string(),
            project.to_string(),
            task.unwrap_or(0),
            suite.to_string(),
            "suite",
        ),
        (place.clone(), now_ms()),
    );
    note(project, task, suite, "suite", &place);
    place
}

/// Decide for a suite of a project and remember it.
pub fn place_of(
    d: &Daemon,
    project: &str,
    task: Option<u64>,
    suite: &mason_testing::Suite,
    kind: &'static str,
) -> Place {
    place_of_at(d, project, task, suite, kind, now_ms())
}

/// [`place_of`] at the given time: what the step home's waits are measured against, so a test
/// fixes the clock.
pub fn place_of_at(
    d: &Daemon,
    project: &str,
    task: Option<u64>,
    suite: &mason_testing::Suite,
    kind: &'static str,
    now: u64,
) -> Place {
    let f = facts_for(d, project, task, suite);
    if let Some(p) = task.is_none().then(|| landing_here(&f)).flatten() {
        note(project, task, &suite.name, kind, &p);
        return p;
    }
    // A task's checks and suites share one home host (#3155).
    if let Some(t) = task {
        let data = d.cfg.data_dir.to_string_lossy().to_string();
        let view = crate::step_home::View {
            usable: crate::nodes::usable_nids(d),
            full: crate::nodes::rooms_with_full(d, project, Some(suite)),
            wait_ms: d
                .nodes
                .cfg(&d.cfg.config_dir)
                .home_wait_s
                .saturating_mul(1000),
            github_queued: d.broker.task_waits_for_runner(project, t),
        };
        let home = crate::step_home::get(&data, project, t);
        let (p, h) = crate::step_home::decide(&f, &view, home.as_ref(), now);
        if let Some(h) = h {
            crate::step_home::put(&data, project, t, h);
        }
        if let Some(p) = p {
            if let Place::Node { nid, .. } = &p {
                LAST_WARM
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert((project.to_string(), t), nid.clone());
            }
            note(project, task, &suite.name, kind, &p);
            return p;
        }
    }
    let key = (
        d.cfg.data_dir.to_string_lossy().to_string(),
        project.to_string(),
        task.unwrap_or(0),
        suite.name.clone(),
        kind,
    );
    // A `build` or `unit` check with a warm host is not a balanced run: it stays with its build.
    if let Some(p) = warm_place(&f) {
        if let (Place::Node { nid, .. }, Some(t)) = (&p, task) {
            LAST_WARM
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((project.to_string(), t), nid.clone());
        }
        note(project, task, &suite.name, kind, &p);
        return p;
    }
    // A base run is not held to, and does not set, the place of the task's own run of the suite:
    // the two are restricted differently.
    let balanced =
        !suite.base_run && !f.coordinator_only && (f.spill.is_some() || f.remote_spill.is_some());
    let moved = MOVED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .filter(|(_, at)| now.saturating_sub(*at) <= MOVED_MS)
        .map(|(p, _)| p.clone());
    if let Some(p) = moved {
        note(project, task, &suite.name, kind, &p);
        return p;
    }
    if balanced {
        let prev = STICKY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned();
        if let Some(p) = prev.as_ref().and_then(|pv| keep_or_move(pv, now, &f)) {
            if prev.as_ref().is_some_and(|pv| pv.0 != p) {
                STICKY
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, (p.clone(), now));
            }
            note(project, task, &suite.name, kind, &p);
            return p;
        }
    }
    let p = decide(&f);
    if balanced {
        STICKY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, (p.clone(), now));
    }
    note(project, task, &suite.name, kind, &p);
    p
}

/// Where a run goes that no task owns and no suite describes (a landing check, #702): the
/// project's mode, else the global one, the project's `[remote_runs]`, and nothing of a suite's
/// own.
/// Where a check of landing batch `batch` goes (#3169): its home node while that has room (or is
/// full for less than `[nodes] home_wait`), else as for any landing check. A batch with no home
/// takes the node of its first placement as its home. Under `coordinator_only` too: only this Mac
/// is excluded, not warmth.
pub fn batch_place(d: &Daemon, project: &str, batch: u64) -> Place {
    batch_place_at(d, project, batch, now_ms())
}

/// [`batch_place`] at the given time (what the home's wait is measured against).
pub fn batch_place_at(d: &Daemon, project: &str, batch: u64, now: u64) -> Place {
    use crate::batch_home as bh;
    let data = d.cfg.data_dir.clone();
    let mut left_now: Option<String> = None;
    if let Some(h) = bh::get(&data, project, batch).filter(|h| !h.nid.is_empty()) {
        let (rooms, _) = crate::nodes::rooms_for(d, project, None);
        let full = crate::nodes::rooms_with_full(d, project, None);
        let usable = crate::nodes::usable_nids(d);
        let wait = d
            .nodes
            .cfg(&d.cfg.config_dir)
            .home_wait_s
            .saturating_mul(1000);
        let step = bh::decide(&h, &rooms, &full, &usable, now, wait);
        bh::apply(&data, project, batch, &h, &step, now);
        match step {
            bh::Step::Stay { why, .. } => {
                let p = Place::Node {
                    nid: h.nid,
                    name: h.name,
                    from: Source::Global,
                    why,
                };
                note(project, None, "landing", "check", &p);
                return p;
            }
            bh::Step::Leave { why } => left_now = Some(why),
        }
    }
    let mut p = plain_place(d, project, None);
    let kept = bh::left(&data, project, batch);
    if let Some(l) = &left_now {
        let t = format!("batch left its home: {l}");
        match &mut p {
            Place::Node { why, .. } | Place::GitHub { why, .. } => {
                *why = if why.is_empty() {
                    t
                } else {
                    format!("{t}; {why}")
                }
            }
            Place::Local { why, .. } => *why = format!("{t}; {why}"),
        }
    }
    let homeless = bh::get(&data, project, batch).is_none_or(|h| h.nid.is_empty());
    if let (Place::Node { nid, name, .. }, true) = (&p, homeless) {
        bh::put(&data, project, batch, bh::Home::new(nid, name, now, kept));
    }
    note(project, None, "landing", "check", &p);
    p
}

/// Where a suite run of a landing batch goes when the batch has a host for it (#3876).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BatchSuite {
    /// Place it as any suite run, saying `why` when it left a host.
    AsNow { why: Option<String> },
    /// The host is full but within `[nodes] home_wait`: ask again.
    Full(Place),
    /// It goes there.
    Go(Place),
}

/// The host a suite run of batch `batch` is bound to: the one that showed the red for a rerun
/// (`red`), else the batch's home node. Where the node holds the suite's runner and needs.
/// `None`: nothing binds it (no home, or the suite's own rules keep it off a node).
fn batch_suite_target(
    d: &Daemon,
    project: &str,
    batch: u64,
    suite: &mason_testing::Suite,
    red: Option<&crate::batch_suite::RedHost>,
) -> Option<(Option<String>, String)> {
    use crate::batch_suite::RedKind;
    let red = red.filter(|r| r.kind != RedKind::Mac);
    let f = facts_for(d, project, None, suite);
    if red.is_some_and(|r| r.kind == RedKind::Github) {
        // With overflow off the rerun is placed afresh: GitHub only if the suite needs it.
        return (!f.overflow_off()).then(|| (None, "GitHub".into()));
    }
    if shared_stay(&f).is_some() || f.suite_github_only {
        return None;
    }
    match red {
        Some(r) => {
            let nid = crate::nodes::nid_of_name(d, &r.name).unwrap_or_default();
            Some((Some(nid), r.name.clone()))
        }
        None => crate::batch_home::get(&d.cfg.data_dir, project, batch)
            .filter(|h| !h.nid.is_empty())
            .map(|h| (Some(h.nid), h.name)),
    }
}

/// Does a suite run of the batch go to a node that is bound for it, so it needs no runner unit?
pub fn batch_suite_on_node(
    d: &Daemon,
    project: &str,
    batch: u64,
    suite: &mason_testing::Suite,
    red: Option<&crate::batch_suite::RedHost>,
) -> bool {
    match batch_suite_target(d, project, batch, suite, red) {
        Some((Some(nid), _)) => {
            let (rooms, _) = crate::nodes::rooms_for(d, project, Some(suite));
            let full = crate::nodes::rooms_with_full(d, project, Some(suite));
            rooms.iter().chain(&full).any(|n| n.nid == nid)
        }
        _ => false,
    }
}

/// [`BatchSuite`] for a suite run of landing batch `batch`, at the given time. A first run goes
/// to the batch's home node as its checks do ([`batch_place`]); a rerun of failed tests goes to
/// the host of the run that failed. Either leaves it only as a batch leaves its home: full past
/// `[nodes] home_wait`, unusable, or not taking this suite (a home keeps the batch then).
/// `full_since` is kept by the caller between asks, for a host that is not the home.
pub fn batch_suite_place_at(
    d: &Daemon,
    project: &str,
    batch: u64,
    suite: &mason_testing::Suite,
    red: Option<&crate::batch_suite::RedHost>,
    full_since: &mut Option<u64>,
    now: u64,
) -> BatchSuite {
    use crate::batch_home as bh;
    let as_now = BatchSuite::AsNow { why: None };
    let rerun = red.is_some();
    let Some((nid, name)) = batch_suite_target(d, project, batch, suite, red) else {
        return as_now;
    };
    let Some(nid) = nid else {
        let runs_on = suite
            .runs_on
            .clone()
            .or_else(|| facts_for(d, project, None, suite).project_runs_on);
        return match runs_on.filter(|_| suite.github) {
            Some(runs_on) => BatchSuite::Go(Place::GitHub {
                runs_on,
                from: Source::Global,
                why: "rerun where the red came from: GitHub".into(),
            }),
            None => BatchSuite::AsNow {
                why: Some("rerun left GitHub: it does not take this suite".into()),
            },
        };
    };
    let data = d.cfg.data_dir.clone();
    let home = bh::get(&data, project, batch).filter(|h| h.nid == nid);
    let is_home = home.is_some();
    let h = home.unwrap_or_else(|| bh::Home {
        full_since: *full_since,
        ..bh::Home::new(&nid, &name, now, vec![])
    });
    let (rooms, _) = crate::nodes::rooms_for(d, project, Some(suite));
    let full = crate::nodes::rooms_with_full(d, project, Some(suite));
    let usable = crate::nodes::usable_nids(d);
    // Up, but not for this suite (its OS, needs or a refusal): the home stays the batch's.
    let takes = rooms.iter().chain(&full).any(|n| n.nid == nid);
    if !takes && usable.contains(&nid) {
        return BatchSuite::AsNow {
            why: rerun.then(|| format!("rerun left node {name}: it does not take this suite")),
        };
    }
    let f = facts_for(d, project, None, suite);
    let wait = d
        .nodes
        .cfg(&d.cfg.config_dir)
        .home_wait_s
        .saturating_mul(1000);
    let step = bh::decide(&h, &rooms, &full, &usable, now, wait);
    if is_home {
        bh::apply(&data, project, batch, &h, &step, now);
    }
    match step {
        bh::Step::Stay {
            full_since: since,
            why,
        } => {
            *full_since = since;
            // As a suite run is placed: one that must not come back here waits for a node.
            let bound = f.coordinator_only || f.effective().0 == Mode::Remote;
            let place = Place::Node {
                nid: if bound { wait_nid(&nid) } else { nid },
                name,
                from: Source::Global,
                why: if rerun {
                    format!("rerun where the red came from; {why}")
                } else {
                    why
                },
            };
            if since.is_some() {
                BatchSuite::Full(place)
            } else {
                BatchSuite::Go(place)
            }
        }
        bh::Step::Leave { why } => BatchSuite::AsNow {
            why: Some(format!(
                "{} left its host: {why}",
                if rerun { "rerun" } else { "batch" }
            )),
        },
    }
}

/// `text` before the reason of `p`.
pub(crate) fn prefix_why(p: &mut Place, text: &str) {
    match p {
        Place::Node { why, .. } | Place::GitHub { why, .. } | Place::Local { why, .. } => {
            *why = if why.is_empty() {
                text.to_string()
            } else {
                format!("{text}; {why}")
            }
        }
    }
}

pub fn global_place(d: &Daemon, project: &str) -> Place {
    let p = plain_place(d, project, None);
    note(project, None, "landing", "check", &p);
    p
}

/// Each suite's effective place and where it came from, for `mason config show`.
pub fn config_view(d: &Daemon, project: &str) -> Vec<Value> {
    let Some(pid) = d.project_id_by_name(project) else {
        return vec![];
    };
    d.current_def(pid)
        .testing
        .suites
        .iter()
        .map(|s| {
            let p = decide(&facts_for(d, project, None, s));
            json!({"suite": s.name, "where": match &p { Place::GitHub { .. } => "github", Place::Node { .. } => "node", Place::Local { .. } => "local" },
                   "text": p.text(), "from": p.from().label()})
        })
        .collect()
}

#[cfg(test)]
mod no_room_text_tests {
    use super::{no_room_text, unspoken_for};

    #[test]
    fn a_free_job_that_waiting_requests_will_take_is_not_room_for_another() {
        assert!(unspoken_for(2, 1));
        assert!(!unspoken_for(2, 2));
        assert!(!unspoken_for(1, 3));
        assert!(!unspoken_for(0, 0));
    }

    #[test]
    fn the_reason_joins_the_run_time_notes_and_what_the_nodes_say() {
        assert_eq!(
            no_room_text(&[], Some("node full: every job slot is in use".into())),
            "node full: every job slot is in use"
        );
        assert_eq!(
            no_room_text(
                &["clippy takes 3 min on marmot".into()],
                Some("node full: every job slot is in use".into())
            ),
            "clippy takes 3 min on marmot; node full: every job slot is in use"
        );
        // A node with a free job, left out for its run times: the notes are the reason.
        assert_eq!(
            no_room_text(&["clippy takes 3 min on marmot".into()], None),
            "clippy takes 3 min on marmot"
        );
        // A free job and no note: it still says something.
        assert!(no_room_text(&[], None).contains("reports a free job"));
    }
}

#[cfg(test)]
mod tests {
    /// [`Facts::plain`] on a Linux host, the OS of its `ubuntu-latest` runner, so a run may stay
    /// here whatever machine runs the test. The OS rule itself has its own tests below.
    fn test_plain(global: Mode) -> Facts {
        Facts {
            host_os: crate::nodes::Os::Linux,
            ..Facts::plain(global)
        }
    }

    /// #3062: a `github_only` suite goes to GitHub under every mode, never here or to a node;
    /// without `[remote_runs]` it stays here and says why.
    #[test]
    fn a_github_only_suite_goes_to_github_in_every_mode() {
        for mode in [
            Mode::Local,
            Mode::FavorLocal,
            Mode::FavorRemote,
            Mode::Remote,
        ] {
            let f = Facts {
                suite_github_only: true,
                suite_runs_on: Some("macos-latest".into()),
                ..test_plain(mode)
            };
            match decide(&f) {
                Place::GitHub { runs_on, .. } => assert_eq!(runs_on, "macos-latest", "{mode:?}"),
                other => panic!("{mode:?}: {other:?}"),
            }
            let f = Facts {
                project_runs_on: None,
                ..f
            };
            match decide(&f) {
                Place::Local { why, .. } => assert!(why.contains("github_only"), "{why}"),
                other => panic!("{mode:?} without remote_runs: {other:?}"),
            }
        }
    }

    fn load(held: Option<&str>, free: u32, waiting: u32, oldest_s: u64) -> LocalLoad {
        LocalLoad {
            held: held.map(String::from),
            free: BTreeMap::from([("compile".to_string(), free)]),
            waiting,
            oldest_wait_ms: oldest_s * 1000,
            exclusive_waiting: None,
        }
    }

    fn favor_local(load: LocalLoad, github_room: bool) -> Facts {
        Facts {
            task: Some(Mode::FavorLocal),
            spill: Some(Spill {
                load,
                github_room,
                spill_after_ms: 120_000,
            }),
            ..test_plain(Mode::Local)
        }
    }

    fn favor_remote(local: LocalLoad, remote: RemoteLoad) -> Facts {
        Facts {
            task: Some(Mode::FavorRemote),
            remote_spill: Some(RemoteSpill {
                local,
                remote,
                queue_max: 4,
                spill_after_s: 120,
            }),
            ..test_plain(Mode::Local)
        }
    }

    fn remote_load(
        free: u32,
        waiting: u32,
        queued: Option<u32>,
        pickup: Option<u64>,
    ) -> RemoteLoad {
        RemoteLoad {
            pool_free: free,
            pool_waiting: waiting,
            account_queued: queued,
            recent_pickup_s: pickup,
        }
    }

    /// #833: the pure favor-remote table.
    #[test]
    fn favor_remote_spills_only_when_github_is_overloaded_and_this_machine_has_room() {
        let heat = Some("held for heat (die 99 °C)");
        let rows: Vec<(&str, LocalLoad, RemoteLoad, bool)> = vec![
            (
                "GitHub room",
                load(None, 2, 0, 0),
                remote_load(3, 0, Some(1), Some(10)),
                false,
            ),
            (
                "pool full, waiters, local room",
                load(None, 2, 0, 0),
                remote_load(0, 2, None, None),
                true,
            ),
            (
                "pool full, no waiters",
                load(None, 2, 0, 0),
                remote_load(0, 0, None, None),
                false,
            ),
            (
                "pool full, local hold",
                load(heat, 2, 0, 0),
                remote_load(0, 2, None, None),
                false,
            ),
            (
                "pool full, local slot taken",
                load(None, 0, 0, 0),
                remote_load(0, 2, None, None),
                false,
            ),
            (
                "account queue over max, local room",
                load(None, 1, 0, 0),
                remote_load(2, 0, Some(5), None),
                true,
            ),
            (
                "account queue at max",
                load(None, 1, 0, 0),
                remote_load(2, 0, Some(4), None),
                false,
            ),
            (
                "slow pickups, local room",
                load(None, 1, 0, 0),
                remote_load(2, 0, None, Some(300)),
                true,
            ),
            (
                "slow pickups, local hold",
                load(heat, 1, 0, 0),
                remote_load(2, 0, None, Some(300)),
                false,
            ),
        ];
        for (name, l, r, local) in rows {
            let got = decide(&favor_remote(l, r));
            assert_eq!(!got.is_github(), local, "{name}: {}", got.text());
        }
    }

    #[test]
    fn a_favor_remote_placement_says_why() {
        let t = decide(&favor_remote(
            load(None, 1, 0, 0),
            remote_load(0, 19, None, None),
        ))
        .text();
        assert!(
            t.contains(
                "favor-remote, the runner pool is full with 19 waiting; this machine had room"
            ),
            "{t}"
        );
        let t = decide(&favor_remote(
            load(None, 1, 0, 0),
            remote_load(2, 0, Some(19), None),
        ))
        .text();
        assert!(t.contains("GitHub had 19 queued"), "{t}");
        let t = decide(&favor_remote(
            load(None, 1, 0, 0),
            remote_load(2, 0, None, None),
        ))
        .text();
        assert!(t.contains("favor-remote, GitHub had room"), "{t}");
    }

    #[test]
    fn pickup_median_of_the_last_runs() {
        assert_eq!(crate::remote::median_pickup(&[]), None);
        assert_eq!(crate::remote::median_pickup(&[500, 10, 30]), Some(30));
    }

    /// `overflow = false`: no load of this machine sends a `favor-local` run to GitHub.
    #[test]
    fn with_overflow_off_every_load_stays_here() {
        let exclusive = LocalLoad {
            exclusive_waiting: Some("gate".into()),
            ..load(None, 2, 0, 0)
        };
        let rows = [
            (
                load(Some("held for heat (die 99 °C)"), 2, 0, 0),
                "the hold to end",
            ),
            (
                load(Some("held for CPU (100% busy, limit 85%)"), 2, 0, 0),
                "the hold to end",
            ),
            (load(None, 0, 3, 5), "a compile slot"),
            (load(None, 1, 1, 121), "a compile slot"),
            (exclusive, "the exclusive request (gate) to finish"),
        ];
        for (l, waits) in rows {
            let on = favor_local(l, true);
            assert!(decide(&on).is_github(), "{:?}", decide(&on));
            let off = Facts {
                overflow: false,
                ..on
            };
            let p = decide(&off);
            assert!(!p.is_off_machine(), "{p:?}");
            let t = p.text();
            assert!(
                t.contains("overflow to GitHub is off") && t.contains(waits),
                "{t}"
            );
            for p in [in_held_slot(&off), landing_here(&off)]
                .into_iter()
                .flatten()
            {
                assert!(!p.is_off_machine(), "{p:?}");
            }
        }
        // The setting is `favor-local`'s only.
        let remote = Facts {
            task: Some(Mode::Remote),
            overflow: false,
            ..favor_local(load(None, 2, 0, 0), true)
        };
        assert!(decide(&remote).is_github());
    }

    #[test]
    fn with_overflow_off_github_still_takes_what_only_it_can() {
        let off = || Facts {
            overflow: false,
            host_os: crate::nodes::Os::Macos,
            ..favor_local(load(Some("held for heat (die 99 °C)"), 0, 3, 500), true)
        };
        let only = Facts {
            suite_github_only: true,
            ..off()
        };
        assert!(decide(&only).is_github());
        for label in ["windows-2022", "ubuntu-latest"] {
            let f = Facts {
                suite_runs_on: Some(label.into()),
                ..off()
            };
            assert!(decide(&f).is_github(), "{label}: {:?}", decide(&f));
        }
        let mac = Facts {
            suite_runs_on: Some("macos-latest".into()),
            ..off()
        };
        assert!(!decide(&mac).is_off_machine(), "{:?}", decide(&mac));
        // A node with room still takes it, even where GitHub is preferred.
        for prefer_github in [false, true] {
            let f = Facts {
                nodes: vec![room("marmot", 2, true, None)],
                prefer_github,
                ..off()
            };
            assert!(
                matches!(decide(&f), Place::Node { ref name, .. } if name == "marmot"),
                "{:?}",
                decide(&f)
            );
        }
    }

    #[test]
    fn with_overflow_off_a_waiting_run_is_not_moved_to_github() {
        let here = Place::Local {
            why: "favor-local, 1 compile slot free".into(),
            from: Source::Task,
        };
        let placed_at = 1_000_000;
        let held = favor_local(load(Some("held for heat (die 99 °C)"), 0, 1, 0), true);
        let off = Facts {
            overflow: false,
            ..held.clone()
        };
        let now = placed_at + 130_000;
        let prev = (here.clone(), placed_at);
        let moved = keep_or_move(&prev, now, &held).expect("placed");
        assert!(moved.is_github(), "{moved:?}");
        assert_eq!(keep_or_move(&prev, now, &off), Some(here));
        // A move made before the setting was turned off is decided afresh.
        assert_eq!(keep_or_move(&(moved, placed_at), now, &off), None);
    }

    /// #832: the pure favor-local table.
    #[test]
    fn favor_local_spills_only_when_overloaded_and_github_has_room() {
        let heat = Some("held for heat (die 99 °C)");
        let rows: Vec<(&str, LocalLoad, bool, bool)> = vec![
            ("hold, GitHub room", load(heat, 2, 0, 0), true, true),
            ("hold, GitHub full", load(heat, 2, 0, 0), false, false),
            ("slots free", load(None, 2, 0, 0), true, false),
            ("slots full, waiters, room", load(None, 0, 3, 5), true, true),
            (
                "slots full, waiters, GitHub full",
                load(None, 0, 3, 5),
                false,
                false,
            ),
            (
                "slots full, nobody waiting",
                load(None, 0, 0, 0),
                true,
                false,
            ),
            (
                "oldest wait over spill_after",
                load(None, 1, 1, 121),
                true,
                true,
            ),
            (
                "oldest wait under spill_after",
                load(None, 1, 1, 119),
                true,
                false,
            ),
        ];
        for (name, l, room, remote) in rows {
            let got = decide(&favor_local(l, room));
            assert_eq!(got.is_github(), remote, "{name}: {got:?}");
        }
        // A project without [remote_runs] stays here, however loaded.
        let f = Facts {
            project_runs_on: None,
            ..favor_local(load(heat, 0, 3, 500), true)
        };
        assert!(!decide(&f).is_github());
    }

    #[test]
    fn a_run_stays_in_the_slot_it_holds_here() {
        let cpu = Some("held for CPU (100% busy, limit 85%)");
        // Every load of ours that sends another run to GitHub leaves this one here.
        for l in [
            load(cpu, 0, 3, 500),
            load(None, 0, 3, 0),
            load(None, 1, 1, 500),
        ] {
            let f = favor_local(l, true);
            assert!(decide(&f).is_github(), "{:?}", decide(&f));
            let p = in_held_slot(&f).expect("stays");
            assert!(!p.is_off_machine());
            assert!(p.text().contains("already holds a slot here"), "{p:?}");
            // So does a landing's, slot or none: it goes to the front of the line.
            let p = landing_here(&f).expect("a landing stays");
            assert!(!p.is_off_machine() && p.text().contains("landing"), "{p:?}");
        }
        // Heat still sends it away, and so does what the suite itself needs or another mode.
        let hot = favor_local(load(Some("held for heat (die 99 °C)"), 1, 0, 0), true);
        assert!(in_held_slot(&hot).is_none() && landing_here(&hot).is_none());
        assert!(decide(&hot).is_github());
        // And only while GitHub has room: with none, it queues here.
        let hot_full = favor_local(load(Some("held for heat (die 99 °C)"), 1, 0, 0), false);
        assert!(!decide(&hot_full).is_off_machine());
        let windows = Facts {
            suite_runs_on: Some("windows-2022".into()),
            ..favor_local(load(cpu, 0, 3, 500), true)
        };
        assert!(in_held_slot(&windows).is_none() && landing_here(&windows).is_none());
        let only = Facts {
            suite_github_only: true,
            ..favor_local(load(cpu, 0, 3, 500), true)
        };
        assert!(in_held_slot(&only).is_none());
        let remote = Facts {
            task: Some(Mode::Remote),
            ..favor_local(load(cpu, 0, 3, 500), true)
        };
        assert!(in_held_slot(&remote).is_none());
    }

    #[test]
    fn a_landing_overflows_to_a_node_only_when_this_machine_is_full() {
        let node = NodeRoom {
            nid: "n1".into(),
            name: "marmot".into(),
            free: 2,
            ..Default::default()
        };
        let suites = |test_suite: u32, compile: u32| LocalLoad {
            free: BTreeMap::from([
                ("test-suite".to_string(), test_suite),
                ("compile".to_string(), compile),
            ]),
            ..Default::default()
        };
        let with = |l: LocalLoad| Facts {
            nodes: vec![node.clone()],
            ..favor_local(l, true)
        };
        let goes = |f: &Facts| landing_overflow(f).map(|(n, _)| n.name);
        let marmot = Some("marmot".to_string());
        assert_eq!(goes(&with(suites(0, 3))), marmot);
        // A free slot of its own keeps it here: a busy `compile`, or others waiting, do not count.
        assert_eq!(goes(&with(suites(1, 0))), None);
        assert_eq!(goes(&with(load(None, 1, 3, 500))), None);
        assert_eq!(goes(&with(load(None, 0, 0, 0))), marmot);
        let cpu = Some("held for CPU (100% busy, limit 85%)");
        assert_eq!(goes(&with(load(cpu, 2, 0, 0))), marmot);
        // No node with room, a suite that must stay, and another mode: as before.
        let full = with(suites(0, 0));
        let none = Facts {
            nodes: vec![],
            ..full.clone()
        };
        assert_eq!(goes(&none), None);
        let stays = Facts {
            suite_remote: false,
            ..full.clone()
        };
        assert_eq!(goes(&stays), None);
        let local = Facts {
            task: Some(Mode::Local),
            ..full
        };
        assert_eq!(goes(&local), None);
    }

    #[test]
    fn a_favor_local_placement_says_why() {
        let t = decide(&favor_local(
            load(Some("held for heat (die 99 °C)"), 2, 0, 0),
            true,
        ))
        .text();
        assert!(
            t.contains("favor-local, this machine held for heat (die 99 °C)"),
            "{t}"
        );
        let t = decide(&favor_local(load(None, 2, 0, 0), true)).text();
        assert!(t.contains("favor-local, 2 compile slots free"), "{t}");
        let t = decide(&favor_local(load(None, 0, 2, 0), false)).text();
        assert!(t.contains("GitHub is full too"), "{t}");
    }

    /// #832: a run queued here moves once its wait passes `spill_after` while a hold is active
    /// and GitHub has room; the clock is a fixed number.
    #[test]
    fn a_queued_local_run_moves_when_its_wait_passes_spill_after_under_a_hold() {
        let here = Place::Local {
            why: "favor-local, 1 compile slot free".into(),
            from: Source::Task,
        };
        let placed_at = 1_000_000;
        let prev = (here.clone(), placed_at);
        let heat = Some("held for heat (die 99 °C)");
        let f = |l, room| favor_local(l, room);
        // Under spill_after: stays.
        assert_eq!(
            keep_or_move(&prev, placed_at + 100_000, &f(load(heat, 0, 1, 0), true)),
            Some(here.clone())
        );
        // Over it, held, GitHub room: moves.
        let moved =
            keep_or_move(&prev, placed_at + 130_000, &f(load(heat, 0, 1, 0), true)).unwrap();
        assert!(moved.is_github(), "{moved:?}");
        // Over it but no hold, or GitHub full: stays.
        assert_eq!(
            keep_or_move(&prev, placed_at + 130_000, &f(load(None, 0, 1, 0), true)),
            Some(here.clone())
        );
        assert_eq!(
            keep_or_move(&prev, placed_at + 130_000, &f(load(heat, 0, 1, 0), false)),
            Some(here)
        );
        // A placement on GitHub stands; an old one is decided afresh.
        let gh = (moved.clone(), placed_at);
        assert_eq!(
            keep_or_move(&gh, placed_at + 1, &f(load(None, 2, 0, 0), true)),
            Some(moved)
        );
        assert_eq!(
            keep_or_move(
                &gh,
                placed_at + STICKY_MS + 1,
                &f(load(None, 2, 0, 0), true)
            ),
            None
        );
    }

    #[test]
    fn a_load_is_built_from_a_scheduler_reading() {
        let r = crate::sched::LoadReading {
            used: BTreeMap::from([("compile".to_string(), 2)]),
            limits: BTreeMap::from([("compile".to_string(), 2), ("test-suite".to_string(), 4)]),
            waiting: vec![
                (vec!["compile".to_string()], 7_000),
                (vec!["test-suite".to_string()], 99_000),
            ],
            held: None,
            ..Default::default()
        };
        let l = LocalLoad::from_reading(&r, &["compile".to_string()]);
        assert_eq!(
            (l.free["compile"], l.waiting, l.oldest_wait_ms),
            (0, 1, 7_000)
        );
    }

    #[test]
    fn a_landing_run_is_remembered_once_with_where_it_ran() {
        note_landing_run("p733", "b9-u-unit", "unit", "ran on this Mac");
        note_landing_run(
            "p733",
            "b9-u-unit",
            "unit",
            "ran on GitHub (ubuntu-latest), run http://x/1",
        );
        let mine: Vec<Value> = landing_runs()
            .into_iter()
            .filter(|r| r["project"] == "p733")
            .collect();
        assert_eq!(mine.len(), 1, "{mine:?}");
        assert!(mine[0]["where"]
            .as_str()
            .unwrap()
            .contains("run http://x/1"));
    }

    use super::*;

    fn row(name: &str, f: Facts, want: Place) {
        assert_eq!(decide(&f), want, "{name}");
    }

    fn local(why: &str, from: Source) -> Place {
        Place::Local {
            why: why.into(),
            from,
        }
    }

    fn gh(r: &str, from: Source) -> Place {
        Place::GitHub {
            runs_on: r.into(),
            from,
            why: String::new(),
        }
    }

    /// The two questions `decide` asks: the rules that keep a run on this machine are the same
    /// for every off-machine target, and what is left is where it goes.
    #[test]
    fn a_run_that_may_not_leave_stays_and_one_that_may_goes_off_machine() {
        let ok = || Facts {
            project_runs_on: Some("ubuntu-latest".into()),
            ..test_plain(Mode::Remote)
        };
        assert_eq!(may_leave(&ok()).map(String::as_str), Ok("ubuntu-latest"));
        let rows: Vec<(&str, Facts, &str)> = vec![
            (
                "no [remote_runs]",
                Facts {
                    project_runs_on: None,
                    ..ok()
                },
                "no [remote_runs]",
            ),
            (
                "remote = false",
                Facts {
                    suite_remote: false,
                    ..ok()
                },
                "remote = false",
            ),
            (
                "device",
                Facts {
                    device: true,
                    ..ok()
                },
                "leases a device",
            ),
            (
                "exclusive",
                Facts {
                    exclusive: true,
                    ..ok()
                },
                "`exclusive`",
            ),
            (
                "setup failed",
                Facts {
                    setup_failed: Some("no token".into()),
                    ..ok()
                },
                "setup check failed: no token",
            ),
        ];
        for (name, f, want) in rows {
            let why = may_leave(&f).expect_err(name);
            assert!(why.contains(want), "{name}: {why}");
            let got = decide(&f);
            assert!(!got.is_off_machine(), "{name}: {got:?}");
            assert_eq!(got.text(), format!("on this Mac: {why}"), "{name}");
            assert_eq!(got.from(), Source::Suite, "{name}");
        }
        let got = decide(&ok());
        assert!(got.is_off_machine() && got.is_github(), "{got:?}");
    }

    fn room(name: &str, free: u32, warm: bool, die: Option<f32>) -> NodeRoom {
        NodeRoom {
            nid: format!("id-{name}"),
            name: name.into(),
            free,
            warm,
            die_c: die,
            ..Default::default()
        }
    }

    fn node_name(p: &Place) -> Option<&str> {
        match p {
            Place::Node { name, .. } => Some(name),
            _ => None,
        }
    }

    /// The best of several nodes is the same whatever order they are listed in.
    #[test]
    fn the_best_node_is_warm_then_freer_then_cooler_then_by_name() {
        let a = room("a", 2, false, Some(70.0));
        let b = room("b", 2, true, Some(90.0));
        let c = room("c", 3, false, Some(60.0));
        let d = room("d", 2, false, Some(50.0));
        assert_eq!(
            best_node(&[a.clone(), b.clone(), c.clone()]).unwrap().name,
            "b"
        );
        assert_eq!(best_node(&[a.clone(), c.clone()]).unwrap().name, "c");
        assert_eq!(best_node(&[a.clone(), d.clone()]).unwrap().name, "d");
        let x = room("x", 2, false, None);
        let y = room("y", 2, false, None);
        assert_eq!(best_node(&[y, x]).unwrap().name, "x");
        assert!(best_node(&[]).is_none());
    }

    /// Nodes join the decision: with none, nothing changes (the tables above); with one, the
    /// modes mean "off this machine".
    #[test]
    fn a_node_with_room_is_chosen_before_github_and_the_rules_that_keep_a_run_here_still_hold() {
        let node = |f: Facts| decide(&f);
        let with = |mode: Mode| Facts {
            nodes: vec![room("studio", 2, false, None)],
            ..test_plain(mode)
        };
        // `remote`: a node, with the project having a `[remote_runs]` or not.
        assert_eq!(node_name(&node(with(Mode::Remote))), Some("studio"));
        let no_github = Facts {
            project_runs_on: None,
            ..with(Mode::Remote)
        };
        let p = node(no_github);
        assert_eq!(node_name(&p), Some("studio"), "{p:?}");
        assert_eq!(p.text(), "on node studio, from the global switch");
        // `prefer = "github"` puts GitHub first, when the project has it.
        let pg = Facts {
            prefer_github: true,
            ..with(Mode::Remote)
        };
        assert!(node(pg).is_github());
        let pg_none = Facts {
            prefer_github: true,
            project_runs_on: None,
            ..with(Mode::Remote)
        };
        assert_eq!(node_name(&node(pg_none)), Some("studio"));
        // A failed GitHub setup check does not stand in a node's way, and sends GitHub nowhere.
        let setup = Facts {
            setup_failed: Some("x".into()),
            prefer_github: true,
            ..with(Mode::Remote)
        };
        assert_eq!(node_name(&node(setup)), Some("studio"));
        // What keeps a run here keeps it from a node too, with the same words.
        for (name, f, want) in [
            (
                "remote = false",
                Facts {
                    suite_remote: false,
                    ..with(Mode::Remote)
                },
                "the suite says remote = false",
            ),
            (
                "device",
                Facts {
                    device: true,
                    ..with(Mode::Remote)
                },
                "leases a device",
            ),
            (
                "exclusive",
                Facts {
                    exclusive: true,
                    ..with(Mode::Remote)
                },
                "`exclusive`",
            ),
        ] {
            let p = node(f);
            assert!(!p.is_off_machine(), "{name}: {p:?}");
            assert!(p.text().contains(want), "{name}: {}", p.text());
        }
        // `local` is here, nodes or not.
        let p = node(with(Mode::Local));
        assert_eq!(p.text(), "on this Mac: the global switch is off");
    }

    #[test]
    fn the_balancing_modes_send_to_a_node_before_github() {
        let rooms = vec![room("studio", 1, false, None)];
        // favor-local: here until overloaded, then a node.
        let calm = Facts {
            nodes: rooms.clone(),
            ..favor_local(load(None, 2, 0, 0), true)
        };
        assert!(!decide(&calm).is_off_machine(), "{:?}", decide(&calm));
        let busy = Facts {
            nodes: rooms.clone(),
            ..favor_local(load(Some("held for heat (die 99 °C)"), 2, 0, 0), true)
        };
        let p = decide(&busy);
        assert_eq!(node_name(&p), Some("studio"), "{p:?}");
        assert!(p.text().contains("favor-local") && p.text().contains("held for heat"));
        // ... and GitHub first when the owner prefers it and it has room.
        let busy_gh = Facts {
            prefer_github: true,
            ..busy.clone()
        };
        assert!(decide(&busy_gh).is_github());
        let busy_no_gh = Facts {
            prefer_github: true,
            ..favor_local(load(Some("held for heat (die 99 °C)"), 2, 0, 0), false)
        };
        let busy_no_gh = Facts {
            nodes: rooms.clone(),
            ..busy_no_gh
        };
        assert_eq!(node_name(&decide(&busy_no_gh)), Some("studio"));
        // favor-remote: a node, and the words say so.
        let fr = Facts {
            nodes: rooms.clone(),
            ..favor_remote(load(None, 2, 0, 0), remote_load(4, 0, None, None))
        };
        let p = decide(&fr);
        assert_eq!(node_name(&p), Some("studio"), "{p:?}");
        assert!(
            p.text().contains("favor-remote, node studio had room"),
            "{}",
            p.text()
        );
        // A node-only project (no `[remote_runs]`) weighs the load of this machine all the same.
        let only = Facts {
            project_runs_on: None,
            nodes: rooms,
            ..favor_local(load(Some("held for heat (die 99 °C)"), 2, 0, 0), false)
        };
        assert_eq!(node_name(&decide(&only)), Some("studio"));
    }

    /// #1150: no `[remote_runs]` and a mode of its own: nodes are the only place off this
    /// machine, and `remote` never runs here.
    #[test]
    fn a_nodes_only_project_goes_to_a_node_or_waits_and_never_to_github() {
        let only = |mode: Mode, nodes: Vec<NodeRoom>| Facts {
            project: Some(mode),
            project_runs_on: None,
            nodes,
            ..test_plain(Mode::Local)
        };
        let studio = || vec![room("studio", 2, false, None)];
        // `remote` with room: that node, marked so that a refusal waits instead of running here.
        let p = decide(&only(Mode::Remote, studio()));
        assert_eq!(node_name(&p), Some("studio"), "{p:?}");
        assert!(
            matches!(&p, Place::Node { nid, .. } if wait_for(nid) == Some("id-studio")),
            "{p:?}"
        );
        assert!(!p.waits_for_node());
        assert_eq!(p.text(), "on node studio, from the project");
        // `remote` with none: waits, and GitHub is not a target even when it is preferred.
        let p = decide(&Facts {
            prefer_github: true,
            ..only(Mode::Remote, vec![])
        });
        assert!(
            p.waits_for_node() && p.is_off_machine() && !p.is_github(),
            "{p:?}"
        );
        assert_eq!(
            p.text(),
            "on a node, once one has room, from the project: no node has room yet; this project has no GitHub setup"
        );
        // The balancing modes with no node run here and say why.
        for mode in [Mode::FavorRemote, Mode::FavorLocal] {
            let p = decide(&only(mode, vec![]));
            assert!(!p.is_off_machine(), "{p:?}");
            assert!(
                p.text()
                    .contains("no node had room; this project has no GitHub setup"),
                "{}",
                p.text()
            );
        }
        // With a node, `favor-remote` takes it (and may come back: not marked to wait).
        let p = decide(&only(Mode::FavorRemote, studio()));
        assert!(
            matches!(&p, Place::Node { nid, .. } if nid == "id-studio"),
            "{p:?}"
        );
        // What keeps a run here keeps it here whatever the mode and the nodes.
        for mode in Mode::ALL {
            for nodes in [vec![], studio()] {
                let p = decide(&Facts {
                    device: true,
                    ..only(mode, nodes)
                });
                assert!(!p.is_off_machine(), "{mode:?}: {p:?}");
                if mode != Mode::Local {
                    assert!(p.text().contains("leases a device"), "{}", p.text());
                }
            }
        }
        // A task's own choice wins over the project's mode, either way.
        let p = decide(&Facts {
            task: Some(Mode::Remote),
            ..only(Mode::Local, vec![])
        });
        assert!(p.waits_for_node(), "{p:?}");
        let p = decide(&Facts {
            task: Some(Mode::Local),
            ..only(Mode::Remote, studio())
        });
        assert!(!p.is_off_machine(), "{p:?}");
        // No mode of its own: the global switch alone never makes it wait.
        let p = decide(&Facts {
            project_runs_on: None,
            ..test_plain(Mode::Remote)
        });
        assert_eq!(
            p.text(),
            "on this Mac: the project has no [remote_runs] section"
        );
    }

    /// #1150: where the mode is written, with and without `[remote_runs]`.
    #[test]
    fn a_project_mode_is_written_to_remote_runs_or_to_placement() {
        let edit = |text: &str, to: Option<Mode>| {
            let mut doc: DocumentMut = text.parse().unwrap();
            edit_project_mode(&mut doc, to).unwrap();
            doc.to_string()
        };
        let t = edit("# mine\npath = \"/r\"\n", Some(Mode::Remote));
        assert!(
            t.contains("# mine") && t.contains("[placement]\nmode = \"remote\""),
            "{t}"
        );
        let t = edit(&t, None);
        assert!(!t.contains("placement") && t.contains("# mine"), "{t}");
        let t = edit(
            "[remote_runs]\nkind = \"github-actions\"\n",
            Some(Mode::Local),
        );
        assert!(
            t.contains("mode = \"local\"") && !t.contains("placement"),
            "{t}"
        );
        // "Follow MASON" leaves no mode behind in either place.
        let t = edit(
            "[remote_runs]\nfallback = \"local\"\n[placement]\nmode = \"remote\"\n",
            None,
        );
        assert!(!t.contains("mode") && !t.contains("fallback"), "{t}");
    }

    #[test]
    fn a_node_placement_is_off_machine_and_says_so() {
        let n = |why: &str| Place::Node {
            nid: "n1".into(),
            name: "studio".into(),
            from: Source::Global,
            why: why.into(),
        };
        assert!(n("").is_off_machine() && !n("").is_github());
        assert_eq!(n("").text(), "on node studio, from the global switch");
        assert_eq!(
            n("room").text(),
            "on node studio, from the global switch: room"
        );
        assert_eq!(n("").from(), Source::Global);
        assert!(!local("x", Source::Global).is_off_machine());
        assert!(gh("m", Source::Global).is_off_machine());
    }

    #[test]
    fn a_linux_or_windows_suite_never_stays_on_a_host_of_another_os() {
        use crate::nodes::Os;
        // On a Mac, an ubuntu or windows suite goes to GitHub and says why.
        for r in ["ubuntu-latest", "windows-2022"] {
            let f = Facts {
                host_os: Os::Macos,
                suite_runs_on: Some(r.into()),
                ..test_plain(Mode::Remote)
            };
            match decide(&f) {
                Place::GitHub { runs_on, why, .. } => {
                    assert_eq!(runs_on, r);
                    assert!(why.contains("which this machine cannot give"), "{why}");
                }
                other => panic!("{r} on a Mac: {other:?}"),
            }
        }
        // On a host of the suite's own OS the rule says nothing: the plain decision stands.
        let f = Facts {
            host_os: Os::Linux,
            ..test_plain(Mode::Remote)
        };
        assert_eq!(decide(&f), gh("ubuntu-latest", Source::Global));
        // A macOS suite is never moved by the rule, on a Mac or elsewhere.
        for host in [Os::Macos, Os::Linux] {
            let f = Facts {
                host_os: host,
                project_runs_on: Some("macos-latest".into()),
                ..test_plain(Mode::Remote)
            };
            assert_eq!(decide(&f), gh("macos-latest", Source::Global), "{host:?}");
        }
    }

    #[test]
    fn favor_local_asks_this_machine_before_the_projects_default_linux_runner() {
        use crate::nodes::Os;
        // No node can take it (none is given), and this Mac has room: it runs here.
        let mac = || Facts {
            host_os: Os::Macos,
            ..test_plain(Mode::FavorLocal)
        };
        assert!(
            matches!(decide(&mac()), Place::Local { .. }),
            "{:?}",
            decide(&mac())
        );
        // A suite that names a Linux runner itself still needs one.
        let own = Facts {
            suite_runs_on: Some("ubuntu-latest".into()),
            ..mac()
        };
        assert!(decide(&own).is_github(), "{:?}", decide(&own));
        // The other modes keep the default runner.
        for m in [Mode::Remote, Mode::FavorRemote] {
            let f = Facts {
                host_os: Os::Macos,
                ..test_plain(m)
            };
            assert!(decide(&f).is_github(), "{:?}", decide(&f));
        }
    }

    #[test]
    fn a_suite_that_must_stay_here_is_not_moved_by_the_projects_linux_runner() {
        use crate::nodes::Os;
        // `remote = false` on a Mac, the project's runner an ubuntu one: the suite stays.
        let f = Facts {
            host_os: Os::Macos,
            suite_remote: false,
            ..test_plain(Mode::Remote)
        };
        assert!(
            matches!(decide(&f), Place::Local { .. }),
            "{:?}",
            decide(&f)
        );
    }

    #[test]
    fn the_daemon_fills_the_host_os_from_the_machine() {
        assert_eq!(Facts::plain(Mode::Remote).host_os, crate::nodes::host_os());
    }

    #[test]
    fn the_decision_table() {
        let on = || test_plain(Mode::Remote);
        let off = || test_plain(Mode::Local);
        row("global on", on(), gh("ubuntu-latest", Source::Global));
        row(
            "global off",
            off(),
            local("the global switch is off", Source::Global),
        );
        row(
            "task remote beats global off",
            Facts {
                task: Some(Mode::Remote),
                ..off()
            },
            gh("ubuntu-latest", Source::Task),
        );
        row(
            "task local beats global on",
            Facts {
                task: Some(Mode::Local),
                ..on()
            },
            local("the task asked to run here", Source::Task),
        );
        row(
            "task none follows global",
            Facts { task: None, ..on() },
            gh("ubuntu-latest", Source::Global),
        );
        row(
            "project beats global",
            Facts {
                project: Some(Mode::Local),
                ..on()
            },
            local("the project's mode is local", Source::Project),
        );
        row(
            "project remote beats global local",
            Facts {
                project: Some(Mode::Remote),
                ..off()
            },
            gh("ubuntu-latest", Source::Project),
        );
        row(
            "task beats project",
            Facts {
                task: Some(Mode::Remote),
                project: Some(Mode::Local),
                ..off()
            },
            gh("ubuntu-latest", Source::Task),
        );
        row(
            "suite runs_on",
            Facts {
                suite_runs_on: Some("macos-15".into()),
                ..on()
            },
            gh("macos-15", Source::Global),
        );
        row(
            "suite remote = false",
            Facts {
                suite_remote: false,
                ..on()
            },
            local("the suite says remote = false", Source::Suite),
        );
        row(
            "task remote, suite remote = false",
            Facts {
                task: Some(Mode::Remote),
                suite_remote: false,
                ..off()
            },
            local("the suite says remote = false", Source::Suite),
        );
        row(
            "device environment",
            Facts {
                device: true,
                ..on()
            },
            local(
                "its environment leases a device, simulator or emulator",
                Source::Suite,
            ),
        );
        row(
            "exclusive",
            Facts {
                exclusive: true,
                ..on()
            },
            local(
                "it uses `exclusive`, which only this machine can give",
                Source::Suite,
            ),
        );
        row(
            "setup check failed",
            Facts {
                setup_failed: Some("no runner".into()),
                ..on()
            },
            local(
                "the project's remote setup check failed: no runner",
                Source::Suite,
            ),
        );
    }

    /// Every (global, project, task) combination: the most specific set level wins, a project
    /// without `[remote_runs]` is local, and the favor modes balance (for now: favor-local here,
    /// favor-remote on GitHub).
    #[test]
    fn every_combination_of_the_three_levels() {
        let opts: Vec<Option<Mode>> = std::iter::once(None)
            .chain(Mode::ALL.iter().map(|m| Some(*m)))
            .collect();
        for g in Mode::ALL {
            for p in &opts {
                for t in &opts {
                    let f = Facts {
                        task: *t,
                        project: *p,
                        ..test_plain(g)
                    };
                    let want = t.or(*p).unwrap_or(g);
                    let src = if t.is_some() {
                        Source::Task
                    } else if p.is_some() {
                        Source::Project
                    } else {
                        Source::Global
                    };
                    let got = decide(&f);
                    let name = format!("global {g:?} project {p:?} task {t:?}");
                    match want {
                        Mode::Local | Mode::FavorLocal => {
                            assert!(!got.is_github(), "{name}: {got:?}");
                        }
                        Mode::Remote | Mode::FavorRemote => {
                            assert!(got.is_github(), "{name}: {got:?}");
                        }
                    }
                    assert_eq!(got.from(), src, "{name}");
                    // A project with no [remote_runs] is local, whatever the mode says.
                    let none = decide(&Facts {
                        project_runs_on: None,
                        ..f
                    });
                    assert!(!none.is_github(), "{name} without [remote_runs]: {none:?}");
                }
            }
        }
    }

    #[test]
    fn a_balanced_run_says_why_it_went_where_it_did() {
        let fr = Facts {
            task: Some(Mode::FavorRemote),
            ..test_plain(Mode::Local)
        };
        assert!(decide(&fr).text().contains("favor-remote, GitHub had room"));
        let fl = Facts {
            task: Some(Mode::FavorLocal),
            ..test_plain(Mode::Remote)
        };
        assert!(decide(&fl)
            .text()
            .contains("favor-local, this machine had room"));
    }

    #[test]
    fn the_old_values_still_read() {
        assert_eq!(Mode::parse("github"), Some(Mode::Remote));
        assert_eq!(Mode::parse("local"), Some(Mode::Local));
        assert_eq!(Mode::parse("favor-remote"), Some(Mode::FavorRemote));
        assert_eq!(Mode::parse("default"), None);
        assert_eq!(
            parse_default("mode = \"favor-local\""),
            Ok(Mode::FavorLocal)
        );
        // `mode` wins over a leftover `default`.
        assert_eq!(
            parse_default("default = \"github\"\nmode = \"local\"\n"),
            Ok(Mode::Local)
        );
        assert!(parse_default("mode = \"sometimes\"").is_err());
    }

    #[test]
    fn the_switch_file_parses() {
        assert_eq!(parse_default(""), Ok(Mode::Local));
        assert_eq!(parse_default("default = \"github\""), Ok(Mode::Remote));
        assert!(parse_default("default = \"yes\"").is_err());
    }

    #[test]
    fn toggling_keeps_comments_and_other_keys() {
        let old = "# my note\nextra = 1 # keep\ndefault = \"local\"\n";
        let mut doc: DocumentMut = old.parse().unwrap();
        doc["mode"] = value("remote");
        doc["changed_by"] = value("me");
        let t = doc.to_string();
        assert!(t.contains("# my note") && t.contains("extra = 1 # keep"));
        assert_eq!(parse_default(&t), Ok(Mode::Remote));
    }

    /// A run that would hold slots here has room only with no hold active and a free unit of each
    /// slot; a covered run (its caller holds the slots) is not counted against its own use.
    #[test]
    fn room_needs_no_hold_and_a_free_unit_of_each_slot() {
        use crate::sched::LoadReading;
        let uses = BTreeMap::from([("compile".to_string(), 1u32), ("test-suite".to_string(), 1)]);
        let reading = |held: Option<&str>, compile: u32, suite: u32| LoadReading {
            used: BTreeMap::from([
                ("compile".to_string(), compile),
                ("test-suite".to_string(), suite),
            ]),
            limits: BTreeMap::from([("compile".to_string(), 2), ("test-suite".to_string(), 1)]),
            waiting: vec![],
            held: held.map(String::from),
            ..Default::default()
        };
        // Free and no hold: room.
        assert_eq!(no_room_for(&reading(None, 1, 0), &uses, false), None);
        // A heat hold: no room, and the reason names it.
        let why = no_room_for(
            &reading(Some("held for heat (die 94 C)"), 0, 0),
            &uses,
            false,
        )
        .expect("no room");
        assert!(why.contains("held for heat"), "{why}");
        // One of the slots full (the other free): no room, naming it.
        let why = no_room_for(&reading(None, 0, 1), &uses, false).expect("no room");
        assert!(why.contains("test-suite"), "{why}");
        // A slot the run does not need being full does not matter.
        let only = BTreeMap::from([("compile".to_string(), 1u32)]);
        assert_eq!(no_room_for(&reading(None, 1, 1), &only, false), None);
        // Nothing to hold: only a hold can say no.
        let none = BTreeMap::new();
        assert_eq!(no_room_for(&reading(None, 2, 1), &none, false), None);
        assert!(no_room_for(&reading(Some("held for CPU"), 0, 0), &none, false).is_some());
        // Covered: the batch's own full slot is not counted, a hold still is.
        assert_eq!(no_room_for(&reading(None, 1, 1), &uses, true), None);
        assert!(no_room_for(&reading(Some("held for heat"), 1, 1), &uses, true).is_some());
    }

    /// #1025: room is a grant now, so requests already waiting for the slots count against the
    /// free units: compile 1/6 used (5 free) with 5 waiting is no room; with 4 waiting it is.
    #[test]
    fn room_counts_the_queue_already_waiting() {
        use crate::sched::LoadReading;
        let uses = BTreeMap::from([("compile".to_string(), 1u32)]);
        let reading = |waiting: usize| LoadReading {
            used: BTreeMap::from([("compile".to_string(), 1)]),
            limits: BTreeMap::from([("compile".to_string(), 6)]),
            waiting: vec![(vec!["compile".to_string()], 1000); waiting],
            held: None,
            ..Default::default()
        };
        let why = no_room_for(&reading(5), &uses, false).expect("no room behind 5 waiting");
        assert!(why.contains("compile"), "{why}");
        assert_eq!(no_room_for(&reading(4), &uses, false), None);
        // A batch's covered run is not counted against the queue.
        assert_eq!(no_room_for(&reading(5), &uses, true), None);
    }

    /// 2026-11-23: an exclusive request waiting at the head of the queue blocks every other
    /// local request until the machine drains, so there is no room here (and favor-local sees
    /// the machine as overloaded) whatever the free units say; a covered run is not affected.
    #[test]
    fn a_waiting_exclusive_request_is_no_room() {
        use crate::sched::LoadReading;
        let uses = BTreeMap::from([("compile".to_string(), 1u32)]);
        let reading = |x: Option<&str>| LoadReading {
            used: BTreeMap::from([("compile".to_string(), 0)]),
            limits: BTreeMap::from([("compile".to_string(), 6)]),
            exclusive_waiting: x.map(String::from),
            ..Default::default()
        };
        assert_eq!(no_room_for(&reading(None), &uses, false), None);
        let why = no_room_for(&reading(Some("trd test")), &uses, false).expect("no room");
        assert!(
            why.contains("exclusive") && why.contains("trd test"),
            "{why}"
        );
        assert_eq!(no_room_for(&reading(Some("trd test")), &uses, true), None);
        let load = LocalLoad::from_reading(&reading(Some("trd test")), &["compile".to_string()]);
        assert!(!load.has_room());
        assert!(load.overloaded(1_000).is_some());
        assert!(
            LocalLoad::from_reading(&reading(None), &["compile".to_string()])
                .overloaded(1_000)
                .is_none()
        );
    }

    #[test]
    fn this_machine_cannot_run_a_run_when_a_hold_is_active_or_a_slot_it_needs_has_limit_0() {
        let uses = BTreeMap::from([("test-suite".to_string(), 1)]);
        let at = |held: Option<&str>, suite: u32, compile: u32| crate::sched::LoadReading {
            limits: [
                ("compile".to_string(), compile),
                ("test-suite".to_string(), suite),
            ]
            .into(),
            used: [("test-suite".to_string(), suite)].into(),
            held: held.map(str::to_string),
            ..Default::default()
        };
        assert_eq!(cannot_run_here(&at(None, 2, 3), &uses), None);
        // Busy is not a reason: a full slot frees.
        assert_eq!(cannot_run_here(&at(None, 2, 3), &uses), None);
        assert_eq!(
            cannot_run_here(&at(None, 0, 3), &uses).as_deref(),
            Some("test-suite limit 0")
        );
        assert_eq!(
            cannot_run_here(&at(None, 2, 0), &uses).as_deref(),
            Some("compile limit 0")
        );
        let why = cannot_run_here(&at(Some("held for heat (die 94 C)"), 2, 3), &uses).unwrap();
        assert_eq!(why, "this machine held for heat (die 94 C)");
        // A slot the run does not use is not looked at.
        assert_eq!(cannot_run_here(&at(None, 0, 3), &BTreeMap::new()), None);
    }

    /// #1956: a run moved from the GitHub line to a node is a node placement that says why, is
    /// the one `seen` lists, and is forgotten with the run.
    #[test]
    fn a_run_moved_to_a_node_says_so_and_is_forgotten_with_the_run() {
        let p = moved_to_node(
            "/d",
            "pmv",
            Some(9_001),
            "cargo-workspace",
            "n1",
            "marmot",
            7 * 60_000,
        );
        assert!(matches!(&p, Place::Node { nid, .. } if nid == "n1"));
        assert!(
            p.text()
                .ends_with("moved from the GitHub line to node marmot: it had room after 7 min"),
            "{}",
            p.text()
        );
        let seen = seen(Some(9_001));
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0]["where"], "node");
        assert!(seen[0]["why"]
            .as_str()
            .unwrap()
            .contains("moved from the GitHub line"));
        forget("pmv", Some(9_001), "cargo-workspace", "suite");
        assert!(MOVED
            .lock()
            .unwrap()
            .get(&(
                "/d".into(),
                "pmv".into(),
                9_001,
                "cargo-workspace".into(),
                "suite"
            ))
            .is_none());
    }

    // ---- build and unit checks go to a warm host first (#1677) ----

    fn warm_facts(mode: Mode, nodes: Vec<NodeRoom>, last: Option<&str>, local_free: u32) -> Facts {
        Facts {
            task: Some(mode),
            nodes,
            warm: Some(Warm {
                last_nid: last.map(|n| format!("id-{n}")),
                local: LocalLoad {
                    free: BTreeMap::from([("compile".to_string(), local_free)]),
                    ..LocalLoad::default()
                },
            }),
            ..test_plain(Mode::Local)
        }
    }

    #[test]
    fn a_build_check_prefers_the_last_host_then_a_node_then_this_machine_then_github() {
        let rooms = vec![room("a", 1, false, None), room("b", 3, true, None)];
        let p = decide(&warm_facts(Mode::FavorRemote, rooms.clone(), Some("a"), 2));
        assert_eq!(node_name(&p), Some("a"), "{p:?}");
        let p = decide(&warm_facts(
            Mode::FavorRemote,
            vec![rooms[1].clone()],
            Some("a"),
            2,
        ));
        assert_eq!(node_name(&p), Some("b"), "{p:?}");
        let p = decide(&warm_facts(Mode::FavorRemote, vec![], None, 2));
        assert!(matches!(p, Place::Local { .. }), "{p:?}");
        let p = decide(&warm_facts(Mode::FavorRemote, vec![], None, 0));
        assert!(p.is_github(), "{p:?}");
    }

    #[test]
    fn a_held_machine_has_no_room_for_a_build_check() {
        let mut f = warm_facts(Mode::FavorRemote, vec![], None, 2);
        f.warm.as_mut().unwrap().local.held = Some("held for heat (die 99 C)".into());
        assert!(decide(&f).is_github());
    }

    #[test]
    fn remote_mode_sends_a_build_check_to_github() {
        let p = decide(&warm_facts(Mode::Remote, vec![], None, 2));
        assert!(p.is_github(), "{p:?}");
    }

    #[test]
    fn a_run_that_is_no_build_check_is_placed_as_before() {
        let mut f = warm_facts(Mode::FavorRemote, vec![], None, 2);
        f.warm = None;
        assert!(decide(&f).is_github());
    }

    #[test]
    fn the_last_warm_node_is_forgotten_with_its_task() {
        LAST_WARM
            .lock()
            .unwrap()
            .insert(("p".into(), 987_654), "id-x".into());
        assert_eq!(last_warm_node("p", 987_654).as_deref(), Some("id-x"));
        forget_task(987_654);
        assert_eq!(last_warm_node("p", 987_654), None);
    }

    fn coordinator(mut f: Facts) -> Facts {
        f.coordinator_only = true;
        f
    }

    /// `[nodes] coordinator_only`: whatever the modes, pins, project setup and suite rules say,
    /// the decision is never this Mac.
    #[test]
    fn a_coordinator_never_places_a_run_on_this_mac() {
        let idle = load(None, 2, 0, 0);
        for mode in Mode::ALL {
            for pin in [None, Some(Mode::Local), Some(mode)] {
                for runs_on in [Some("ubuntu-latest".to_string()), None] {
                    for nodes in [vec![], vec![room("marmot", 2, false, None)]] {
                        for (suite_remote, device, exclusive) in [
                            (true, false, false),
                            (false, false, false),
                            (true, true, false),
                            (true, false, true),
                        ] {
                            let f = coordinator(Facts {
                                task: pin,
                                project: Some(mode),
                                project_runs_on: runs_on.clone(),
                                suite_remote,
                                device,
                                exclusive,
                                nodes: nodes.clone(),
                                spill: Some(Spill {
                                    load: idle.clone(),
                                    github_room: true,
                                    spill_after_ms: 1,
                                }),
                                remote_spill: Some(RemoteSpill {
                                    local: idle.clone(),
                                    remote: remote_load(0, 3, None, None),
                                    queue_max: 4,
                                    spill_after_s: 1,
                                }),
                                ..test_plain(mode)
                            });
                            let p = decide(&f);
                            assert!(
                                !matches!(p, Place::Local { .. }),
                                "{mode:?} pin {pin:?} remote_runs {} nodes {} suite_remote \
                                 {suite_remote} device {device} exclusive {exclusive}: {}",
                                runs_on.is_some(),
                                nodes.len(),
                                p.text()
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_coordinator_sends_a_remote_false_suite_to_a_node_and_never_to_github() {
        let f = coordinator(Facts {
            suite_remote: false,
            nodes: vec![room("marmot", 2, false, None)],
            ..test_plain(Mode::Local)
        });
        assert!(
            matches!(decide(&f), Place::Node { ref name, .. } if name == "marmot"),
            "{:?}",
            decide(&f)
        );
        // No node has room: it waits for one, it is not given to GitHub.
        let f = coordinator(Facts {
            suite_remote: false,
            ..test_plain(Mode::Remote)
        });
        let p = decide(&f);
        assert!(p.waits_for_node(), "{p:?}");
    }

    #[test]
    fn a_coordinator_names_the_remote_false_override() {
        let f = coordinator(Facts {
            suite_remote: false,
            nodes: vec![room("marmot", 2, false, None)],
            ..test_plain(Mode::Local)
        });
        let p = decide(&f);
        assert!(matches!(p, Place::Node { ref name, .. } if name == "marmot"));
        let t = p.text();
        assert!(
            t.contains(OVERRIDDEN) && t.contains("ran on node marmot"),
            "{t}"
        );

        let f = coordinator(Facts {
            suite_remote: false,
            ..test_plain(Mode::Remote)
        });
        let p = decide(&f);
        assert!(p.waits_for_node(), "{p:?}");
        assert!(p.text().contains(OVERRIDDEN), "{}", p.text());

        let f = coordinator(Facts {
            suite_remote: true,
            nodes: vec![room("marmot", 2, false, None)],
            ..test_plain(Mode::Remote)
        });
        assert!(
            !decide(&f).text().contains(OVERRIDDEN),
            "{}",
            decide(&f).text()
        );
    }

    #[test]
    fn a_coordinator_makes_a_device_or_exclusive_suite_wait_with_its_reason() {
        for (device, exclusive, word) in [(true, false, "device"), (false, true, "exclusive")] {
            for nodes in [vec![], vec![room("marmot", 2, false, None)]] {
                let f = coordinator(Facts {
                    device,
                    exclusive,
                    nodes,
                    ..test_plain(Mode::Remote)
                });
                let p = decide(&f);
                assert!(p.waits_for_node(), "{p:?}");
                let t = p.text();
                assert!(t.contains(COORDINATES) && t.contains(word), "{t}");
            }
        }
    }

    #[test]
    fn the_coordinator_line_names_the_override() {
        assert!(coordinator_line().contains(OVERRIDDEN));
    }

    #[test]
    fn a_coordinator_places_a_project_without_remote_runs_on_a_node_or_waits() {
        let f = coordinator(Facts {
            project_runs_on: None,
            ..test_plain(Mode::Local)
        });
        let p = decide(&f);
        assert!(p.waits_for_node(), "{p:?}");
        let f = coordinator(Facts {
            project_runs_on: None,
            nodes: vec![room("marmot", 2, false, None)],
            ..test_plain(Mode::Local)
        });
        assert!(matches!(decide(&f), Place::Node { .. }));
    }

    #[test]
    fn a_coordinator_ignores_a_local_pin_and_favor_remote_room_here() {
        let f = coordinator(Facts {
            task: Some(Mode::Local),
            ..test_plain(Mode::Local)
        });
        assert!(decide(&f).is_github());
        // GitHub is full and this machine has room: favor-remote would come back here.
        let f = coordinator(favor_remote(
            load(None, 2, 0, 0),
            remote_load(0, 19, None, None),
        ));
        assert!(decide(&f).is_github(), "{:?}", decide(&f));
    }

    #[test]
    fn a_coordinator_says_why_a_run_waits() {
        let f = coordinator(Facts {
            exclusive: true,
            ..test_plain(Mode::Remote)
        });
        let p = decide(&f);
        assert!(p.waits_for_node(), "{p:?}");
        let t = p.text();
        assert!(t.contains(COORDINATES) && t.contains("exclusive"), "{t}");
    }

    #[test]
    fn without_the_switch_the_decision_is_what_it_was() {
        let f = Facts {
            task: Some(Mode::Local),
            ..test_plain(Mode::Remote)
        };
        assert!(matches!(decide(&f), Place::Local { .. }));
        let f = Facts {
            suite_remote: false,
            ..test_plain(Mode::Remote)
        };
        assert!(matches!(decide(&f), Place::Local { .. }));
    }

    #[test]
    fn a_run_needing_a_class_with_limit_0_is_refused_by_name() {
        let limits = |c: &str| match c {
            "test-suite" | "test-small" => Some(0),
            "compile" => Some(4),
            _ => None,
        };
        let uses = |v: &[(&str, u32)]| -> BTreeMap<String, u32> {
            v.iter().map(|(k, n)| (k.to_string(), *n)).collect()
        };
        let one = super::refusal_text(&uses(&[("test-suite", 1)]), limits).unwrap();
        assert!(one.contains("`test-suite`, whose limit is 0"), "{one}");
        assert!(one.contains("coordinator_only"), "{one}");
        let two = super::refusal_text(
            &uses(&[("compile", 1), ("test-small", 1), ("test-suite", 1)]),
            limits,
        )
        .unwrap();
        assert!(
            two.contains("`test-small`, `test-suite`, whose limits are 0"),
            "{two}"
        );
        assert_eq!(super::refusal_text(&uses(&[("compile", 2)]), limits), None);
        // A class nobody declared is not this refusal (the queue says it is unknown).
        assert_eq!(super::refusal_text(&uses(&[("gradle", 1)]), limits), None);
    }
}

#[cfg(test)]
mod workflow_edit_tests {
    use super::*;

    fn room() -> NodeRoom {
        NodeRoom {
            nid: "n1".into(),
            name: "marmot".into(),
            free: 1,
            warm: false,
            die_c: None,
            ..Default::default()
        }
    }

    fn facts(approved: bool, nodes: Vec<NodeRoom>) -> Facts {
        Facts {
            nodes,
            workflow_edit_unapproved: !approved,
            ..Facts::plain(Mode::Remote)
        }
    }

    #[test]
    fn workflow_paths_are_recognised() {
        assert!(touches_workflows(&[".github/workflows/release.yml".into()]));
        assert!(!touches_workflows(&["src/a.rs".into()]));
    }

    #[test]
    fn unapproved_workflow_edit_goes_to_a_node() {
        match decide(&facts(false, vec![room()])) {
            Place::Node { name, .. } => assert_eq!(name, "marmot"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn unapproved_workflow_edit_without_a_node_waits_with_the_reason() {
        let p = decide(&facts(false, vec![]));
        assert!(p.waits_for_node(), "{p:?}");
        assert!(
            p.text().contains(WAITS_FOR_WORKFLOW_APPROVAL),
            "{}",
            p.text()
        );
    }

    #[test]
    fn unapproved_workflow_edit_of_a_github_only_suite_waits_and_never_names_a_node() {
        for mode in [
            Mode::Local,
            Mode::Remote,
            Mode::FavorLocal,
            Mode::FavorRemote,
        ] {
            for coordinator_only in [false, true] {
                let p = decide(&Facts {
                    global: mode,
                    coordinator_only,
                    suite_github_only: true,
                    project_runs_on: Some("macos-15".into()),
                    ..facts(false, vec![room()])
                });
                assert!(p.waits_for_approval(), "{mode:?}: {p:?}");
                assert!(!p.waits_for_node(), "{p:?}");
                match &p {
                    Place::Node { nid, name, .. } => {
                        assert!(name.is_empty(), "{p:?}");
                        assert!(crate::remote::node_units_of(nid).is_empty(), "{p:?}");
                    }
                    other => panic!("{other:?}"),
                }
                assert!(
                    p.text().contains(WAITS_FOR_WORKFLOW_APPROVAL),
                    "{}",
                    p.text()
                );
            }
        }
    }

    #[test]
    fn health_recognises_the_approval_wait_a_suite_publishes() {
        let wait = format!(
            "environment problem, not the task's fault: {}; retrying",
            waits_for_workflow_approval(Some(9))
        );
        assert!(mason_core::health::workflow_approval_wait(&wait).is_some());
        assert!(wait.contains("mason task approve-protected 9"), "{wait}");
    }

    #[test]
    fn approved_workflow_edit_goes_to_github() {
        assert!(decide(&facts(true, vec![])).is_github());
    }

    /// A favor-local run's place stands for ten minutes. The wait for the approval must not: the
    /// owner approved star #3642 and its test step went on waiting until the place was old.
    #[test]
    fn a_kept_place_follows_the_approval_of_the_workflow_edit() {
        // A favor-local run leaves this machine, and so meets the approval, only when this one
        // is overloaded and GitHub has room. With no `spill` it always runs here.
        let favor_local = |approved: bool| Facts {
            task: Some(Mode::FavorLocal),
            suite_runs_on: Some("ubuntu-latest".into()),
            no_node_fits: true,
            // A Linux host, as CI's: it does not send a Linux suite away for its OS alone, so
            // this machine is held and GitHub has room.
            host_os: crate::nodes::Os::Linux,
            spill: Some(Spill {
                load: LocalLoad {
                    held: Some("held for heat (die 99 °C)".into()),
                    ..Default::default()
                },
                github_room: true,
                spill_after_ms: 0,
            }),
            ..facts(approved, vec![])
        };
        let (placed_at, now) = (1_000_000, 1_000_250);
        let waiting = decide(&favor_local(false));
        assert!(waiting.waits_for_approval(), "{waiting:?}");
        // Approved a moment later: decided afresh, and that is GitHub.
        assert_eq!(
            keep_or_move(&(waiting.clone(), placed_at), now, &favor_local(true)),
            None
        );
        let github = decide(&favor_local(true));
        assert!(github.is_github(), "{github:?}");
        // Still not approved: decided afresh too, which is the same wait.
        assert_eq!(
            keep_or_move(&(waiting.clone(), placed_at), now, &favor_local(false)),
            None
        );
        assert_eq!(decide(&favor_local(false)), waiting);
        // A place on GitHub stands while the edit is approved, and not once it is not.
        assert_eq!(
            keep_or_move(&(github.clone(), placed_at), now, &favor_local(true)),
            Some(github.clone())
        );
        assert_eq!(
            keep_or_move(&(github, placed_at), now, &favor_local(false)),
            None
        );
    }

    #[test]
    fn a_suite_that_names_an_os_is_not_placed_on_a_node_of_another() {
        for unapproved in [false, true] {
            let linux = decide(&Facts {
                suite_runs_on: Some("ubuntu-latest".into()),
                suite_github: false,
                ..facts(!unapproved, vec![room()])
            });
            assert!(
                !matches!(&linux, Place::Node { name, .. } if !name.is_empty()),
                "{linux:?}"
            );
        }
        let mac = decide(&Facts {
            suite_runs_on: Some("macos-latest".into()),
            ..facts(false, vec![room()])
        });
        assert!(
            matches!(&mac, Place::Node { name, .. } if name == "marmot"),
            "{mac:?}"
        );
    }
}

#[cfg(test)]
mod workflow_touch_cache_tests {
    use super::*;
    use std::cell::Cell;
    use std::path::Path;
    use std::time::Duration;

    const ONE: &str = "1111111111111111111111111111111111111111\n";
    const TWO: &str = "2222222222222222222222222222222222222222\n";

    fn put(d: &Path, file: &str, text: &str) {
        let f = d.join(file);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), ".git/HEAD", "ref: refs/heads/a\n");
        put(d.path(), ".git/refs/heads/a", ONE);
        put(d.path(), ".git/refs/remotes/origin/develop", ONE);
        put(d.path(), ".git/refs/remotes/origin/main", ONE);
        put(d.path(), ".github/workflows/ci.yml", "on: push\n");
        d
    }

    fn ask_at(
        cache: &WorkflowCache,
        d: &Path,
        base: &str,
        now: Instant,
        compute: impl FnOnce() -> Option<bool>,
    ) -> Option<bool> {
        workflow_touch_in(cache, d, d, base, now, compute)
    }

    #[test]
    fn an_unchanged_worktree_is_asked_of_git_once() {
        let d = repo();
        let cache: WorkflowCache = WorkflowCache::new();
        let runs = Cell::new(0);
        let start = Instant::now();
        for hour in 0..5 {
            let later = start + Duration::from_secs(hour * 3600);
            assert_eq!(
                ask_at(&cache, d.path(), "origin/develop", later, || {
                    runs.set(runs.get() + 1);
                    Some(true)
                }),
                Some(true)
            );
        }
        assert_eq!(runs.get(), 1, "the repeat calls reuse the answer");
    }

    #[test]
    fn a_changed_workflow_file_or_head_or_base_asks_again() {
        let d = repo();
        let cache: WorkflowCache = WorkflowCache::new();
        let runs = Cell::new(0);
        let ask = |base: &str, want: bool| {
            ask_at(&cache, d.path(), base, Instant::now(), || {
                runs.set(runs.get() + 1);
                Some(want)
            }) == Some(true)
        };
        assert!(!ask("origin/develop", false));
        assert!(!ask("origin/develop", true), "unchanged: the first answer");
        assert_eq!(runs.get(), 1);
        put(
            d.path(),
            ".github/workflows/ci.yml",
            "on: [push, pull_request]\n",
        );
        assert!(ask("origin/develop", true), "an edited workflow is seen");
        assert_eq!(runs.get(), 2);
        put(d.path(), ".git/refs/heads/other-branch", ONE);
        put(d.path(), ".git/HEAD", "ref: refs/heads/other-branch\n");
        assert!(ask("origin/develop", true));
        assert_eq!(runs.get(), 3, "a moved HEAD is seen");
        put(d.path(), ".github/workflows/new.yml", "on: push\n");
        assert!(ask("origin/develop", true));
        assert_eq!(runs.get(), 4, "a new workflow file is seen");
        ask("origin/main", true);
        let after = runs.get();
        ask("origin/main", true);
        assert_eq!(runs.get(), after, "a different base is its own entry");

        let again = |why: &str| {
            let before = runs.get();
            ask("origin/develop", true);
            ask("origin/develop", true);
            assert_eq!(runs.get(), before + 1, "{why}");
        };
        std::fs::remove_file(d.path().join(".github/workflows/new.yml")).unwrap();
        again("a removed workflow file is seen");
        put(d.path(), ".git/refs/remotes/origin/develop", TWO);
        again("a moved base commit is seen");
        put(d.path(), ".git/refs/heads/other-branch", TWO);
        again("a branch that moved under an unchanged HEAD file is seen");
        put(d.path(), ".github/workflows/sub/x.yml", "a\n");
        again("a nested file is seen");
        put(d.path(), ".github/workflows/sub/x.yml", "ab\n");
        again("an edited nested file is seen");
        put(d.path(), ".gitignore", "target\n");
        again("an edited ignore file is seen");
    }

    #[test]
    fn a_failed_read_is_not_kept() {
        let d = repo();
        let cache: WorkflowCache = WorkflowCache::new();
        let runs = Cell::new(0);
        let start = Instant::now();
        let ask = |base: &str, secs: u64, got: Option<bool>| {
            ask_at(
                &cache,
                d.path(),
                base,
                start + Duration::from_secs(secs),
                || {
                    runs.set(runs.get() + 1);
                    got
                },
            )
        };
        assert_eq!(ask("origin/develop", 0, None), None);
        assert_eq!(ask("origin/develop", 29, Some(true)), None);
        assert_eq!(runs.get(), 1, "a failure is not asked again at once");
        assert_eq!(ask("origin/develop", 31, Some(true)), Some(true));
        assert_eq!(ask("origin/develop", 3600, Some(false)), Some(true));
        assert_eq!(runs.get(), 2, "the answer that followed it is kept");
        // A base whose commit cannot be read without git: the answer lasts the short time.
        assert_eq!(ask("origin/gone", 0, Some(false)), Some(false));
        assert_eq!(ask("origin/gone", 29, Some(true)), Some(false));
        assert_eq!(ask("origin/gone", 31, Some(true)), Some(true));
    }

    #[test]
    fn callers_that_miss_together_compute_once() {
        const CALLERS: usize = 6;
        let d = repo();
        let cache: WorkflowCache = WorkflowCache::new();
        let runs = std::sync::atomic::AtomicUsize::new(0);
        let inside = std::sync::Barrier::new(2);
        let release = std::sync::Barrier::new(2);
        let ask = || {
            ask_at(&cache, d.path(), "origin/develop", Instant::now(), || {
                if runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    inside.wait();
                    release.wait();
                }
                Some(true)
            })
        };
        std::thread::scope(|s| {
            let threads: Vec<_> = (0..CALLERS).map(|_| s.spawn(ask)).collect();
            inside.wait();
            // The map holds one reference to the slot and each caller one.
            let slot = cache.slot(d.path(), "origin/develop");
            while std::sync::Arc::strong_count(&slot) < CALLERS + 2 {
                std::thread::yield_now();
            }
            // Other worktrees are not blocked meanwhile.
            assert_eq!(
                ask_at(&cache, d.path(), "origin/main", Instant::now(), || Some(
                    false
                )),
                Some(false)
            );
            release.wait();
            for t in threads {
                assert_eq!(t.join().unwrap(), Some(true));
            }
        });
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn a_panicked_computation_leaves_the_next_caller_to_compute() {
        let d = repo();
        let cache: WorkflowCache = WorkflowCache::new();
        let ask = |compute: fn() -> Option<bool>| {
            ask_at(&cache, d.path(), "origin/develop", Instant::now(), compute)
        };
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            ask(|| panic!("git fell over"))
        }));
        assert!(panicked.is_err());
        assert_eq!(ask(|| Some(true)), Some(true));
    }

    #[test]
    fn a_full_cache_drops_only_the_pair_asked_longest_ago() {
        let cache: WorkflowCache = WorkflowCache::new();
        let slot = |i: usize| cache.slot(Path::new("/wt"), &i.to_string());
        let held: Vec<_> = (0..WORKFLOW_SLOTS).map(slot).collect();
        slot(0);
        slot(WORKFLOW_SLOTS);
        let kept = |i: usize| std::sync::Arc::ptr_eq(&held[i], &slot(i));
        assert!(kept(0) && kept(2), "the others stay");
        assert!(!kept(1), "the oldest made room");
    }

    #[test]
    fn worktree_paths_is_counted_at_its_caller() {
        let d = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| git::run(d.path(), args).unwrap();
        run(&["init", "-q"]);
        run(&["commit", "-q", "--allow-empty", "-m", "a"]);
        let line = line!() + 1;
        let paths = crate::suites::worktree_paths(d.path(), "HEAD");
        assert_eq!(paths, Some(vec![]));
        let here = format!("{}:{line}", file!());
        assert!(git::spawns_on_this_thread(&here) >= 2, "diff and ls-files");
    }
}
