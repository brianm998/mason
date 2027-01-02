// SPDX-License-Identifier: GPL-3.0-or-later

//! Self-reload and updates (Part 15). New code runs from an immutable build in
//! `<data>/runtimes/<sha>/`, never from a checkout that can move. It proves
//! itself on a copy of the database before it takes over, takes over by `exec`
//! (step hosts are separate processes and keep running), and rolls back by
//! itself after three crashes in five minutes. The updater refuses to move to
//! an ancestor of the running version unless asked to roll back.

use crate::daemon::now_ms;
use crate::Daemon;
use mason_landing::git;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long `masond compat` may take: a binary frozen at launch must not hold the update.
const COMPAT_DEADLINE: Duration = Duration::from_secs(120);

// ---- channels and configuration -------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Channel {
    /// The newest `v*` tag.
    Stable,
    /// The tip of `main`.
    Main,
    /// The tip of a branch.
    Branch(String),
    /// The newest commit of a branch whose post-land run or full test is green (`green:<branch>`).
    Green(String),
    /// The newest published release, for an install that has no source (`release.rs`).
    Release,
}

impl Channel {
    pub fn parse(s: &str) -> Result<Channel, String> {
        match s {
            "stable" => Ok(Channel::Stable),
            "main" => Ok(Channel::Main),
            "release" => Ok(Channel::Release),
            _ => match (s.strip_prefix("branch:"), s.strip_prefix("green:")) {
                (Some(b), _) if git::valid_branch(b) => Ok(Channel::Branch(b.to_string())),
                (_, Some(b)) if git::valid_branch(b) => Ok(Channel::Green(b.to_string())),
                (Some(b), _) | (_, Some(b)) => Err(format!("{b:?} is not a plain branch name")),
                _ => Err(format!(
                    "a channel is `stable`, `main`, `release`, `branch:<name>` or `green:<name>`, not {s:?}"
                )),
            },
        }
    }

    pub fn name(&self) -> String {
        match self {
            Channel::Stable => "stable".into(),
            Channel::Main => "main".into(),
            Channel::Branch(b) => format!("branch:{b}"),
            Channel::Green(b) => format!("green:{b}"),
            Channel::Release => "release".into(),
        }
    }
}

/// Ten minutes: a fetch of a bare mirror is cheap, and landings are not minutes apart for long.
pub const DEFAULT_CHECK_INTERVAL_S: u64 = 600;

/// The least time between two automatic self-updates: two hours (s473).
pub const DEFAULT_MIN_GAP_S: u64 = 7200;

/// The least time between two takeovers whatever the branch (`takeover_floor_s`, default 15 min;
/// #2360). Urgent and idle updates used to go at once, so two builds minutes apart took over twice.
pub const DEFAULT_TAKEOVER_FLOOR_S: u64 = 900;

/// Ten minutes: the successor's `Daemon::start` (recovery included) must reach serving by then.
pub const DEFAULT_SERVE_DEADLINE_S: u64 = 600;

/// `<config dir>/update.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateCfg {
    pub channel: Channel,
    /// Where the source is: a path or a URL `git` can clone.
    pub repo: String,
    /// Run in a clean copy of the source; produces the binaries. Exit code 75 means "a host or
    /// the network is away, try again later": the planner then retries after 2, 5, 10 and 20
    /// minutes, then hourly, instead of waiting an hour (#2012). Any other failure waits an hour.
    pub build: String,
    /// Where the build leaves them, relative to the source.
    pub out_dir: String,
    /// The files to keep; the first is the daemon.
    pub bins: Vec<String>,
    /// How often to look for a newer version, in seconds; 0 never looks.
    pub check_interval_s: u64,
    /// The least time between two automatic self-updates, in seconds (`min_gap_s`, default 2 h;
    /// 0 turns the gap off). `mason update` without `--auto` ignores it.
    pub min_gap_s: u64,
    /// The floor between two automatic takeovers in every branch, urgent and idle ones included
    /// (`takeover_floor_s`, default 15 min; 0 turns it off). Not applied after a failed takeover.
    pub takeover_floor_s: u64,
    /// How long a successor may take to log `reached-serving` before a watchdog kills it
    /// (`serve_deadline_s`, default 600; 0 starts no watchdog).
    pub serve_deadline_s: u64,
    /// Run in a clean copy of the source to build the Swift monitor (replaces the default).
    pub monitor_swift_build: Option<String>,
    /// The same for the Compose monitor.
    pub monitor_compose_build: Option<String>,
    /// How long an automatic self-update's build waits for `compile` at the lowest rank before
    /// it moves ahead of task work (`update_wait_max_s`, default 30 min; s868).
    pub update_wait_max_s: u64,
    /// How long a takeover waits for running landing batches, in seconds; then it goes anyway.
    pub takeover_wait_s: u64,
    /// How long a takeover whose wait ran out still lets a batch already `promoting` finish,
    /// in seconds (`takeover_promote_grace_s`, default 600); then it abandons it. Update now
    /// does not wait.
    pub takeover_promote_grace_s: u64,
    /// When a build is handed to a paired node instead of waiting for a `compile` slot here
    /// (`build_on_nodes`: `when-held` (default), `always`, `never`; #1953).
    pub build_on_nodes: crate::node_build::BuildOnNodes,
    /// The code-signing identity installed binaries are signed with (macOS): a certificate's
    /// SHA-1 or its name, e.g. "Developer ID Application: Name (TEAMID)". None signs ad hoc.
    /// A real identity gives the binaries a stable designated requirement (team + identifier),
    /// so permissions granted to MASON survive self-updates.
    pub sign_identity: Option<String>,
    /// The directory on the internal disk that holds the coordinator's app bundle (macOS,
    /// `stable_app.rs`); `"off"` for none. Unset: `~/Applications`, for the owner's own signed
    /// coordinator only.
    pub app_dir: Option<String>,
    /// The release API of the `release` channel; tests point it at a fake (`file://` or http).
    pub release_api: String,
    /// The page that offers the installers; what a packaged monitor's button opens.
    pub download_page: String,
    /// `[auto]`: MASON's own updates (#1082).
    pub auto: crate::update_plan::AutoCfg,
    /// `[backups] keep`: how many pre-takeover database backups stay (default 5; 0 is refused).
    pub backups_keep: usize,
}

/// The default of `[backups] keep`.
pub const DEFAULT_BACKUPS_KEEP: usize = 5;

/// Half an hour (s868).
pub const DEFAULT_UPDATE_WAIT_MAX_S: u64 = 1800;

/// An hour: longer than a batch's verify and CI usually take.
pub const DEFAULT_TAKEOVER_WAIT_S: u64 = 3600;
/// The default of `takeover_promote_grace_s`.
pub const DEFAULT_TAKEOVER_PROMOTE_GRACE_S: u64 = 600;

impl UpdateCfg {
    pub fn parse(text: &str) -> Result<UpdateCfg, String> {
        let doc: toml_edit::DocumentMut = text
            .parse()
            .map_err(|e| format!("update.toml is not valid TOML: {e}"))?;
        let s = |k: &str| doc.get(k).and_then(|v| v.as_str()).map(String::from);
        let need = |k: &str| {
            s(k).filter(|v| !v.trim().is_empty())
                .ok_or_else(|| format!("update.toml: `{k}` is required"))
        };
        let bins: Vec<String> = match doc.get("bins").and_then(|v| v.as_array()) {
            Some(a) => a
                .iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect(),
            None => ["masond", "step-host", "mason-mcp", "fake-claude", "mason"]
                .map(String::from)
                .to_vec(),
        };
        if bins.first().is_none_or(|b| b != "masond") {
            return Err("update.toml: `bins` must start with masond".into());
        }
        if bins.iter().any(|b| b.contains('/') || b.starts_with('.')) {
            return Err("update.toml: `bins` are plain file names".into());
        }
        let channel = Channel::parse(&s("channel").unwrap_or_else(|| "stable".into()))?;
        Ok(UpdateCfg {
            // A release install has no source to name.
            repo: if channel == Channel::Release {
                s("repo").unwrap_or_default()
            } else {
                need("repo")?
            },
            channel,
            build: s("build").unwrap_or_else(|| "cargo build --release --bins".into()),
            out_dir: s("out_dir").unwrap_or_else(|| "target/release".into()),
            bins,
            check_interval_s: doc
                .get("check_interval_s")
                .and_then(|v| v.as_integer())
                .map_or(DEFAULT_CHECK_INTERVAL_S, |n| n.max(0) as u64),
            min_gap_s: doc
                .get("min_gap_s")
                .and_then(|v| v.as_integer())
                .map_or(DEFAULT_MIN_GAP_S, |n| n.max(0) as u64),
            takeover_floor_s: doc
                .get("takeover_floor_s")
                .and_then(|v| v.as_integer())
                .map_or(DEFAULT_TAKEOVER_FLOOR_S, |n| n.max(0) as u64),
            serve_deadline_s: doc
                .get("serve_deadline_s")
                .and_then(|v| v.as_integer())
                .map_or(DEFAULT_SERVE_DEADLINE_S, |n| n.max(0) as u64),
            monitor_swift_build: s("monitor_swift_build"),
            monitor_compose_build: s("monitor_compose_build"),
            update_wait_max_s: doc
                .get("update_wait_max_s")
                .and_then(|v| v.as_integer())
                .map_or(DEFAULT_UPDATE_WAIT_MAX_S, |n| n.max(0) as u64),
            takeover_wait_s: doc
                .get("takeover_wait_s")
                .and_then(|v| v.as_integer())
                .map_or(DEFAULT_TAKEOVER_WAIT_S, |n| n.max(0) as u64),
            takeover_promote_grace_s: doc
                .get("takeover_promote_grace_s")
                .and_then(|v| v.as_integer())
                .map_or(DEFAULT_TAKEOVER_PROMOTE_GRACE_S, |n| n.max(0) as u64),
            build_on_nodes: match s("build_on_nodes") {
                Some(v) => crate::node_build::BuildOnNodes::parse(&v)?,
                None => crate::node_build::BuildOnNodes::default(),
            },
            sign_identity: s("sign_identity").filter(|v| !v.trim().is_empty()),
            app_dir: s("app_dir").filter(|v| !v.trim().is_empty()),
            release_api: {
                let api = s("release_api").unwrap_or_else(|| crate::release::DEFAULT_API.into());
                crate::release::scheme_of(&api).map_err(|e| format!("update.toml: {e}"))?;
                api
            },
            download_page: s("download_page")
                .unwrap_or_else(|| crate::release::DEFAULT_PAGE.into()),
            auto: crate::update_plan::AutoCfg::from_doc(&doc),
            backups_keep: match doc.get("backups").and_then(|b| b.get("keep")) {
                None => DEFAULT_BACKUPS_KEEP,
                Some(v) => match v.as_integer() {
                    Some(n) if n >= 1 => n as usize,
                    _ => {
                        return Err(
                            "update.toml: `[backups] keep` must be a whole number, 1 or more \
                             (0 is refused, not \"unlimited\")"
                                .into(),
                        )
                    }
                },
            },
        })
    }

    /// `update.toml`; a packaged install without one updates from releases.
    pub fn load(config_dir: &Path) -> Result<UpdateCfg, String> {
        let p = config_dir.join("update.toml");
        match std::fs::read_to_string(&p) {
            Ok(t) => UpdateCfg::parse(&t),
            Err(_) if is_packaged() => UpdateCfg::parse("channel = \"release\"\n"),
            Err(_) => Err(format!(
                "there is no {}; updates need a source (`repo = ...`)",
                p.display()
            )),
        }
    }
}

/// True when this `masond` was installed from a package: it is not inside a cargo build
/// directory (a source build, whose updates build from source). A daemon that runs from
/// `runtimes/<version>/` of a packaged install is packaged too.
pub fn is_packaged() -> bool {
    std::env::current_exe().is_ok_and(|exe| !in_build_dir(&exe))
}

/// Is `exe` in a cargo build directory: a workspace's `target`, or one of any other name
/// (`--target-dir`), which cargo marks with `.rustc_info.json`? Taken for packaged, every daemon
/// a test starts from such a directory asked GitHub for the newest release.
fn in_build_dir(exe: &Path) -> bool {
    exe.ancestors().skip(1).any(|a| {
        a.join(".rustc_info.json").is_file()
            || (a.file_name().is_some_and(|n| n == "target")
                && a.parent().is_some_and(|p| p.join("Cargo.toml").is_file()))
    })
}

// ---- the runtimes directory -----------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Runtimes {
    pub root: PathBuf,
}

fn atomic_write(p: &Path, text: &str) -> std::io::Result<()> {
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, p)
}

impl Runtimes {
    pub fn new(data_dir: &Path) -> Runtimes {
        Runtimes {
            root: data_dir.join("runtimes"),
        }
    }

    pub fn dir(&self, sha: &str) -> PathBuf {
        self.root.join(sha)
    }

    pub fn mirror(&self) -> PathBuf {
        self.root.join("source.git")
    }

    pub fn monitors(&self) -> PathBuf {
        self.root.join("monitors")
    }

    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.root.join(name))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    pub fn current(&self) -> Option<String> {
        self.read("current")
    }

    pub fn previous(&self) -> Option<String> {
        self.read("previous")
    }

    /// Make `sha` the runtime that starts, remembering the one it replaces.
    pub fn set_current(&self, sha: &str) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.root)?;
        if let Some(old) = self.current().filter(|o| o != sha) {
            atomic_write(&self.root.join("previous"), &old)?;
        }
        atomic_write(&self.root.join("current"), sha)
    }

    /// Write `current` and `previous` as given; `None` removes the file.
    fn put_pointers(&self, current: Option<&str>, previous: Option<&str>) -> std::io::Result<()> {
        for (name, sha) in [("current", current), ("previous", previous)] {
            let path = self.root.join(name);
            match sha {
                Some(sha) => atomic_write(&path, sha)?,
                None => match std::fs::remove_file(&path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                },
            }
        }
        Ok(())
    }

    /// A rollback: `to` becomes the runtime that starts and `previous` is left alone (it is
    /// cleared when it names `to`), so it never names the build just rolled back from (#2382).
    pub fn roll_back_to(&self, to: &str) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.root)?;
        if self.previous().as_deref() == Some(to) {
            let _ = std::fs::remove_file(self.root.join("previous"));
        }
        atomic_write(&self.root.join("current"), to)
    }

    /// Which crash rule last rolled a build back (`short`, `long` or `incompatible`).
    pub fn rollback_rule(&self) -> Option<String> {
        self.read("rollback_rule")
    }

    pub fn set_rollback_rule(&self, rule: &str) {
        let _ = atomic_write(&self.root.join("rollback_rule"), rule);
    }

    /// Complete means built, copied and marked: a half-copied directory never counts.
    pub fn is_ready(&self, sha: &str) -> bool {
        self.dir(sha).join("READY").is_file()
    }

    pub fn masond(&self, sha: &str) -> PathBuf {
        self.dir(sha).join("masond")
    }

    pub fn bad(&self) -> Vec<String> {
        self.read("bad")
            .map(|t| t.lines().map(|l| l.trim().to_string()).collect())
            .unwrap_or_default()
    }

    pub fn mark_bad(&self, sha: &str) {
        let mut b = self.bad();
        if !b.iter().any(|x| x == sha) {
            b.push(sha.into());
            let _ = atomic_write(&self.root.join("bad"), &b.join("\n"));
        }
    }

    /// A rollback happened: remembered so the daemon can start a cooldown on self-tasks
    /// and file a proposal about it, once.
    pub fn record_rollback(&self, from: &str, to: &str, at_ms: u64) {
        let _ = std::fs::create_dir_all(&self.root);
        let _ = atomic_write(
            &self.root.join("rollback"),
            &format!("{at_ms} {from} {to} open"),
        );
    }

    /// `(at_ms, from, to, proposal_filed)` of the last rollback.
    pub fn rollback(&self) -> Option<(u64, String, String, bool)> {
        let t = self.read("rollback")?;
        let mut p = t.split_whitespace();
        Some((
            p.next()?.parse().ok()?,
            p.next()?.to_string(),
            p.next()?.to_string(),
            p.next()? == "filed",
        ))
    }

    pub fn mark_rollback_filed(&self) {
        if let Some((at, from, to, _)) = self.rollback() {
            let _ = atomic_write(
                &self.root.join("rollback"),
                &format!("{at} {from} {to} filed"),
            );
        }
    }

    /// What `sha` can read, from its `COMPAT` file (absent for a runtime built before #2376).
    pub fn compat(&self, sha: &str) -> Option<Compat> {
        let t = std::fs::read_to_string(self.dir(sha).join("COMPAT")).ok()?;
        Compat::parse(&t)
    }

    /// Ask the build itself (`masond compat`) what it reads and record it as `COMPAT` in `dir`.
    /// Best effort: a build that cannot answer is simply treated as one that cannot be asked.
    pub fn write_compat(dir: &Path) {
        Self::write_compat_within(dir, COMPAT_DEADLINE);
    }

    pub fn write_compat_within(dir: &Path, limit: Duration) {
        let Ok(out) =
            mason_landing::proc::output(Command::new(dir.join("masond")).arg("compat"), limit)
        else {
            return;
        };
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        if out.status.success() && Compat::parse(&text).is_some() {
            let _ = std::fs::write(dir.join("COMPAT"), text);
        }
    }

    /// The pre-takeover backup recorded for the takeover into `target`: the database as it was
    /// before `target` ever opened it, so readable by the runtime it replaced.
    pub fn backup_for(&self, target: &str) -> Option<PathBuf> {
        self.read(&format!("backup-for-{target}"))
            .map(PathBuf::from)
            .filter(|p| p.is_file())
    }

    pub fn set_backup_for(&self, target: &str, backup: &Path) {
        let _ = atomic_write(
            &self.root.join(format!("backup-for-{target}")),
            &backup.display().to_string(),
        );
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.root.join("backups")
    }

    /// The backups in `runtimes/backups/`, as `(file name, size in bytes)`.
    pub fn backup_files(&self) -> Vec<(String, u64)> {
        let Ok(rd) = std::fs::read_dir(self.backups_dir()) else {
            return vec![];
        };
        let mut v: Vec<(String, u64)> = rd
            .flatten()
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                m.is_file()
                    .then(|| (e.file_name().to_string_lossy().into_owned(), m.len()))
            })
            .collect();
        v.sort();
        v
    }

    /// File names of the backups that must stay: the restore point recorded for the current
    /// runtime and for the previous one.
    pub fn restore_points(&self) -> Vec<String> {
        [self.current(), self.previous()]
            .into_iter()
            .flatten()
            .filter_map(|sha| self.backup_for(&sha))
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect()
    }

    /// Delete the older backups: all but the newest `keep` (see [`prune_selection`]).
    /// Returns the names removed. Best effort; a file that will not go stays.
    pub fn prune_backups(&self, keep: usize) -> Vec<String> {
        let names: Vec<String> = self.backup_files().into_iter().map(|(n, _)| n).collect();
        let kept = self.restore_points();
        let mut gone = vec![];
        for n in prune_selection(&names, keep, &kept) {
            if std::fs::remove_file(self.backups_dir().join(&n)).is_ok() {
                gone.push(n);
            }
        }
        gone
    }

    /// The kept backups for `mason update status`: name, size, and the runtime each one
    /// restores to (when it is a recorded restore point).
    pub fn backups_json(&self) -> Vec<serde_json::Value> {
        let mut points: Vec<(String, String)> = vec![];
        if let Ok(rd) = std::fs::read_dir(&self.root) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                if let Some(sha) = n.strip_prefix("backup-for-") {
                    if let Some(p) = self.backup_for(sha) {
                        if let Some(f) = p.file_name() {
                            points.push((f.to_string_lossy().into_owned(), sha.to_string()));
                        }
                    }
                }
            }
        }
        self.backup_files()
            .into_iter()
            .map(|(name, size)| {
                let restores_to = points
                    .iter()
                    .find(|(f, _)| *f == name)
                    .map(|(_, s)| s.clone());
                serde_json::json!({"name": name, "size": size, "restores_to": restores_to})
            })
            .collect()
    }

    /// The runtimes a start may go back to, in the order to try: `previous`, then every other
    /// complete runtime newest first. `current` itself is left out.
    pub fn candidates(&self, current: &str) -> Vec<Candidate> {
        let bad = self.bad();
        let mut names: Vec<(std::time::SystemTime, String)> = std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                let ready = e.path().join("READY");
                let at = std::fs::metadata(&ready).ok()?.modified().ok()?;
                Some((at, name))
            })
            .collect();
        names.sort_by(|a, b| b.cmp(a));
        let mut order: Vec<String> = vec![];
        if let Some(p) = self.previous() {
            order.push(p);
        }
        for (_, n) in names {
            if !order.contains(&n) {
                order.push(n);
            }
        }
        order
            .into_iter()
            .filter(|n| n != current)
            .map(|sha| Candidate {
                ready: self.is_ready(&sha),
                bad: bad.contains(&sha),
                compat: self.compat(&sha),
                sha,
            })
            .collect()
    }

    /// A note for the next daemon to raise as an alert (it is read once).
    pub fn leave_alert(&self, text: &str) {
        let _ = std::fs::create_dir_all(&self.root);
        let _ = atomic_write(&self.root.join("alert"), text);
    }

    /// The alert, if one stands (it stays until the owner acknowledges it).
    pub fn alert(&self) -> Option<String> {
        self.read("alert")
    }

    pub fn take_alert(&self) -> Option<String> {
        let t = self.read("alert");
        let _ = std::fs::remove_file(self.root.join("alert"));
        t
    }
}

/// Pure: which backup files to delete. `names` are the files in `runtimes/backups/`, `keep` how
/// many of the newest `store-<ms>-<from>.db` backups stay, `restore_points` the file names
/// recorded as a restore point (always kept). `stranded-*` and any file that is not a
/// `store-*.db` backup are never selected. The newest backup is never selected, even at `keep` 0.
pub fn prune_selection(names: &[String], keep: usize, restore_points: &[String]) -> Vec<String> {
    let mut backups: Vec<(u64, &String)> = names
        .iter()
        .filter_map(|n| {
            let ms = n
                .strip_prefix("store-")?
                .strip_suffix(".db")?
                .split('-')
                .next()?
                .parse::<u64>()
                .ok()?;
            Some((ms, n))
        })
        .collect();
    // Newest first; the name breaks a tie so the order is stable.
    backups.sort_by(|a, b| b.cmp(a));
    backups
        .into_iter()
        .enumerate()
        .skip(keep.max(1))
        .map(|(_, (_, n))| n)
        .filter(|n| !restore_points.contains(n))
        .cloned()
        .collect()
}

// ---- which version, and may we go there ------------------------------------------------------------

/// Bring the source mirror up to date (cloning it the first time).
pub fn fetch_source(cfg: &UpdateCfg, rt: &Runtimes) -> Result<(), String> {
    let m = rt.mirror();
    std::fs::create_dir_all(&rt.root).map_err(|e| e.to_string())?;
    if !m.join("HEAD").exists() {
        git::run(
            &rt.root,
            &["clone", "-q", "--bare", &cfg.repo, &m.display().to_string()],
        )
        .map_err(|e| e.to_string())?;
    }
    git::run(
        &m,
        &[
            // A connection that stalls must not hold up an update behind it.
            "-c",
            "http.lowSpeedLimit=1",
            "-c",
            "http.lowSpeedTime=60",
            "fetch",
            "-q",
            "--prune",
            "--tags",
            &cfg.repo,
            "+refs/heads/*:refs/heads/*",
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// The commit the channel points at.
pub fn resolve(channel: &Channel, mirror: &Path) -> Result<String, String> {
    let rev = match channel {
        Channel::Stable => {
            let tags = git::run(mirror, &["tag", "--list", "v*", "--sort=-version:refname"])
                .map_err(|e| e.to_string())?;
            let t = tags
                .lines()
                .next()
                .ok_or("the stable channel has no `v*` tag yet")?;
            format!("refs/tags/{t}")
        }
        Channel::Main => "refs/heads/main".to_string(),
        Channel::Branch(b) => format!("refs/heads/{b}"),
        Channel::Release => return Err("the release channel has no source to resolve".into()),
        Channel::Green(_) => {
            return Err(
                "the green channel needs the test record: resolve it with resolve_for".into(),
            )
        }
    };
    git::rev_parse(mirror, &rev).map_err(|_| {
        format!(
            "the {} channel points at {rev}, which does not exist in the source",
            channel.name()
        )
    })
}

/// What the test record says about one commit of a `green:<branch>` channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proof {
    /// A post-land run or full test went green on it.
    Green,
    /// The run was red only in tests the known-red ledger holds (each with a fix task).
    LedgerOnly,
    /// No run covers it yet.
    Untested,
    /// A run covering it is red in a test the ledger does not hold.
    Red,
}

impl Proof {
    /// Whether the commit may be taken over to.
    pub fn counts(self) -> bool {
        matches!(self, Proof::Green | Proof::LedgerOnly)
    }

    fn says(self) -> &'static str {
        match self {
            Proof::Green => "green",
            Proof::LedgerOnly => "red only in known-red tests",
            Proof::Untested => "no post-land run or full test yet",
            Proof::Red => "red",
        }
    }
}

/// The suites whose green on a commit proves the daemon, the CLI and the landing crates.
pub const GREEN_SUITES: &[&str] = &["cargo-workspace"];

/// The suites whose green on a commit proves the range of an urgent change: the ones its own
/// selection runs, so the narrower unit and lint runs count too.
pub const URGENT_SUITES: &[&str] = &["cargo-workspace", "cargo-unit", "lint"];

/// The newest commit of `commits` (newest first) whose proof counts, and a line for each newer
/// one passed over saying why. An urgent update goes on `own_range` alone: the suites its own
/// range selects, before the whole run.
pub fn pick_green(
    commits: &[String],
    whole: &dyn Fn(&str) -> Proof,
    own_range: &dyn Fn(&str) -> Proof,
    urgent: bool,
) -> Result<(String, Vec<String>), String> {
    let mut passed = vec![];
    for c in commits {
        let w = whole(c);
        if w.counts() {
            return Ok((c.clone(), passed));
        }
        if urgent && own_range(c).counts() {
            return Ok((c.clone(), passed));
        }
        passed.push(format!("{} is newer but {}", short(c), w.says()));
    }
    Err(format!(
        "no commit among the newest {} has a green post-land run or full test",
        commits.len()
    ))
}

/// What the store knows about `sha` for the suites `names` of the daemon's own project.
fn proof_in(d: &Daemon, names: &[&str], sha: &str) -> Proof {
    let Some((_, p)) = crate::proposals::self_project(d) else {
        return Proof::Untested;
    };
    let mut best = Proof::Untested;
    for n in names {
        if d.store
            .suite_green_bases(&p.id, n)
            .is_ok_and(|v| v.iter().any(|(b, _)| b == sha))
        {
            return Proof::Green;
        }
        if d.store
            .suite_skip_green_bases(&p.id, n)
            .is_ok_and(|v| v.iter().any(|(b, _)| b == sha))
        {
            best = Proof::LedgerOnly;
        }
    }
    best
}

/// Whether every test of the daemon's own project has a standing pass on `sha`.
fn fully_tested(d: &Daemon, sha: &str) -> bool {
    crate::proposals::self_project(d)
        .is_some_and(|(_, p)| d.store.rolling_tested(&p.id, sha).unwrap_or(false))
}

/// The commit a `green:<branch>` channel points at, with why newer commits are not it.
pub fn resolve_green(
    d: &Daemon,
    mirror: &Path,
    branch: &str,
    urgent: bool,
) -> Result<(String, Vec<String>), String> {
    let rev = format!("refs/heads/{branch}");
    let log = git::run(mirror, &["rev-list", "--max-count=200", &rev]).map_err(|_| {
        format!("the green:{branch} channel points at {rev}, which does not exist in the source")
    })?;
    let commits: Vec<String> = log.lines().map(String::from).collect();
    // Beside the present green: a commit the rolling full test found fully tested (#3750).
    // The commit's verdict says it first (#4318): green counts, a red of a test not yet on the
    // known-red ledger does not.
    let whole = |c: &str| {
        crate::base_verdict::update_proof(d, c).unwrap_or_else(|| {
            match proof_in(d, GREEN_SUITES, c) {
                Proof::Untested if fully_tested(d, c) => Proof::Green,
                p => p,
            }
        })
    };
    let own = |c: &str| {
        crate::base_verdict::update_proof(d, c).unwrap_or_else(|| proof_in(d, URGENT_SUITES, c))
    };
    pick_green(&commits, &whole, &own, urgent)
}

/// `resolve`, for a daemon that has the test record a green channel reads.
pub fn resolve_for(d: &Daemon, channel: &Channel, mirror: &Path) -> Result<String, String> {
    match channel {
        Channel::Green(b) => resolve_green(d, mirror, b, false).map(|(s, _)| s),
        _ => resolve(channel, mirror),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Move {
    /// Already running it.
    Same,
    /// The target descends from what runs.
    Forward,
    /// Neither descends from the other (another branch).
    Sideways,
    /// The target is an ancestor of what runs, and a rollback was asked for.
    Rollback,
}

/// The rule that stops an update from silently dropping work: moving to an
/// ancestor of the running version needs an explicit rollback. A running
/// version the source does not know cannot be compared, which is refused too.
pub fn check_move(
    mirror: &Path,
    running: Option<&str>,
    target: &str,
    rollback: bool,
    bad: &[String],
) -> Result<Move, String> {
    if bad.iter().any(|b| b == target) && !rollback {
        return Err(format!("{target} crashed when it ran and was rolled back from; naming it explicitly with --rollback overrides this"));
    }
    let Some(running) = running else {
        return Ok(Move::Forward); // nothing is running from a runtime yet: nothing to drop
    };
    if running == target {
        return Ok(Move::Same);
    }
    if git::rev_parse(mirror, running).is_err() {
        return if rollback {
            Ok(Move::Sideways)
        } else {
            Err(format!("the running version {running} is not in the source, so whether {target} is older cannot be told; use --rollback if you mean it"))
        };
    }
    if git::is_ancestor(mirror, target, running) {
        return if rollback {
            Ok(Move::Rollback)
        } else {
            let n = git::run(
                mirror,
                &["rev-list", "--count", &format!("{target}..{running}")],
            )
            .unwrap_or_default();
            Err(format!("{target} is an ancestor of the running {running}: moving there would drop {n} commit(s). Use --rollback to do that on purpose"))
        };
    }
    if git::is_ancestor(mirror, running, target) {
        Ok(Move::Forward)
    } else {
        Ok(Move::Sideways)
    }
}

// ---- building ----------------------------------------------------------------------------------------

/// How long a build or check step may run: an hour. `MASON_UPDATE_SHELL_TIMEOUT_SECS`
/// changes it.
fn shell_deadline() -> std::time::Duration {
    std::env::var("MASON_UPDATE_SHELL_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|s| *s > 0.0)
        .map_or(
            std::time::Duration::from_secs(3600),
            std::time::Duration::from_secs_f64,
        )
}

/// Run `cmd`, keeping everything it said in `log`. An error carries its last lines.
pub(crate) fn shell(cwd: &Path, cmd: &str, log: &Path, env: &[(&str, &str)]) -> Result<(), String> {
    let limit = shell_deadline();
    let out = match mason_landing::proc::output(
        Command::new("sh")
            .args(["-c", cmd])
            .current_dir(cwd)
            .envs(env.iter().copied()),
        limit,
    ) {
        Ok(o) => o,
        Err(mason_landing::proc::ProcError::Spawn(e)) => return Err(e.to_string()),
        Err(mason_landing::proc::ProcError::TimedOut { stdout, stderr }) => {
            let mut text = String::from_utf8_lossy(&stdout).to_string();
            text.push_str(&String::from_utf8_lossy(&stderr));
            let _ = std::fs::write(log, &text);
            let tail: Vec<&str> = text.lines().rev().take(12).collect();
            return Err(format!(
                "`{cmd}` timed out after {}s and was killed:\n{}",
                limit.as_secs(),
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            ));
        }
    };
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::write(log, &text);
    if out.status.success() {
        Ok(())
    } else {
        let tail: Vec<&str> = text.lines().rev().take(12).collect();
        let lead = if out.status.code() == Some(TRY_LATER_EXIT) {
            format!("{TRY_LATER}: ")
        } else {
            String::new()
        };
        Err(format!(
            "{lead}`{cmd}` failed:\n{}",
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        ))
    }
}

/// How long one `codesign` may take. Signing with a real identity reads the private key from
/// the login keychain; if macOS is waiting for someone to approve that in a dialog, the update
/// fails after this instead of hanging, and the running runtime stays.
pub const SIGN_TIMEOUT: Duration = Duration::from_secs(120);

/// The `codesign` arguments for one installed binary. With an identity, the binary gets the
/// hardened runtime (needed for notarization, harmless otherwise) and a team-anchored
/// designated requirement; without one it is signed ad hoc. Either way the identifier is
/// `com.brianm998.mason.<name>`, the same across builds.
pub fn codesign_args(path: &Path, identity: Option<&str>) -> Vec<std::ffi::OsString> {
    codesign_args_as(path, &identifier_of(path), identity)
}

fn identifier_of(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!("com.brianm998.mason.{name}")
}

fn codesign_args_as(
    path: &Path,
    identifier: &str,
    identity: Option<&str>,
) -> Vec<std::ffi::OsString> {
    let mut a: Vec<std::ffi::OsString> = vec!["--sign".into()];
    match identity {
        Some(id) => {
            a.push(id.into());
            a.push("--options".into());
            a.push("runtime".into());
        }
        None => a.push("-".into()),
    }
    a.push("--force".into());
    a.push("--identifier".into());
    a.push(identifier.into());
    a.push(path.into());
    a
}

/// Sign an installed binary (macOS only), with `identity` or ad hoc. An unsigned binary has
/// no identity the system can cache, so the system tccd re-evaluates it on every privacy
/// check. masond is the responsible process for everything the pipeline runs on the external
/// volume, so an unsigned masond kept the system tccd at 100% CPU, and WindowServer, waiting
/// on it for Input Monitoring checks, froze the screen and was killed by its watchdog
/// (2026-11-12). x86_64 linkers do not sign. A signing failure fails the build rather than
/// installing an unsigned runtime.
pub fn sign_installed(path: &Path, identity: Option<&str>) -> Result<(), String> {
    sign_as(path, &identifier_of(path), identity)
}

/// [`sign_installed`] with the identifier named: an app bundle's is not its file name.
pub fn sign_as(path: &Path, identifier: &str, identity: Option<&str>) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    let mut child = Command::new("/usr/bin/codesign")
        .args(codesign_args_as(path, identifier, identity))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("running codesign on {}: {e}", path.display()))?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if started.elapsed() >= SIGN_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "codesign {} did not finish in {} s; if it is waiting for keychain \
                     approval, sign once from Terminal and choose Always Allow",
                    path.display(),
                    SIGN_TIMEOUT.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("waiting for codesign: {e}")),
        }
    };
    if !status.success() {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut e, &mut err);
        }
        return Err(format!(
            "codesign {} failed: {}",
            path.display(),
            err.trim()
        ));
    }
    Ok(())
}

/// How many jobs a self-update build may run at once: an eighth of the machine, at least 2,
/// or `MASON_UPDATE_BUILD_JOBS`. It holds one `compile` slot, but cargo would otherwise use
/// every core for it: on 2026-11-18 a release build of the daemon ran at about 12 cores while
/// the owner's iMac Pro was clamped to a third of its speed for heat.
pub fn update_build_jobs(cpus: usize, env: Option<&str>) -> usize {
    env.and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or((cpus / 8).max(2))
}

/// Build `sha` into `runtimes/<sha>/`: a clean copy of the source at that
/// commit, the configured build, the binaries copied, then the READY mark.
/// Safe to repeat; an already complete runtime is left alone.
pub fn build(cfg: &UpdateCfg, rt: &Runtimes, sha: &str) -> Result<(), String> {
    if rt.is_ready(sha) {
        return Ok(());
    }
    let src = rt.root.join("src").join(sha);
    let _ = std::fs::remove_dir_all(&src);
    std::fs::create_dir_all(&src).map_err(|e| e.to_string())?;
    let log = rt.root.join(format!("{sha}.log"));
    let sh = |cwd: &Path, cmd: &str| shell(cwd, cmd, &log, &[]);
    sh(
        &rt.root,
        &format!(
            "git --git-dir='{}' archive {sha} | tar -x -C '{}'",
            rt.mirror().display(),
            src.display()
        ),
    )?;
    let cpus = std::thread::available_parallelism().map_or(8, |n| n.get());
    let jobs = update_build_jobs(
        cpus,
        std::env::var("MASON_UPDATE_BUILD_JOBS").ok().as_deref(),
    );
    // The source is a `git archive`: the build cannot read its commit from git, so it is told.
    shell(
        &src,
        &cfg.build,
        &log,
        &[
            ("CARGO_BUILD_JOBS", &jobs.to_string()),
            ("MASON_BUILD_SHA", sha),
        ],
    )?;
    let dest = rt.root.join(format!("{sha}.partial"));
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    for b in &cfg.bins {
        let from = src.join(&cfg.out_dir).join(b);
        if !from.is_file() {
            if b == "masond" || b == "step-host" || b == "mason-mcp" {
                return Err(format!("the build did not produce {}", from.display()));
            }
            continue; // the optional ones (fake-claude, mason) may be absent
        }
        std::fs::copy(&from, dest.join(b)).map_err(|e| format!("copying {b}: {e}"))?;
        sign_installed(&dest.join(b), cfg.sign_identity.as_deref())?;
    }
    std::fs::write(dest.join("SHA"), sha).map_err(|e| e.to_string())?;
    // What this build can read, asked of the build itself (#2376), before it is marked complete.
    Runtimes::write_compat(&dest);
    std::fs::write(dest.join("READY"), "").map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(rt.dir(sha));
    std::fs::rename(&dest, rt.dir(sha)).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&src);
    Ok(())
}

/// [`build`] under a `compile` lease. An update the owner started goes ahead of all task work
/// and past the heat hold (s868); an automatic one is ranked below all task work (s473) until
/// it has waited `update_wait_max_s`. A build that is already complete asks for nothing, and one
/// that is finished while the request waits (made by hand, or on a node) is noticed on the next
/// poll: the request is closed and nothing is built (#1953). When the lease would wait, or heat
/// holds it, a paired node may build it instead (`build_on_nodes`); a node that fails leaves the
/// local build as it was.
pub fn build_leased(
    d: &Arc<Daemon>,
    cfg: &UpdateCfg,
    rt: &Runtimes,
    sha: &str,
    owner: bool,
) -> Result<(), String> {
    if rt.is_ready(sha) {
        return Ok(());
    }
    let begun = Instant::now();
    if crate::node_build::build_runtime_on_node(
        d,
        cfg,
        rt,
        sha,
        &crate::node_build::Product::Coordinator,
        &|| crate::node_build::lease_would_wait(&d.broker, "self-update build probe", owner),
    )
    .is_some()
    {
        return Ok(());
    }
    if rt.is_ready(sha) {
        return Ok(());
    }
    crate::node_build::set_where(d, Some("this machine".into()), None);
    let started = Instant::now();
    let r = with_compile_lease(
        &d.broker,
        "self-update build",
        owner,
        Duration::from_secs(cfg.update_wait_max_s),
        &|| started.elapsed(),
        &|| {
            if let Ok(mut s) = d.update_status.lock() {
                s.log.push(crate::sched::OWNER_UPDATE_NOTE.to_string());
            }
        },
        &|| rt.is_ready(sha),
        || build(cfg, rt, sha),
    );
    match r {
        None => {
            let line = format!(
                "found a finished build of {}; not building",
                &sha[..sha.len().min(10)]
            );
            tracing::info!("{line}");
            if let Ok(mut s) = d.update_status.lock() {
                s.log.push(line);
                s.build_where = Some("found".into());
                s.build_secs = None;
            }
            d.poke();
            Ok(())
        }
        Some(r) => {
            if r.is_ok() {
                crate::node_build::set_where(
                    d,
                    Some("this machine".into()),
                    Some(begun.elapsed().as_secs()),
                );
            }
            r
        }
    }
}

/// Does the update's `compile` request go ahead of task work and past the heat hold? The
/// owner's does at once; an automatic one after `wait_max` (s868). Pure.
pub fn update_promoted(owner: bool, waited: Duration, wait_max: Duration) -> bool {
    owner || waited >= wait_max
}

/// Wait for a `compile` slot, run `f`, give the slot back. The request starts at the rank
/// [`update_promoted`] gives it and is reopened ahead of task work once an automatic one has
/// waited long enough. `elapsed` is the clock; `on_promoted` is told when the rank rises.
/// `done` is asked before the request and on every poll: when it turns true the request is closed
/// and `None` comes back without `f` having run.
#[allow(clippy::too_many_arguments)]
pub fn with_compile_lease<T>(
    broker: &crate::sched::Broker,
    label: &str,
    owner: bool,
    wait_max: Duration,
    elapsed: &dyn Fn() -> Duration,
    on_promoted: &dyn Fn(),
    done: &dyn Fn() -> bool,
    f: impl FnOnce() -> T,
) -> Option<T> {
    // Whatever `f` would make is there already: ask for nothing.
    if done() {
        return None;
    }
    let mut promoted = update_promoted(owner, elapsed(), wait_max);
    let mut lease = broker.lease_open_update(label, promoted);
    if promoted {
        on_promoted();
    }
    loop {
        // Checked on every poll: a build finished while this waits is not made again.
        if done() {
            broker.lease_close(lease);
            return None;
        }
        match broker.lease_poll(lease) {
            crate::sched::LeaseState::Granted { .. } => break,
            // Closed under us (a daemon shutting down): build anyway rather than hang.
            crate::sched::LeaseState::Gone => break,
            _ => {
                if !promoted && update_promoted(owner, elapsed(), wait_max) {
                    promoted = true;
                    broker.lease_close(lease);
                    lease = broker.lease_open_update(label, true);
                    on_promoted();
                    continue;
                }
                std::thread::sleep(Duration::from_millis(500))
            }
        }
    }
    if done() {
        broker.lease_close(lease);
        return None;
    }
    let r = f();
    broker.lease_close(lease);
    Some(r)
}

/// What decides whether an automatic self-update goes now (s473).
#[derive(Clone, Debug, Default)]
pub struct GapInput {
    /// When the daemon last took over to a new runtime; `None`: never, or unknown.
    pub last_update_ms: Option<u64>,
    pub now_ms: u64,
    pub min_gap_s: u64,
    /// The floor between takeovers in every branch (`takeover_floor_s`); 0 is off.
    pub floor_s: u64,
    /// `[auto] urgent_min_gap_s`: the gap an urgent update keeps; `None` uses the floor.
    pub urgent_min_gap_s: Option<u64>,
    /// The last takeover failed or was rolled back: the floor does not hold the next one.
    pub last_failed: bool,
    /// The waiting update fixes the updater or a takeover bug.
    pub urgent: bool,
    /// Pipeline tasks holding resources now.
    pub steps_running: usize,
    /// No agent is past its first hour and no landing is verifying.
    pub quiet: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gap {
    Take(&'static str),
    /// Not before `next_ms`, the end of the gap.
    Wait {
        next_ms: u64,
    },
}

/// Take the update, or wait. Urgent updates, a machine with no step running, a first update
/// and a gap of 0 go at once; otherwise the update waits out the gap, except that from the
/// gap's half-way mark a quiet moment is taken.
///
/// Before any of that, a takeover inside the floor (or, for an urgent update, inside its own
/// gap) waits, unless the last takeover failed or was rolled back (#2360). A `min_gap_s` of 0
/// turns the whole gap off, the floor too. Rollbacks never come here (`req.rollback` skips it).
pub fn gap_decision(i: &GapInput) -> Gap {
    let d = gap_decision_unfloored(i);
    if let (Gap::Take(_), Some(last), false, true) =
        (&d, i.last_update_ms, i.last_failed, i.min_gap_s > 0)
    {
        let floor_s = if i.urgent {
            i.urgent_min_gap_s.unwrap_or(i.floor_s)
        } else {
            i.floor_s
        };
        let next_ms = last.saturating_add(floor_s.saturating_mul(1000));
        if i.now_ms < next_ms {
            return Gap::Wait { next_ms };
        }
    }
    d
}

fn gap_decision_unfloored(i: &GapInput) -> Gap {
    if i.urgent {
        return Gap::Take("urgent");
    }
    if i.steps_running == 0 {
        return Gap::Take("no step is running");
    }
    let Some(last) = i.last_update_ms else {
        return Gap::Take("no earlier update");
    };
    let gap_ms = i.min_gap_s.saturating_mul(1000);
    let next_ms = last.saturating_add(gap_ms);
    let since = i.now_ms.saturating_sub(last);
    if gap_ms == 0 || since >= gap_ms {
        return Gap::Take("the gap is over");
    }
    if i.quiet && since >= gap_ms / 2 {
        return Gap::Take("a quiet moment");
    }
    Gap::Wait { next_ms }
}

/// Where the daemon stands for the gap: last takeover from the boot log, tasks, a quiet moment.
fn gap_input(d: &Daemon, cfg: &UpdateCfg, urgent: bool) -> GapInput {
    let rt = Runtimes::new(&d.cfg.data_dir);
    let now = now_ms();
    let last = Boots::new(&rt)
        .all()
        .iter()
        .rev()
        .find(|b| b.event == "start")
        .map(|b| b.at_ms);
    let (n, oldest) = d.broker.task_work(now);
    let last_failed = match (last, rt.rollback()) {
        (Some(l), Some((at, ..))) => at >= l,
        _ => false,
    };
    GapInput {
        last_update_ms: last,
        now_ms: now,
        min_gap_s: cfg.min_gap_s,
        floor_s: cfg.takeover_floor_s,
        urgent_min_gap_s: cfg.auto.urgent_min_gap_s,
        last_failed,
        urgent,
        steps_running: n,
        quiet: oldest < 3_600_000 && d.landing.busy_projects().is_empty(),
    }
}

/// The prefix of the error of an automatic update that is held for the gap.
pub const HELD: &str = "held for the update window";

/// The exit code a build script uses for "a host or the network is away; try again later"
/// (`EX_TEMPFAIL`).
pub const TRY_LATER_EXIT: i32 = 75;

/// Starts the error of an update that failed for a reason outside the build itself: a host or
/// the network is briefly away. The planner retries those within minutes (#2012).
pub const TRY_LATER: &str = "try again later";

/// Is this update error an environmental one (see [`TRY_LATER`])?
pub fn is_try_later(err: &str) -> bool {
    err.starts_with(TRY_LATER)
}

/// The most lines of the self-test's output the updater reports.
const SELFTEST_LINES: usize = 200;

/// The first [`SELFTEST_LINES`] lines of the output file, and a note where the rest is.
fn selftest_head(path: &Path) -> String {
    use std::io::Read;
    let mut buf = Vec::new();
    if let Ok(f) = std::fs::File::open(path) {
        // A few hundred KB is plenty for 200 lines; the child may write megabytes.
        let _ = f.take(256 * 1024).read_to_end(&mut buf);
    }
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = lines
        .iter()
        .take(SELFTEST_LINES)
        .map(|l| l.chars().take(1000).collect())
        .collect();
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if lines.len() > SELFTEST_LINES || size > 256 * 1024 {
        out.push("... (cut)".into());
    }
    out.push(format!("(full output: {})", path.display()));
    out.join("\n")
}

/// Run the new build's own self-test (`masond selftest --db COPY`) on a copy of
/// the database, with a time limit. Its stdout and stderr go to a file next to the copy
/// (never a pipe, so it cannot block on a large message); Ok carries the head of what it said,
/// and so does the error, on a failure or a timeout.
pub fn selftest(
    rt: &Runtimes,
    sha: &str,
    db_copy: &Path,
    config_dir: &Path,
    limit: std::time::Duration,
) -> Result<String, String> {
    let out_path = db_copy.with_extension("selftest-output.txt");
    let file = std::fs::File::create(&out_path).map_err(|e| {
        format!(
            "cannot write the self-test output {}: {e}",
            out_path.display()
        )
    })?;
    let file2 = file.try_clone().map_err(|e| e.to_string())?;
    let mut child = Command::new(rt.masond(sha))
        .args(["selftest", "--db"])
        .arg(db_copy)
        .arg("--config-dir")
        .arg(config_dir)
        .stdout(file)
        .stderr(file2)
        .spawn()
        .map_err(|e| format!("cannot run the new build: {e}"))?;
    let end = std::time::Instant::now() + limit;
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(st) => break st,
            None if std::time::Instant::now() > end => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "the self-test did not finish in {} s; it last said:\n{}",
                    limit.as_secs(),
                    selftest_head(&out_path)
                ));
            }
            None => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    };
    let said = selftest_head(&out_path);
    if status.success() {
        let kept: Vec<&str> = said
            .lines()
            .filter(|l| !l.starts_with("(full output:"))
            .collect();
        Ok(kept.join("\n").trim().to_string())
    } else {
        Err(format!("the self-test failed:\n{said}"))
    }
}

// ---- boots and rollback ------------------------------------------------------------------------------------

/// The record of starts. A start is a crash if the daemon did not live to be
/// called healthy before the next start.
pub struct Boots {
    path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Boot {
    pub at_ms: u64,
    pub sha: String,
    /// `start`, `healthy`, `refused` (a start that declined to run: not a crash) or
    /// `incompatible` (the database is from a newer build: not a crash either, #2376).
    pub event: String,
    /// On a `healthy` line: the database's schema version while it ran (absent on older lines).
    pub schema: Option<u32>,
}

impl Boots {
    pub fn new(rt: &Runtimes) -> Boots {
        Boots {
            path: rt.root.join("boots.log"),
        }
    }

    pub fn record(&self, at_ms: u64, sha: &str, event: &str) {
        self.record_with(at_ms, sha, event, None);
    }

    /// `record`, with the database's schema version as a fourth field (older loaders read only
    /// the first three).
    pub fn record_with(&self, at_ms: u64, sha: &str, event: &str, schema: Option<u32>) {
        use std::io::Write;
        if let Some(p) = self.path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = match schema {
                Some(v) => writeln!(f, "{at_ms} {sha} {event} {v}"),
                None => writeln!(f, "{at_ms} {sha} {event}"),
            };
        }
    }

    pub fn all(&self) -> Vec<Boot> {
        std::fs::read_to_string(&self.path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let mut p = l.split_whitespace();
                Some(Boot {
                    at_ms: p.next()?.parse().ok()?,
                    sha: p.next()?.to_string(),
                    event: p.next()?.to_string(),
                    schema: p.next().and_then(|v| v.parse().ok()),
                })
            })
            .collect()
    }

    /// Starts of `sha` within the window that never became healthy before the next start.
    pub fn crashes(&self, sha: &str, now_ms: u64, window_ms: u64) -> usize {
        crashes_in(&self.all(), sha, now_ms, window_ms)
    }
}

/// Pure: the crashes of `sha` in a boot log, counted when a new start is about
/// to be recorded: every earlier start in the window that was not followed by a
/// healthy mark (a healthy mark clears what came before it) is one.
pub fn crashes_in(log: &[Boot], sha: &str, now_ms: u64, window_ms: u64) -> usize {
    let mut open: Vec<u64> = vec![];
    for b in log.iter().filter(|b| b.sha == sha) {
        match b.event.as_str() {
            "start" => open.push(b.at_ms),
            "healthy" | "stopped" => open.clear(),
            // The start declined to run (a daemon already there, a port taken, a database from
            // a newer build): it cancels the start the loader recorded just before it.
            "refused" | "incompatible" => {
                open.pop();
            }
            _ => {}
        }
    }
    open.iter()
        .filter(|t| now_ms.saturating_sub(**t) <= window_ms)
        .count()
}

pub const CRASH_LIMIT: usize = 3;
pub const CRASH_WINDOW_MS: u64 = 5 * 60 * 1000;
/// The long rule: this many unclean exits of one runtime in [`LONG_CRASH_WINDOW_MS`] roll it
/// back, whether or not it was marked healthy in between.
pub const LONG_CRASH_LIMIT: usize = 5;
pub const LONG_CRASH_WINDOW_MS: u64 = 60 * 60 * 1000;

/// Pure: unclean exits of `sha` within the window. A `start` not followed by `stopped`,
/// `refused` or `incompatible` before the next start (or the end of the log, as a new start is
/// about to be recorded) is one; `healthy` does not clear it.
pub fn unclean_in(log: &[Boot], sha: &str, now_ms: u64, window_ms: u64) -> usize {
    let mut open: Option<u64> = None;
    let mut dead: Vec<u64> = vec![];
    for b in log.iter().filter(|b| b.sha == sha) {
        match b.event.as_str() {
            "start" => {
                dead.extend(open.replace(b.at_ms));
            }
            "stopped" | "refused" | "incompatible" => open = None,
            _ => {}
        }
    }
    dead.extend(open);
    dead.iter()
        .filter(|t| now_ms.saturating_sub(**t) <= window_ms)
        .count()
}

/// Which crash rule has fired for `sha`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// Three unhealthy starts in five minutes.
    Short,
    /// Five unclean exits in an hour.
    Long,
}

impl Rule {
    pub fn name(self) -> &'static str {
        match self {
            Rule::Short => "short",
            Rule::Long => "long",
        }
    }

    pub fn says(self) -> &'static str {
        match self {
            Rule::Short => "crashed three times in five minutes",
            Rule::Long => "exited uncleanly five times in an hour",
        }
    }
}

pub fn crash_rule(log: &[Boot], sha: &str, now_ms: u64) -> Option<Rule> {
    if crashes_in(log, sha, now_ms, CRASH_WINDOW_MS) >= CRASH_LIMIT {
        Some(Rule::Short)
    } else if unclean_in(log, sha, now_ms, LONG_CRASH_WINDOW_MS) >= LONG_CRASH_LIMIT {
        Some(Rule::Long)
    } else {
        None
    }
}

/// How far a start got. A runtime is healthy only after every one of these, then a delay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Milestone {
    StoreOpen,
    Recovered,
    Admitted,
    Serving,
}

pub const MILESTONES: [Milestone; 4] = [
    Milestone::StoreOpen,
    Milestone::Recovered,
    Milestone::Admitted,
    Milestone::Serving,
];

impl Milestone {
    pub fn name(self) -> &'static str {
        match self {
            Milestone::StoreOpen => "store-open",
            Milestone::Recovered => "recovered",
            Milestone::Admitted => "admitted",
            Milestone::Serving => "serving",
        }
    }

    /// The `boots.log` event for it.
    pub fn event(self) -> String {
        format!("reached-{}", self.name())
    }
}

/// Pure: when a start is due to be marked healthy. `None` until every milestone is in and the
/// delay after the last one (and after `started_ms`) has passed at `now_ms`; then the time it
/// became due.
pub fn healthy_due(
    reached: &[(Milestone, u64)],
    started_ms: u64,
    now_ms: u64,
    after: Duration,
) -> Option<u64> {
    let mut last = started_ms;
    for m in MILESTONES {
        last = last.max(reached.iter().find(|(r, _)| *r == m)?.1);
    }
    let due = last.saturating_add(after.as_millis() as u64);
    (now_ms >= due).then_some(due)
}

/// The last milestone a start reached, from its `reached-*` lines after its `start` line.
pub fn last_milestone(log: &[Boot], sha: &str) -> Option<String> {
    let mut last: Option<String> = None;
    for b in log.iter().filter(|b| b.sha == sha) {
        if b.event == "start" {
            last = None;
        } else if let Some(m) = b.event.strip_prefix("reached-") {
            last = Some(m.to_string());
        }
    }
    last
}

struct Tracker {
    boots: Boots,
    sha: String,
    after: Duration,
    store: PathBuf,
    config_dir: PathBuf,
    rt: Runtimes,
    started_ms: u64,
    reached: std::sync::Mutex<Vec<(Milestone, u64)>>,
}

static TRACKER: std::sync::OnceLock<Tracker> = std::sync::OnceLock::new();

/// A managed daemon (one run from `runtimes/<sha>/`) starts watching its own progress: each
/// milestone is written to `boots.log`, and `healthy` once all are in and `after` has passed
/// with the daemon still running.
pub fn track_health(
    data_dir: &Path,
    sha: &str,
    after: Duration,
    store: PathBuf,
    config_dir: PathBuf,
) {
    let t = Tracker {
        config_dir,
        rt: Runtimes::new(data_dir),
        boots: Boots::new(&Runtimes::new(data_dir)),
        sha: sha.to_string(),
        after,
        store,
        started_ms: now_ms(),
        reached: Default::default(),
    };
    if TRACKER.set(t).is_err() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("healthy".into())
        .spawn(|| {
            let Some(t) = TRACKER.get() else { return };
            loop {
                let seen = t.reached.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if healthy_due(&seen, t.started_ms, now_ms(), t.after).is_some() {
                    // The schema the database was at while this build ran: what a build with
                    // no COMPAT record can be said to read (#2376).
                    let schema = mason_store::db_needs(&t.store).ok().map(|(v, _)| v);
                    t.boots.record_with(now_ms(), &t.sha, "healthy", schema);
                    // The takeover held: the older backups can go (the restore points of this
                    // runtime and the one before it stay).
                    let keep = UpdateCfg::load(&t.config_dir)
                        .map_or(DEFAULT_BACKUPS_KEEP, |c| c.backups_keep);
                    t.rt.prune_backups(keep);
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
}

/// The running daemon reports a milestone (a no-op unless it is a managed runtime).
pub fn reached(m: Milestone) {
    let Some(t) = TRACKER.get() else { return };
    let mut r = t.reached.lock().unwrap_or_else(|e| e.into_inner());
    if r.iter().any(|(x, _)| *x == m) {
        return;
    }
    let at = now_ms();
    r.push((m, at));
    t.boots.record(at, &t.sha, &m.event());
}

/// What a runtime can read, or what a database needs: the schema version and the event kinds.
/// A build's `COMPAT` file is its own; a database's comes from [`mason_store::db_needs`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compat {
    pub schema: u32,
    pub kinds: std::collections::BTreeSet<String>,
}

/// What a database needs (the same shape as what a runtime reads).
pub type Needs = Compat;

impl Compat {
    /// What this very build reads.
    pub fn this_build() -> Compat {
        Compat {
            schema: mason_store::migrations::SCHEMA_VERSION,
            kinds: mason_store::event_kinds()
                .iter()
                .map(|k| k.to_string())
                .collect(),
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::json!({"schema": self.schema, "kinds": self.kinds}).to_string()
    }

    pub fn parse(text: &str) -> Option<Compat> {
        let v: serde_json::Value = serde_json::from_str(text.trim()).ok()?;
        Some(Compat {
            schema: u32::try_from(v["schema"].as_u64()?).ok()?,
            kinds: v["kinds"]
                .as_array()?
                .iter()
                .map(|k| k.as_str().map(String::from))
                .collect::<Option<_>>()?,
        })
    }

    /// What the database needs that `self` cannot read, or `None` when it can read it all.
    pub fn lacks(&self, needs: &Needs) -> Option<String> {
        let mut said = vec![];
        if self.schema < needs.schema {
            said.push(format!(
                "reads schema up to {}, the database is at {}",
                self.schema, needs.schema
            ));
        }
        let missing: Vec<&str> = needs
            .kinds
            .iter()
            .filter(|k| !self.kinds.contains(*k))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            said.push(format!(
                "does not know the event kind(s) {}",
                missing.join(", ")
            ));
        }
        (!said.is_empty()).then(|| said.join("; "))
    }
}

/// A runtime a start could go back to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub sha: String,
    /// Complete: built, copied and marked.
    pub ready: bool,
    /// Crashed when it ran, and was rolled back from.
    pub bad: bool,
    /// Its `COMPAT`, absent for a runtime built before #2376.
    pub compat: Option<Compat>,
}

/// Why `c` cannot read a database that needs `needs`, or `None` when it can. A runtime with no
/// `COMPAT` can only read what it last ran healthy on (the schema on its `healthy` boot lines);
/// with no such record it is treated as unable.
pub fn cannot_read(c: &Candidate, needs: &Needs, log: &[Boot]) -> Option<String> {
    if let Some(compat) = &c.compat {
        return compat.lacks(needs);
    }
    let ran = log
        .iter()
        .filter(|b| b.sha == c.sha && b.event == "healthy")
        .filter_map(|b| b.schema)
        .max();
    match ran {
        Some(v) if v >= needs.schema => None,
        Some(v) => Some(format!(
            "has no COMPAT record and last ran healthy on schema {v}, the database is at {}",
            needs.schema
        )),
        None => Some("has no COMPAT record and no record of a schema it ran on".into()),
    }
}

/// What a start should do: run `sha` as it is, or roll back first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Run(String),
    /// Three crashes of `from` in the window, or a database it cannot read: run `to` instead,
    /// which can read the database as it is.
    RollBack {
        from: String,
        to: String,
    },
    /// Crashing and nothing to go back to: run it anyway and say so.
    RunAnyway {
        sha: String,
        crashes: usize,
    },
    /// Nothing that exists can read the database: set it aside, put back the backup taken
    /// before `from` took over, and run `to` (the runtime that backup belongs to).
    Restore {
        from: String,
        to: String,
        backup: PathBuf,
        why: String,
    },
    /// Nothing can read the database and there is no backup to go back to: run nothing new.
    Stranded {
        from: String,
        why: String,
    },
}

/// Called at a managed start, before this start is recorded: the earlier starts of `current`
/// that died, three within five minutes, mean it is rolled back; so does a last boot that was
/// refused for a newer database (`incompatible`), at once.
///
/// `needs` is what the database needs (`None`: it cannot be read, as on a first start).
/// `cands` are the runtimes to go back to, in the order to try (`previous` first). A runtime is
/// rolled back to only when it is ready, not bad, and reads the database. `backup` is the
/// pre-takeover backup of the takeover into `current`, if there is one; it is restored to
/// `previous` only when `previous` can read it.
pub fn decide(
    current: &str,
    previous: Option<&str>,
    log: &[Boot],
    now_ms: u64,
    needs: Option<&Needs>,
    cands: &[Candidate],
    backup: Option<(&Path, &Needs)>,
) -> Decision {
    let crashes = crashes_in(log, current, now_ms, CRASH_WINDOW_MS).max(unclean_in(
        log,
        current,
        now_ms,
        LONG_CRASH_WINDOW_MS,
    ));
    let tripped = crash_rule(log, current, now_ms).is_some();
    let refused = log
        .iter()
        .rfind(|b| b.sha == current)
        .is_some_and(|b| b.event == "incompatible");
    if !tripped && !refused {
        return Decision::Run(current.into());
    }
    let usable: Vec<&Candidate> = cands.iter().filter(|c| c.ready && !c.bad).collect();
    let roll = |to: &str| Decision::RollBack {
        from: current.into(),
        to: to.into(),
    };
    let Some(needs) = needs else {
        return match usable.first() {
            Some(c) => roll(&c.sha),
            None if refused => Decision::Stranded {
                from: current.into(),
                why: "the database cannot be read and there is no runtime to go back to".into(),
            },
            None => Decision::RunAnyway {
                sha: current.into(),
                crashes,
            },
        };
    };
    if let Some(c) = usable.iter().find(|c| cannot_read(c, needs, log).is_none()) {
        return roll(&c.sha);
    }
    if usable.is_empty() && !refused {
        // Nothing to go back to: the old behaviour.
        return Decision::RunAnyway {
            sha: current.into(),
            crashes,
        };
    }
    let why = if usable.is_empty() {
        "there is no other complete runtime".to_string()
    } else {
        usable
            .iter()
            .map(|c| {
                format!(
                    "{} {}",
                    &c.sha[..c.sha.len().min(12)],
                    cannot_read(c, needs, log).unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    };
    let restore_to = previous
        .and_then(|p| usable.iter().find(|c| c.sha == p))
        .filter(|c| match backup {
            Some((_, b)) => cannot_read(c, b, log).is_none(),
            None => false,
        });
    match (restore_to, backup) {
        (Some(c), Some((path, _))) => Decision::Restore {
            from: current.into(),
            to: c.sha.clone(),
            backup: path.to_path_buf(),
            why,
        },
        _ => Decision::Stranded {
            from: current.into(),
            why,
        },
    }
}

/// Put the live database aside and a backup in its place (#2376). The backup is first copied
/// to `<db>.restoring`, synced and opened, so a copy that fails leaves the live database where it
/// was. Then the live files (`-wal` and `-shm` with them) are moved, never deleted, to
/// `<backups>/stranded-<now>.db` and the copy is renamed into place; a failure there puts them
/// back. Returns the stranded file and the last event sequence of it and of the restored copy.
pub fn restore_database(
    db: &Path,
    backup: &Path,
    backups: &Path,
    now_ms: u64,
) -> Result<(PathBuf, u64, u64), String> {
    std::fs::create_dir_all(backups).map_err(|e| e.to_string())?;
    let stranded = backups.join(format!("stranded-{now_ms}.db"));
    let lost = last_seq_of(db);
    let tmp = with_suffix(db, ".restoring");
    let kept = copy_and_check(backup, &tmp)
        .map_err(|e| format!("cannot copy {} into place: {e}", backup.display()))
        .and_then(|kept| {
            swap_in(db, &tmp, &stranded)?;
            Ok(kept)
        });
    // Gone already when it was renamed into place.
    let _ = std::fs::remove_file(&tmp);
    Ok((stranded, lost, kept?))
}

fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut o = p.as_os_str().to_os_string();
    o.push(suffix);
    PathBuf::from(o)
}

fn sync_file(p: &Path) -> std::io::Result<()> {
    std::fs::OpenOptions::new().write(true).open(p)?.sync_all()
}

/// Copy `backup` to `tmp`, sync it and open it. Returns its last event sequence.
fn copy_and_check(backup: &Path, tmp: &Path) -> Result<u64, String> {
    let _ = std::fs::remove_file(tmp);
    std::fs::copy(backup, tmp).map_err(|e| e.to_string())?;
    sync_file(tmp).map_err(|e| e.to_string())?;
    let seq = mason_store::db_last_seq(tmp).map_err(|e| format!("the copy does not open: {e}"));
    // What opening a database in WAL mode leaves beside it.
    for ext in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(with_suffix(tmp, ext));
    }
    seq
}

/// Move the live files to `stranded` and `tmp` to `db`; on any failure, put them back.
fn swap_in(db: &Path, tmp: &Path, stranded: &Path) -> Result<(), String> {
    let mut moved = vec![];
    let done = (|| {
        for ext in ["", "-wal", "-shm"] {
            let from = with_suffix(db, ext);
            if from.exists() {
                let to = with_suffix(stranded, ext);
                move_file(&from, &to, &|a, b| std::fs::rename(a, b))
                    .map_err(|e| format!("cannot move {} aside: {e}", from.display()))?;
                moved.push((from, to));
            }
        }
        std::fs::rename(tmp, db)
            .map_err(|e| format!("cannot move {} into place: {e}", tmp.display()))
    })();
    done.map_err(|mut why| {
        for (from, to) in moved.iter().rev() {
            if let Err(e) = move_file(to, from, &|a, b| std::fs::rename(a, b)) {
                why.push_str(&format!(
                    "; {} could not be put back and is at {}: {e}",
                    from.display(),
                    to.display()
                ));
            }
        }
        why
    })
}

/// Rename `from` to `to`, or copy it there when they are on different volumes. `from` goes
/// only once the copy is synced, and a failed copy leaves no part of `to`. `rename` is a seam
/// for the test.
fn move_file(
    from: &Path,
    to: &Path,
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    match rename(from, to) {
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {}
        other => return other,
    }
    std::fs::copy(from, to)
        .and_then(|_| sync_file(to))
        .and_then(|()| std::fs::remove_file(from))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(to);
        })
}

/// Why a start must not go on to create an empty store (#3996): there is no database at `db`,
/// yet `rt` holds a database set aside or a pre-takeover backup. `None` when there is a database
/// or nothing that says there was one.
pub fn missing_database(db: &Path, rt: &Runtimes) -> Option<String> {
    if !matches!(db.try_exists(), Ok(false)) {
        return None;
    }
    let dir = rt.backups_dir();
    let mut left: Vec<String> = rt
        .backup_files()
        .into_iter()
        .map(|(n, _)| n)
        .filter(|n| (n.starts_with("stranded-") || n.starts_with("store-")) && n.ends_with(".db"))
        .collect();
    if left.is_empty() {
        return None;
    }
    left.sort();
    Some(format!(
        "there is no database at {}, but {} holds {}; not starting with an empty one. Copy one of them to that path (removing any -wal and -shm files beside it first), or move them out of that directory to start afresh",
        db.display(),
        dir.display(),
        left.join(", ")
    ))
}

fn last_seq_of(db: &Path) -> u64 {
    mason_store::db_last_seq(db).unwrap_or(0)
}

// ---- the update itself --------------------------------------------------------------------------------------

/// Where an update is, for `mason update` to show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// `idle`, `fetching`, `building`, `testing`, `waiting for landing`, `taking over`, `failed`.
    pub phase: String,
    pub target: Option<String>,
    pub error: Option<String>,
    pub log: Vec<String>,
    /// While `waiting for landing`: the batches being waited for.
    pub wait: Option<Wait>,
    /// Where the build ran: `building on marmot` while it does, then the machine's name
    /// (`this machine`, or `found` for a build that was already there).
    pub build_where: Option<String>,
    /// How long the build took, once it has.
    pub build_secs: Option<u64>,
    /// While a built update waits for landing batches: the commit it will take over to.
    /// A newer request is built meanwhile and takes its place (#3033).
    pub holding: Option<String>,
    /// A replacement for the held update is being built (the phase is then `fetching`,
    /// `building` or `testing`, and `target` is the replacement's).
    pub replacing: bool,
}

/// What a takeover is waiting for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wait {
    pub batches: Vec<WaitBatch>,
    /// The running checks and test-step suites waited for, one line each (#1329):
    /// `#1291 check (exit-scripts, marmot, 12 min)`.
    pub checks: Vec<String>,
    /// The latest time it will go ahead anyway, as a clock time (`20:53`).
    pub deadline: String,
    /// When the wait began, in ms since the epoch (0: unknown).
    pub since_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WaitBatch {
    pub project: String,
    pub id: u64,
    pub phase: String,
    pub tasks: Vec<u64>,
    /// The project's batch window, in minutes (0: batches go at once).
    pub window_min: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Request {
    pub channel: Option<Channel>,
    /// An exact commit instead of a channel.
    pub sha: Option<String>,
    pub rollback: bool,
    /// Allow a move to a runtime that cannot read the live database (#2376): the loader then
    /// goes back to a runtime that can, or restores the pre-takeover backup.
    pub restore: bool,
    /// Build and test, but do not take over.
    pub check_only: bool,
    /// Take over without waiting for running landing batches (they are abandoned).
    pub now: bool,
    /// Asked by a follower, not the owner: the gap between updates applies (s473).
    pub auto: bool,
    /// Started by the daemon's own planner (#1082), which has decided the moment: the gap
    /// between updates does not apply.
    pub planned: bool,
    /// A planned update of urgent priority: its build is not held behind task work.
    pub urgent: bool,
}

fn say(d: &Daemon, phase: &str, line: &str) {
    let mut s = d.update_status.lock().unwrap_or_else(|e| e.into_inner());
    s.phase = phase.into();
    s.log.push(line.into());
    drop(s);
    tracing::info!(phase, "{line}");
    d.poke();
}

fn fail(d: &Daemon, why: String) -> String {
    let mut s = d.update_status.lock().unwrap_or_else(|e| e.into_inner());
    s.phase = "failed".into();
    s.error = Some(why.clone());
    s.log.push(format!("failed: {why}"));
    drop(s);
    crate::takeover_cost::abort();
    d.poke();
    why
}

/// Resolve, check the direction, build, back up, self-test; then (unless asked
/// only to check) take over. Returns the commit it moved to (or would).
/// A failure at any step leaves the running daemon exactly as it was.
pub fn run(d: &Arc<Daemon>, req: &Request) -> Result<String, String> {
    run_as(d, req, None)
}

/// [`run`], or with `holding` the build of a replacement for the built update that waits for
/// landing batches (#3033): the status keeps that wait, a failure is left to the caller (the
/// held update goes ahead) and the take-over is the caller's.
fn run_as(d: &Arc<Daemon>, req: &Request, holding: Option<&str>) -> Result<String, String> {
    crate::takeover_cost::set_kind(crate::takeover_cost::kind_of(
        req.planned,
        req.urgent,
        req.auto,
    ));
    {
        let mut s = d.update_status.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = holding {
            s.phase = "fetching".into();
            s.replacing = true;
            s.holding = Some(h.to_string());
            s.target = None;
            s.error = None;
            s.build_where = None;
            s.build_secs = None;
            s.log.push(format!(
                "building a replacement for the waiting update to {}",
                &h[..h.len().min(12)]
            ));
        } else {
            if matches!(
                s.phase.as_str(),
                "fetching" | "building" | "testing" | "waiting for landing" | "taking over"
            ) {
                return Err("an update is already in progress".into());
            }
            *s = Status {
                phase: "fetching".into(),
                ..Default::default()
            };
        }
    }
    let go = || -> Result<String, String> {
        let cfg = UpdateCfg::load(&d.cfg.config_dir)?;
        let rt = Runtimes::new(&d.cfg.data_dir);
        let channel = req.channel.clone().unwrap_or_else(|| cfg.channel.clone());
        // The cross-builds for the nodes, started beside the coordinator's own build.
        let mut fleet: Option<crate::node_fleet::Handle> = None;
        let (target, running) = if channel == Channel::Release {
            prepare_release(d, req, &cfg, &rt)?
        } else {
            say(
                d,
                "fetching",
                &format!("fetching the source of {}", cfg.repo),
            );
            fetch_locked(d, &cfg, &rt).map_err(|e| format!("{TRY_LATER}: {e}"))?;
            let target = match &req.sha {
                Some(s) => git::rev_parse(&rt.mirror(), s)
                    .map_err(|_| format!("{s} is not a commit in the source"))?,
                None => resolve_for(d, &channel, &rt.mirror())?,
            };
            d.update_status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .target = Some(target.clone());
            let running = d.cfg.runtime_sha.clone().or_else(|| rt.current());
            let mv = check_move(
                &rt.mirror(),
                running.as_deref(),
                &target,
                req.rollback,
                &rt.bad(),
            )?;
            say(
                d,
                "fetching",
                &format!("{}: {target} ({mv:?})", channel.name()),
            );
            if mv == Move::Same && !req.rollback {
                return Err(format!("already running {target}"));
            }
            // The replacement is held to the waiting target too: no silent downgrade of it.
            if let Some(h) = holding {
                if h == target {
                    return Err(format!("the waiting update already goes to {target}"));
                }
                check_move(&rt.mirror(), Some(h), &target, req.rollback, &rt.bad())?;
            }
            if req.auto && !req.planned && !req.check_only && !req.rollback {
                // No commit message makes an update urgent (#2417): agent commits land in
                // this range. Urgency comes from the owner and the daemon's own facts, via
                // the planner, which sends a planned update.
                match gap_decision(&gap_input(d, &cfg, false)) {
                    Gap::Take(why) => {
                        *d.update_held.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        tracing::info!("self-update goes now: {why}");
                    }
                    Gap::Wait { next_ms } => {
                        let mut h = d.update_held.lock().unwrap_or_else(|e| e.into_inner());
                        let since = h.map_or_else(now_ms, |(s, _)| s);
                        *h = Some((since, next_ms));
                        drop(h);
                        d.poke();
                        return Err(format!("{HELD} (next window {})", clock_at(next_ms)));
                    }
                }
            }
            say(
                d,
                "building",
                &format!("building {target} into runtimes/{target}/"),
            );
            // An urgent planned update goes ahead of task work, as the owner's does (#1082).
            let promoted = !req.auto || req.urgent;
            if !req.check_only && !req.rollback {
                fleet = Some(crate::node_fleet::begin(d, &cfg, &target, promoted));
            }
            build_leased(d, &cfg, &rt, &target, promoted)?;
            (target, running)
        };
        // A manual move back must land on a runtime that can read the live database (#2376).
        if req.rollback && !req.restore && !req.check_only {
            if let Ok((schema, kinds)) = mason_store::db_needs(d.cfg.store_path()) {
                let c = Candidate {
                    sha: target.clone(),
                    ready: true,
                    bad: false,
                    compat: rt.compat(&target),
                };
                let needs = Needs { schema, kinds };
                if let Some(why) = cannot_read(&c, &needs, &Boots::new(&rt).all()) {
                    return Err(format!(
                        "{target} cannot read the live database: it {why}. Use --restore to go there anyway"
                    ));
                }
            }
        }
        // Prove it on a copy of the real database, in a sandbox, before it is allowed near the real one.
        say(
            d,
            "testing",
            "backing up the database, then the new build's self-test",
        );
        let backups = rt.backups_dir();
        std::fs::create_dir_all(&backups).map_err(|e| e.to_string())?;
        // A damaged page must not be copied into a backup that replaces a good one.
        let report = d
            .store
            .quick_check()
            .map_err(|e| format!("could not check the database: {e}"))?;
        if !report.is_empty() {
            let why = format!(
                "the database failed PRAGMA quick_check, so no backup was taken: {}",
                report.join("; ")
            );
            rt.leave_alert(&format!(
                "The masond update stopped: {why}. The kept backups were left as they are."
            ));
            return Err(why);
        }
        let from = running.clone().unwrap_or_else(|| "dev".into());
        // `--check` keeps no backup: nothing will restore it, so the one copy it makes is the
        // self-test's own, and it goes when the self-test ends.
        let backup = backups.join(format!(
            "store-{}-{}.db",
            now_ms(),
            &from[..from.len().min(12)]
        ));
        let copy = backups.join(format!("selftest-{}.db", std::process::id()));
        if req.check_only {
            d.store
                .backup_to(&copy)
                .map_err(|e| format!("could not back up the database: {e}"))?;
        } else {
            d.store
                .backup_to(&backup)
                .map_err(|e| format!("could not back up the database: {e}"))?;
            std::fs::copy(&backup, &copy).map_err(|e| e.to_string())?;
        }
        let limit = std::time::Duration::from_secs(600);
        let said = selftest(&rt, &target, &copy, &d.cfg.config_dir, limit);
        let _ = std::fs::remove_file(&copy);
        // Keep the output file when the self-test failed: the error names it.
        if said.is_ok() {
            let _ = std::fs::remove_file(copy.with_extension("selftest-output.txt"));
        }
        for ext in ["db-wal", "db-shm"] {
            let _ = std::fs::remove_file(copy.with_extension(ext));
        }
        let said = said.inspect_err(|_| {
            // Nothing will restore a backup of a build that never took over.
            if !req.check_only {
                let _ = std::fs::remove_file(&backup);
            }
        })?;
        for l in said.lines() {
            say(d, "testing", l);
        }
        if req.check_only {
            say(
                d,
                "idle",
                &if channel == Channel::Release {
                    format!("checked: release {target} is downloaded, verified and passes its self-test; not taking over (--check)")
                } else {
                    format!("checked: {target} builds and passes its self-test; not taking over (--check)")
                },
            );
            d.update_status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .phase = "idle".into();
            d.poke();
            return Ok(target);
        }
        // The nodes get the same commit before this daemon takes over, so the fleet changes
        // version together. Nothing here can fail the update: a node that cannot be reached is
        // sent its runtime when it returns.
        if let Some(h) = &fleet {
            let wait = Duration::from_secs(cfg.update_wait_max_s);
            crate::node_fleet::deliver(d, &cfg, &target, h, wait);
        }
        // The database as it was before `target` takes it: what a loader puts back if nothing
        // that exists can read what `target` leaves behind. A move back has no such backup.
        if !req.rollback {
            rt.set_backup_for(&target, &backup);
        }
        if holding.is_some() {
            say(
                d,
                "testing",
                &format!(
                    "the replacement {target} passed its self-test; it takes over in place of the waiting update; backup {}",
                    backup.display()
                ),
            );
            return Ok(target);
        }
        say(
            d,
            "taking over",
            &format!(
                "taking over: {from} -> {target}; step hosts keep running; backup {}",
                backup.display()
            ),
        );
        Ok(target)
    };
    match go() {
        Ok(t) => Ok(t),
        // A replacement that fails leaves the status to the wait it came from.
        Err(e) if holding.is_some() => Err(e),
        Err(e) if e.starts_with(HELD) => {
            // Not a failure: the update waits for its window.
            d.update_status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .phase = "idle".into();
            d.poke();
            Err(e)
        }
        Err(e) => Err(fail(d, e)),
    }
}

/// The `release` channel's part before the common tail: look at the newest release, refuse a
/// downgrade, download, verify and unpack it into `runtimes/<version>/` (complete or absent).
/// Returns the version to run and the version that runs now.
fn prepare_release(
    d: &Arc<Daemon>,
    req: &Request,
    cfg: &UpdateCfg,
    rt: &Runtimes,
) -> Result<(String, Option<String>), String> {
    use crate::release as rel;
    let work = rt.root.join("release-download");
    say(
        d,
        "fetching",
        &format!("looking for a release at {}", cfg.release_api),
    );
    let found = rel::lookup(&cfg.release_api, req.sha.as_deref(), &work)?;
    let target = found.version.text();
    d.update_status
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .target = Some(target.clone());
    let running = d.cfg.runtime_sha.clone().or_else(|| rt.current());
    let mv = check_release_move(
        running.as_deref().unwrap_or(&rel::own_version()),
        &target,
        req.rollback,
        &rt.bad(),
    )?;
    say(d, "fetching", &format!("release: {target} ({mv:?})"));
    if mv == Move::Same && !req.rollback {
        return Err(format!("already running {target}"));
    }
    if !rt.is_ready(&target) {
        say(
            d,
            "building",
            &format!("downloading and verifying release {target} into runtimes/{target}/"),
        );
        let partial = rt.root.join(format!("{target}.partial"));
        let env_key = std::env::var("MASON_MINISIGN_PUBKEY").ok();
        if env_key.as_deref().is_some_and(|k| !k.trim().is_empty())
            && !cfg.release_api.starts_with("file://")
        {
            say(
                d,
                "building",
                "MASON_MINISIGN_PUBKEY is ignored: it counts only for a file:// release_api",
            );
        }
        let key = rel::trusted_key(env_key.as_deref(), rel::PINNED_PUBKEY, &cfg.release_api)?;
        let got = rel::fetch_and_unpack(
            &cfg.release_api,
            &found,
            std::env::consts::OS,
            std::env::consts::ARCH,
            &work,
            &partial,
            key.as_deref(),
        )?;
        let installed = (|| -> Result<(), String> {
            for f in got.iter().filter(|f| !f.ends_with(".sh")) {
                sign_installed(&partial.join(f), cfg.sign_identity.as_deref())?;
            }
            std::fs::write(partial.join("SHA"), &target).map_err(|e| e.to_string())?;
            Runtimes::write_compat(&partial);
            std::fs::write(partial.join("READY"), "").map_err(|e| e.to_string())?;
            let _ = std::fs::remove_dir_all(rt.dir(&target));
            std::fs::rename(&partial, rt.dir(&target)).map_err(|e| e.to_string())
        })();
        if let Err(e) = installed {
            let _ = std::fs::remove_dir_all(&partial);
            return Err(e);
        }
    }
    Ok((target, running))
}

/// Pure: may a daemon running release `running` move to release `target`? Versions are
/// compared as numbers; going back (or from something that is not a release version, such as
/// a source commit) needs an explicit rollback.
pub fn check_release_move(
    running: &str,
    target: &str,
    rollback: bool,
    bad: &[String],
) -> Result<Move, String> {
    use crate::release::Version;
    if bad.iter().any(|b| b == target) && !rollback {
        return Err(format!("{target} crashed when it ran and was rolled back from; naming it explicitly with --rollback overrides this"));
    }
    if running == target {
        return Ok(Move::Same);
    }
    let (Some(r), Some(t)) = (Version::parse(running), Version::parse(target)) else {
        return if rollback {
            Ok(Move::Sideways)
        } else {
            Err(format!("the running version {running} is not a release version, so whether {target} is older cannot be told; use --rollback if you mean it"))
        };
    };
    if t > r {
        Ok(Move::Forward)
    } else if rollback {
        Ok(Move::Rollback)
    } else {
        Err(format!("{target} is older than the running {running}: moving there is a downgrade. Use --rollback to do that on purpose"))
    }
}

/// One fetch into the mirror at a time: the periodic check and an update share it.
pub(crate) fn fetch_locked(d: &Daemon, cfg: &UpdateCfg, rt: &Runtimes) -> Result<(), String> {
    let _one = d.update_fetch.lock().unwrap_or_else(|e| e.into_inner());
    fetch_source(cfg, rt)
}

// ---- noticing a newer version ----------------------------------------------------------------------

/// The monitors the daemon can build, and the source each is made from. A commit
/// that touches none of a monitor's paths does not make that monitor out of date.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorKind {
    pub name: &'static str,
    paths: &'static [&'static str],
    /// The default build, run in a clean copy of the source, with the commit in
    /// `MASON_BUILD_SHA` and the directory to leave the result in in `MASON_MONITOR_OUT`.
    build: &'static str,
    /// What the build leaves in that directory: the thing a monitor launches.
    product: &'static str,
}

pub const MONITORS: [MonitorKind; 2] = [
    MonitorKind {
        name: "swift",
        // The generated Swift protocol code and tokens are checked in under clients/swift.
        paths: &["clients/swift", "scripts/bundle-monitor.sh"],
        // Signed ad hoc unless MASON_SIGN_IDENTITY names a Developer ID (s513).
        build: "SIGN_APP=1 SIGN_IDENTITY=\"${MASON_SIGN_IDENTITY:--}\" bash scripts/bundle-monitor.sh \"$MASON_MONITOR_OUT\"",
        product: "MASON.app",
    },
    MonitorKind {
        name: "compose",
        // Wire generates the Kotlin protocol code from the schema at build time.
        paths: &["clients/compose", "clients/tokens.toml", "schemas/mason.proto"],
        build: "cd clients/compose && gradle --no-daemon -q -Pmason.build=\"$MASON_BUILD_SHA\" :app:installDist && cp -R app/build/install/app \"$MASON_MONITOR_OUT/app\"",
        product: "app/bin/mason-monitor",
    },
];

pub fn monitor_kind(name: &str) -> Option<MonitorKind> {
    MONITORS.into_iter().find(|m| m.name == name)
}

/// Paths whose changes do not reach the daemon's binaries: a landing that only
/// regenerates the README is not an update worth building.
const NOT_THE_DAEMON: [&str; 4] = [
    ":(exclude)docs",
    ":(exclude)clients",
    ":(exclude).github",
    ":(exclude,top,glob)*.md",
];

/// What the last look at the channel found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Check {
    pub channel: String,
    /// The channel's tip.
    pub latest: String,
    /// How many commits the daemon is behind, when `outdated`.
    pub behind: u32,
    /// The daemon is an ancestor of the tip, and something that goes into it changed.
    pub outdated: bool,
    /// On a `green:` channel: why newer commits than `latest` are not the candidate.
    pub why: Vec<String>,
    /// `(kind, the newest commit that changed that monitor)`.
    pub monitors: Vec<(String, String)>,
    pub at_ms: u64,
    /// Why the last look failed; what it found before that stands.
    pub error: Option<String>,
    /// On the `release` channel: the download page, which a packaged monitor opens.
    pub download_url: String,
}

/// Compare what runs with the channel, in the mirror. `running` is `None` for a
/// daemon run from a build directory, which has no commit to compare and does not nag.
/// Only a plain step forward counts: a downgrade, a sideways branch and a build that
/// was rolled back from are for someone to ask for by name.
pub fn assess(
    channel: &Channel,
    mirror: &Path,
    running: Option<&str>,
    bad: &[String],
) -> Result<Check, String> {
    let latest = resolve(channel, mirror)?;
    assess_at(channel, latest, mirror, running, bad)
}

/// `assess` of a channel whose tip the caller already resolved.
pub fn assess_at(
    channel: &Channel,
    latest: String,
    mirror: &Path,
    running: Option<&str>,
    bad: &[String],
) -> Result<Check, String> {
    let mut c = Check {
        channel: channel.name(),
        latest: latest.clone(),
        ..Default::default()
    };
    if let Some(r) = running {
        if check_move(mirror, Some(r), &latest, false, bad) == Ok(Move::Forward) {
            let mut diff = vec!["diff", "--name-only", r, &latest, "--"];
            diff.extend(NOT_THE_DAEMON);
            c.outdated = !git::run(mirror, &diff)
                .map_err(|e| e.to_string())?
                .is_empty();
            c.behind = git::commits_ahead(mirror, r, &latest).map_err(|e| e.to_string())?;
        }
    }
    for m in MONITORS {
        c.monitors
            .push((m.name.into(), latest_of(m, mirror, &latest)?));
    }
    Ok(c)
}

/// The `release` channel's look: is the newest published release newer than what runs?
/// A monitor has no commit to compare there; the banner points at the download page.
pub fn assess_release(
    cfg: &UpdateCfg,
    rt: &Runtimes,
    running: Option<&str>,
) -> Result<Check, String> {
    let found = crate::release::lookup(&cfg.release_api, None, &rt.root.join("release-check"))?;
    let latest = found.version.text();
    let running = running
        .map(String::from)
        .unwrap_or_else(crate::release::own_version);
    Ok(Check {
        channel: "release".into(),
        outdated: check_release_move(&running, &latest, false, &rt.bad()) == Ok(Move::Forward),
        latest,
        download_url: cfg.download_page.clone(),
        ..Default::default()
    })
}

/// The newest commit at or before `tip` that changed this monitor.
pub(crate) fn latest_of(m: MonitorKind, mirror: &Path, tip: &str) -> Result<String, String> {
    let mut args = vec!["rev-list", "-1", tip, "--"];
    args.extend(m.paths);
    git::run(mirror, &args).map_err(|e| e.to_string())
}

/// Look at the channel once, and tell the monitors if that changed anything.
/// Returns how long to wait before looking again.
pub fn check_once(d: &Arc<Daemon>) -> std::time::Duration {
    let cfg = match UpdateCfg::load(&d.cfg.config_dir) {
        Ok(c) => c,
        Err(_) => {
            set_check(d, Check::default());
            return std::time::Duration::from_secs(DEFAULT_CHECK_INTERVAL_S);
        }
    };
    if cfg.check_interval_s == 0 {
        set_check(d, Check::default());
        return std::time::Duration::from_secs(DEFAULT_CHECK_INTERVAL_S);
    }
    let rt = Runtimes::new(&d.cfg.data_dir);
    let found = if cfg.channel == Channel::Release {
        assess_release(&cfg, &rt, d.cfg.runtime_sha.as_deref())
    } else {
        fetch_locked(d, &cfg, &rt).and_then(|()| {
            if let Channel::Green(b) = &cfg.channel {
                let running = d.cfg.runtime_sha.as_deref();
                let (mut latest, mut why) = resolve_green(d, &rt.mirror(), b, false)?;
                // An urgent range may go on its own suites before the whole run.
                if let (Some(r), Ok((u, uwhy))) = (running, resolve_green(d, &rt.mirror(), b, true))
                {
                    if u != latest
                        && git::is_ancestor(&rt.mirror(), &latest, &u)
                        && crate::update_plan::assess_range(d, &cfg, &rt.mirror(), r, &u)
                            .is_ok_and(|(p, _)| p == crate::update_plan::Priority::Urgent)
                    {
                        (latest, why) = (u, uwhy);
                    }
                }
                let mut c = assess_at(&cfg.channel, latest, &rt.mirror(), running, &rt.bad())?;
                c.why = why;
                Ok(c)
            } else {
                assess(
                    &cfg.channel,
                    &rt.mirror(),
                    d.cfg.runtime_sha.as_deref(),
                    &rt.bad(),
                )
            }
        })
    };
    let next = match found {
        Ok(c) => Check {
            at_ms: now_ms(),
            ..c
        },
        Err(e) => {
            tracing::warn!("could not look for a newer version: {e}");
            Check {
                at_ms: now_ms(),
                error: Some(e),
                ..d.update_check
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
            }
        }
    };
    // Ahead of the running build by any commit, not only by one the banner counts: a range that
    // changed nothing the daemon runs is still filed, as priority none, so the status says so
    // (#1082). `behind` is set only for a forward move.
    let newer = (next.behind > 0 && cfg.channel != Channel::Release).then(|| next.latest.clone());
    set_check(d, next);
    if let Some(target) = newer {
        crate::update_plan::found_newer(d, &cfg, &target);
    }
    std::time::Duration::from_secs(cfg.check_interval_s)
}

fn set_check(d: &Daemon, new: Check) {
    let mut c = d.update_check.lock().unwrap_or_else(|e| e.into_inner());
    // A push only when what a monitor would show moved, not every ten minutes.
    let same = Check {
        at_ms: c.at_ms,
        error: c.error.clone(),
        ..new.clone()
    } == *c;
    *c = new;
    drop(c);
    if !same {
        d.poke();
    }
}

/// Look now, and every `check_interval_s` after that, for as long as the daemon lives.
pub fn spawn_checker(d: &Arc<Daemon>) {
    crate::bg::spawn_loop(d, "update-check", move |weak| {
        let Some(d) = weak.upgrade() else {
            return false;
        };
        let wait = check_once(&d);
        drop(d);
        crate::bg::sleep(wait);
        true
    });
    crate::update_plan::spawn_planner(d);
}

/// What the header says. Text is made here so that the two monitors say the same thing.
pub fn info(d: &Daemon) -> Option<mason_protocol::UpdateInfo> {
    let c = d
        .update_check
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if c.latest.is_empty() {
        return None;
    }
    let s = d
        .update_status
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let (mut daemon_text, daemon_can_update) =
        daemon_banner(&c, d.cfg.runtime_sha.as_deref().unwrap_or_default(), &s);
    // What the daemon's own updater found: a waiting update with why and for what, or that
    // the newest build needs no takeover (#1082).
    let plan = crate::update_plan::status_lines(d, now_ms());
    if !plan.is_empty() {
        if !daemon_text.is_empty() {
            daemon_text.push(' ');
        }
        daemon_text.push_str(&plan.join("; "));
        daemon_text.push('.');
    }
    // What the last takeover cost the work in flight (#2088).
    if let Some(cost) = crate::takeover_cost::panel_sentence(d) {
        if !daemon_text.is_empty() {
            daemon_text.push(' ');
        }
        daemon_text.push_str(&cost);
    }
    let builds = d
        .monitor_builds
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let monitors = c
        .monitors
        .iter()
        .map(|(kind, latest)| {
            let b = builds.get(kind).cloned().unwrap_or_default();
            mason_protocol::MonitorBuild {
                kind: kind.clone(),
                latest: latest.clone(),
                phase: b.phase,
                error: b.error,
                path: b.path,
                step: b.step,
                done: b.done,
                total: b.total,
                last_line: b.last_line,
                log: b.log,
            }
        })
        .collect();
    let (daemon_button, daemon_confirm) = button_for(&s, daemon_can_update);
    let advice = crate::update_plan::advice_now(d, &c).unwrap_or_default();
    // A masond that is behind and can be updated is an "action" row at every advice, so the
    // banner and its button stay where the owner looks; the advice badge says how much it matters.
    let daemon_level = if daemon_text.is_empty() {
        ""
    } else if daemon_can_update {
        "action"
    } else {
        "info"
    }
    .to_string();
    Some(mason_protocol::UpdateInfo {
        daemon_text,
        daemon_level,
        daemon_can_update,
        daemon_button,
        daemon_confirm,
        monitors,
        release_version: if c.channel == "release" {
            c.latest.clone()
        } else {
            String::new()
        },
        download_url: c.download_url.clone(),
        advice: advice.advice,
        advice_headline: advice.headline,
        advice_why: advice.why,
        next_cycle: advice.next_cycle,
    })
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(8)]
}

/// Pure: the sentence about the daemon, and whether the button is live.
fn daemon_banner(c: &Check, running: &str, s: &Status) -> (String, bool) {
    let target = s.target.as_deref().unwrap_or(&c.latest);
    match s.phase.as_str() {
        "fetching" => ("Updating masond: fetching the source…".into(), false),
        "building" => (
            format!("Updating masond: building {}…", short(target)),
            false,
        ),
        "testing" => (
            format!(
                "Updating masond: testing {} on a copy of the database…",
                short(target)
            ),
            false,
        ),
        "taking over" => (
            format!("Updating masond: restarting on {}…", short(target)),
            false,
        ),
        "waiting for landing" if s.wait.is_some() => (
            waiting_sentence(target, s.wait.as_ref().unwrap_or(&Wait::default())),
            true,
        ),
        "failed" if c.outdated => {
            let why = s
                .error
                .as_deref()
                .unwrap_or("")
                .lines()
                .next()
                .unwrap_or("");
            (
                format!("The masond update failed and the running daemon is unchanged: {why} (`mason update status` has more)"),
                true,
            )
        }
        _ if c.outdated && c.channel == "release" => (
            format!("masond {running} is behind release {}.", c.latest),
            true,
        ),
        _ if c.outdated => {
            let (n, plural) = (c.behind, if c.behind == 1 { "" } else { "s" });
            let channel = c.channel.strip_prefix("branch:").unwrap_or(&c.channel);
            (
                format!(
                    "masond is {n} commit{plural} behind {channel} ({} → {}).",
                    short(running),
                    short(&c.latest)
                ),
                true,
            )
        }
        _ => (String::new(), false),
    }
}

/// Pure: "masond 47d6e3e6 is built and tested, and will take over when 1 landing batch
/// finishes (star #142, verifying), or at 20:53 at the latest."
fn waiting_sentence(target: &str, w: &Wait) -> String {
    if !w.checks.is_empty() {
        let batches: Vec<String> = w
            .batches
            .iter()
            .map(|b| format!("{} #{}, {}", b.project, b.id, b.phase))
            .collect();
        let what = wait_text(&w.checks, &batches);
        return format!(
            "masond {} is built and tested, and will take over when these finish: {}, or at {} at the latest.",
            short(target),
            what.split_once(": ").map_or("", |(_, l)| l),
            w.deadline
        );
    }
    let n = w.batches.len();
    let names: Vec<String> = w
        .batches
        .iter()
        .map(|b| format!("{} #{}, {}", b.project, b.id, b.phase))
        .collect();
    format!(
        "masond {} is built and tested, and will take over when {n} landing batch{} finish{} ({}), or at {} at the latest.",
        short(target),
        if n == 1 { "" } else { "es" },
        if n == 1 { "es" } else { "" },
        names.join("; "),
        w.deadline
    )
}

/// Pure: the line `mason status` shows while an update waits on landing batches, with how
/// long it has waited.
pub fn status_line(s: &Status, now_ms: u64) -> Option<String> {
    let w = s
        .wait
        .as_ref()
        .filter(|_| s.phase == "waiting for landing")?;
    let names: Vec<String> = w
        .checks
        .iter()
        .cloned()
        .chain(
            w.batches
                .iter()
                .map(|b| format!("{} #{} ({})", b.project, b.id, b.phase)),
        )
        .collect();
    let waited = if w.since_ms == 0 {
        String::new()
    } else {
        format!(
            ", waited {} min",
            now_ms.saturating_sub(w.since_ms) / 60_000
        )
    };
    Some(format!(
        "masond {} is built and waits for {} check(s) and {} batch(es): {}{waited}; takes over when they finish, or at {}",
        short(s.target.as_deref().unwrap_or_default()),
        w.checks.len(),
        w.batches.len(),
        names.join("; "),
        w.deadline
    ))
}

/// [`status_line`] for the running daemon.
pub fn status_line_of(d: &Daemon) -> Option<String> {
    let s = d
        .update_status
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    status_line(&s, crate::daemon::now_ms())
}

/// Pure: what taking over now does to the batches it is waiting for. Empty when nothing
/// would be lost.
fn waiting_confirm(w: &Wait) -> String {
    let checks = if w.checks.is_empty() {
        String::new()
    } else {
        format!(
            "Updating now drops {} running check(s)/suite(s): {}; their agents ask again and start over. ",
            w.checks.len(),
            w.checks.join(", ")
        )
    };
    if w.batches.is_empty() {
        return checks.trim_end().to_string();
    }
    let n = w.batches.len();
    let list: Vec<String> = w
        .batches
        .iter()
        .map(|b| {
            let tasks: Vec<String> = b.tasks.iter().map(|t| format!("#{t}")).collect();
            format!("{} #{}: tasks {}", b.project, b.id, tasks.join(", "))
        })
        .collect();
    let windows: Vec<String> = w
        .batches
        .iter()
        .map(|b| {
            if b.window_min == 0 {
                format!("{} forms a batch at once", b.project)
            } else {
                format!("{}'s batch window is {} min", b.project, b.window_min)
            }
        })
        .collect();
    format!(
        "{checks}Updating now restarts masond while {n} landing batch{} {} running ({}). {} abandoned: its tasks go back to the landing queue and must form a new batch and pass CI again ({}). The CI run already started for {} is stopped and its result is ignored; nothing is lost from tasks in other steps.",
        if n == 1 { "" } else { "es" },
        if n == 1 { "is" } else { "are" },
        list.join("; "),
        if n == 1 { "That batch is" } else { "Those batches are" },
        windows.join("; "),
        if n == 1 { "it" } else { "them" },
    )
}

/// For `GET /update`: the waiting sentence (empty unless an update is waiting for landing
/// batches), the button label and the confirmation text.
pub fn wait_view(s: &Status, outdated: bool) -> (String, String, String) {
    let text = match (s.phase.as_str(), s.wait.as_ref()) {
        ("waiting for landing", Some(w)) => {
            waiting_sentence(s.target.as_deref().unwrap_or_default(), w)
        }
        _ => String::new(),
    };
    let (button, confirm) = button_for(s, outdated || !text.is_empty());
    (text, button, confirm)
}

/// What the header's button says and whether pressing it asks first: `(label, confirm)`.
fn button_for(s: &Status, can_update: bool) -> (String, String) {
    if !can_update {
        return (String::new(), String::new());
    }
    match (s.phase.as_str(), s.wait.as_ref()) {
        ("waiting for landing", Some(w)) => ("Update now".into(), waiting_confirm(w)),
        _ => ("Update masond".into(), String::new()),
    }
}

// ---- building a monitor ------------------------------------------------------------------------------

/// Where the build of one kind of monitor is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MonitorState {
    /// `""`, `building`, `ready` or `failed`.
    pub phase: String,
    pub error: String,
    pub path: String,
    /// While building in place (`monitor_inplace`): what the build is doing, how far it is,
    /// its last line and its log. Empty for the daemon's own bundle builds.
    pub step: String,
    pub done: u32,
    pub total: u32,
    pub last_line: String,
    pub log: String,
}

/// Build the monitor at `sha` into `runtimes/monitors/<kind>-<sha>/`, in a clean
/// copy of the source, complete or absent like a daemon runtime. Returns what to
/// launch. Safe to repeat; a finished build is left alone.
pub fn build_monitor(
    cfg: &UpdateCfg,
    rt: &Runtimes,
    kind: MonitorKind,
    sha: &str,
) -> Result<PathBuf, String> {
    let name = format!("{}-{sha}", kind.name);
    let done = rt.monitors().join(&name);
    if done.join("READY").is_file() {
        return Ok(done.join(kind.product));
    }
    let command = match kind.name {
        "swift" => cfg.monitor_swift_build.as_deref(),
        _ => cfg.monitor_compose_build.as_deref(),
    }
    .unwrap_or(kind.build);
    let src = rt.root.join("src").join(format!("monitor-{name}"));
    let partial = rt.monitors().join(format!("{name}.partial"));
    let log = rt.monitors().join(format!("{name}.log"));
    for d in [&src, &partial] {
        let _ = std::fs::remove_dir_all(d);
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    shell(
        &rt.root,
        &format!(
            "git --git-dir='{}' archive {sha} | tar -x -C '{}'",
            rt.mirror().display(),
            src.display()
        ),
        &log,
        &[],
    )?;
    let out = partial.display().to_string();
    let built = shell(
        &src,
        command,
        &log,
        &[("MASON_BUILD_SHA", sha), ("MASON_MONITOR_OUT", &out)],
    );
    let _ = std::fs::remove_dir_all(&src);
    built?;
    if !partial.join(kind.product).exists() {
        return Err(format!(
            "the monitor build did not produce {}",
            kind.product
        ));
    }
    std::fs::write(partial.join("READY"), "").map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&done);
    std::fs::rename(&partial, &done).map_err(|e| e.to_string())?;
    prune_monitors(rt, kind, &name);
    Ok(done.join(kind.product))
}

/// Keep the build just made and the newest one before it (the monitor being
/// replaced may still be running from that one).
fn prune_monitors(rt: &Runtimes, kind: MonitorKind, keep: &str) {
    let Ok(entries) = std::fs::read_dir(rt.monitors()) else {
        return;
    };
    let prefix = format!("{}-", kind.name);
    let mut old: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            n.starts_with(&prefix)
                && n != keep
                && e.file_type().is_ok_and(|t| t.is_dir())
                && !n.ends_with(".partial")
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    old.sort();
    old.pop();
    for (_, p) in old {
        let _ = std::fs::remove_dir_all(&p);
        let _ = std::fs::remove_file(p.with_extension("log"));
    }
}

pub(crate) fn set_monitor(d: &Daemon, kind: &str, state: MonitorState) {
    d.monitor_builds
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(kind.into(), state);
    d.poke();
}

/// Start building the newest version of a monitor, unless one is being built.
/// The state says `building` before this returns; the rest happens on its own thread.
pub fn start_monitor_build(d: &Arc<Daemon>, kind: MonitorKind) -> Result<(), String> {
    {
        let mut b = d.monitor_builds.lock().unwrap_or_else(|e| e.into_inner());
        if b.get(kind.name).is_some_and(|s| s.phase == "building") {
            return Err(format!("the {} monitor is already being built", kind.name));
        }
        b.insert(
            kind.name.into(),
            MonitorState {
                phase: "building".into(),
                ..Default::default()
            },
        );
    }
    d.poke();
    let d = d.clone();
    let _ = std::thread::Builder::new()
        .name("monitor-build".into())
        .spawn(move || {
            let go = || -> Result<PathBuf, String> {
                let cfg = UpdateCfg::load(&d.cfg.config_dir)?;
                let rt = Runtimes::new(&d.cfg.data_dir);
                fetch_locked(&d, &cfg, &rt)?;
                let tip = resolve_for(&d, &cfg.channel, &rt.mirror())?;
                let sha = latest_of(kind, &rt.mirror(), &tip)?;
                build_monitor(&cfg, &rt, kind, &sha)
            };
            let state = match go() {
                Ok(p) => MonitorState {
                    phase: "ready".into(),
                    path: p.display().to_string(),
                    ..Default::default()
                },
                Err(e) => {
                    tracing::warn!(kind = kind.name, "monitor build failed: {e}");
                    MonitorState {
                        phase: "failed".into(),
                        error: e.lines().next().unwrap_or_default().to_string(),
                        ..Default::default()
                    }
                }
            };
            set_monitor(&d, kind.name, state);
        });
    Ok(())
}

/// The store rows of the batches the landing state is running now. A row left unfinished by a
/// dead daemon is not one (#2014).
fn live_batches(d: &Daemon) -> Vec<mason_store::BatchRow> {
    let busy: Vec<String> = d
        .landing
        .busy_projects()
        .into_iter()
        .filter_map(|p| d.project(p).map(|c| c.id.clone()))
        .collect();
    d.store
        .batches(None, 200)
        .unwrap_or_default()
        .into_iter()
        .filter(|b| b.finished_at.is_none() && busy.contains(&b.project))
        .collect()
}

/// Pure: must a takeover that began waiting at `since_ms` wait for this batch? Not for one the
/// new daemon reopens (#2033): forming, merged or in its first verification. It waits for one
/// that a restart would lose work of: `promoting` (the push itself), `fixing`, or `verifying` in a
/// later round. Not a `red` batch in any round: it is only searching for its culprit, and the
/// new daemon reopens its split from the verdicts in `batch_runs` at its round (reopen.rs, #2089,
/// #2970), so a takeover loses only the run in flight. A batch that began after the wait did is
/// not waited for either, so what the wait covers is what was running when it began and cannot grow.
pub fn takeover_waits_for(b: &mason_store::BatchRow, busy: &[String], since_ms: u64) -> bool {
    let reopened = b.phase == "red"
        || (matches!(b.phase.as_str(), "forming" | "merged" | "verifying") && b.round <= 1);
    b.finished_at.is_none() && busy.contains(&b.project) && b.at <= since_ms && !reopened
}

/// The batches a takeover begun at `since_ms` waits for ([`takeover_waits_for`]); a row a dead
/// daemon left is not one, only a batch running now. A batch whose runs the new daemon cannot
/// keep ([`keeps_runs`]) is also waited for while it runs suites in its first verification.
fn blocking_batches(d: &Daemon, since_ms: u64) -> Vec<mason_store::BatchRow> {
    let live = live_batches(d);
    let busy: Vec<String> = live.iter().map(|b| b.project.clone()).collect();
    live.into_iter()
        .filter(|b| {
            takeover_waits_for(b, &busy, since_ms)
                || (b.phase == "verifying" && b.at <= since_ms && runs_suites(d, b.id))
        })
        // A batch the new daemon reopens with its runs is not waited for or abandoned (#3556).
        .filter(|b| !keeps_runs(d, b))
        .collect()
}

/// Is the batch in a step that runs suites (not forming, waiting for the batch ahead, ...)?
fn runs_suites(d: &Daemon, batch: u64) -> bool {
    use mason_core::landing_step::StepId;
    d.store
        .batch_steps(batch)
        .unwrap_or_default()
        .iter()
        .rev()
        .find(|s| s.left_at.is_none())
        .and_then(|s| StepId::from_id(&s.step))
        .is_some_and(|s| {
            matches!(
                s,
                StepId::Lint | StepId::Build | StepId::Suites | StepId::Fast
            )
        })
}

/// Will the new daemon reopen this batch as it stands, with the runs it has? Not one it cannot
/// reopen, one whose recorded tree is out of date, or one stacked on a tree that is gone.
fn keeps_runs(d: &Daemon, b: &mason_store::BatchRow) -> bool {
    let resume = d.store.batch_resume(b.id).ok().flatten();
    let Ok(o) = crate::reopen::classify(b, resume.as_ref(), 0) else {
        return false;
    };
    if o.tree_stale {
        return false;
    }
    let Some(n) = o.stacked_on else {
        return true;
    };
    let Ok(Some(parent)) = d.store.batch(n) else {
        return false;
    };
    if parent.finished_at.is_none() {
        // The batch ahead must be reopened on the very tree this one was built on.
        return parent.head == o.base && keeps_runs(d, &parent);
    }
    // It ended: what this one was built on must be in the base.
    d.project_id_by_name(&b.project)
        .and_then(|p| d.project(p))
        .is_some_and(|p| {
            mason_landing::git::rev_parse(&p.path, &p.base_ref())
                .is_ok_and(|tip| mason_landing::git::is_ancestor(&p.path, &o.base, &tip))
        })
}

/// The running batches the new daemon reopens after this takeover, as `<project> #<id> (<phase>)`.
fn resumed_batches(d: &Daemon) -> Vec<String> {
    live_batches(d)
        .iter()
        .filter(|b| {
            let r = d.store.batch_resume(b.id).ok().flatten();
            crate::reopen::survives_restart(b, r.as_ref())
        })
        .map(|b| batch_line(d, b))
        .collect()
}

/// What a takeover says about the batches it resumes.
fn resumed_text(resumed: &[String]) -> String {
    if resumed.is_empty() {
        String::new()
    } else {
        format!(
            "; resumed by the new daemon from their records: {}",
            resumed.join(", ")
        )
    }
}

fn batch_line(d: &Daemon, b: &mason_store::BatchRow) -> String {
    let ci = d
        .landing
        .ci
        .get(b.id)
        .map(|c| format!(", {}", crate::batch_ci::wait_text(&c)))
        .unwrap_or_default();
    format!("{} #{} ({}{ci})", b.project, b.id, b.phase)
}

/// Pure: does this check's or suite's run outlive a restart (#2090)? A run out on GitHub or a
/// node is found again and adopted (remote.rs reconcile, #1244, #1253, #1957); a local run sits in
/// a step host that keeps running across the `exec`. Anything else (a place this does not know)
/// has no adoption path and is waited for.
pub fn run_survives(i: &crate::livework::Item) -> bool {
    // `here`, `GitHub`, `remote` or a node's resource name; only a run with no place is unknown.
    !i.place.is_empty()
}

/// The checks and suites a takeover begun at `since_ms` waits for: those that had begun by
/// then. Work admitted during the wait because it was expected to end inside it does not
/// extend it, so new checks cannot keep a takeover waiting.
fn blocking_check_lines(d: &Daemon, since_ms: u64) -> Vec<String> {
    let now = now_ms();
    d.live
        .running()
        .iter()
        .filter(|i| i.since_ms <= since_ms && !run_survives(i))
        .map(|i| i.line(now))
        .collect()
}

/// The scheduled suites runs a takeover begun at `since_ms` waits for: on their suites by then,
/// and not ones the new daemon goes on with. Only a nightly whose run survives is gone on with
/// (`ci_schedule::suites_as`); a run of another trigger is not started again.
fn blocking_scheduled_lines(d: &Daemon, since_ms: u64) -> Vec<String> {
    let now = now_ms();
    crate::update_plan::scheduled_runs(d)
        .into_iter()
        .filter(|r| r.since_ms <= since_ms)
        .filter(|r| {
            let rows = d
                .store
                .full_tests(&r.project, &r.schedule)
                .unwrap_or_default();
            !(crate::ci_schedule::lost_nightly(&rows)
                && rows.first().is_some_and(|row| row.commit == r.commit)
                && crate::suites::full_run_survives(d, &r.project, &r.commit))
        })
        .map(|r| {
            format!(
                "{} scheduled suites `{}` ({} min)",
                r.project,
                r.schedule,
                now.saturating_sub(r.since_ms) / 60_000
            )
        })
        .collect()
}

/// [`blocking_check_lines`], and for an update that is not urgent the scheduled runs too: an
/// urgent one goes, and the schedule runs again.
fn blocking_work(d: &Daemon, since_ms: u64, urgent: bool) -> Vec<String> {
    let mut lines = blocking_check_lines(d, since_ms);
    if !urgent {
        lines.extend(blocking_scheduled_lines(d, since_ms));
    }
    lines
}

/// The running landing batches, as `<project> #<batch> (<phase>)`.
pub fn running_batch_lines(d: &Daemon) -> Vec<String> {
    live_batches(d).iter().map(|b| batch_line(d, b)).collect()
}

/// The running batches already landing (`promoting`), as `<project> #<batch>`.
fn promoting_batches(d: &Daemon) -> Vec<String> {
    live_batches(d)
        .into_iter()
        .filter(|b| b.phase == "promoting")
        .map(|b| format!("{} #{}", b.project, b.id))
        .collect()
}

/// Where a takeover whose wait has run out stands with the batches already promoting.
#[derive(Debug, PartialEq, Eq)]
enum Grace {
    /// None is promoting: take over.
    None,
    /// The grace has just begun or still runs.
    Waiting(Duration),
    /// The grace is over: abandon.
    Over,
}

/// The grace of a takeover past its deadline (`takeover_promote_grace_s`). `started` holds the
/// moment it began; `now` is given, so tests need no clock.
fn grace_step(
    started: &mut Option<Instant>,
    now: Instant,
    grace: Duration,
    promoting: bool,
) -> Grace {
    if !promoting {
        return Grace::None;
    }
    let t = *started.get_or_insert(now);
    let spent = now.saturating_duration_since(t);
    if spent >= grace {
        Grace::Over
    } else {
        Grace::Waiting(grace - spent)
    }
}

/// The running checks and test-step suites, as `#1291 check (exit-scripts, marmot, 12 min)`.
pub fn running_check_lines(d: &Daemon) -> Vec<String> {
    let now = now_ms();
    d.live.running().iter().map(|i| i.line(now)).collect()
}

/// What the landing page says of a masond update drain (#2048): the page line, and when the
/// drain began (ms since the epoch, 0: unknown). `None` when no drain runs. Written from what
/// the drain holds now (`survive`, the work window) and what it waits for, not from an
/// assumption that everything stops.
pub fn drain_page_line(d: &Daemon) -> Option<(String, u64)> {
    if !d.landing.draining() {
        return None;
    }
    let (target, wait) = {
        let s = d.update_status.lock().unwrap_or_else(|e| e.into_inner());
        (s.target.clone(), s.wait.clone())
    };
    let since_ms = wait.as_ref().map_or(0, |w| w.since_ms);
    let (checks, batches, deadline) = match &wait {
        Some(w) => (
            w.checks.clone(),
            w.batches
                .iter()
                .map(|b| format!("{} #{} ({})", b.project, b.id, b.phase))
                .collect::<Vec<_>>(),
            w.deadline.clone(),
        ),
        None => (
            running_check_lines(d),
            running_batch_lines(d),
            String::new(),
        ),
    };
    let mut l = String::from("masond update");
    if let Some(t) = target.as_deref().filter(|t| !t.is_empty()) {
        l.push_str(&format!(" to {}", &t[..t.len().min(8)]));
    }
    l.push_str(" is draining");
    if since_ms > 0 {
        l.push_str(&format!(" since {}", clock_at(since_ms)));
    }
    l.push_str(": ");
    l.push_str(if d.landing.batches_survive() {
        "batches go on forming and running; a new check or suite starts only if it ends before the wait does"
    } else {
        "no new batch forms in a project unless one is expected to end before the wait does"
    });
    if !checks.is_empty() || !batches.is_empty() {
        l.push_str("; ");
        l.push_str(&wait_text(&checks, &batches));
    }
    let reds: Vec<mason_store::BatchRow> = live_batches(d)
        .into_iter()
        .filter(|b| b.phase == "red" && (since_ms == 0 || b.at <= since_ms))
        .collect();
    let red_lines: Vec<String> = reds.iter().map(|b| batch_line(d, b)).collect();
    if let Some(n) = red_split_note(&red_lines) {
        l.push_str("; ");
        l.push_str(&n);
    }
    if !deadline.is_empty() {
        l.push_str(&format!("; it takes over at {deadline} regardless"));
    }
    l.push('.');
    Some((l, since_ms))
}

/// Pure: the drain page's note on red batches that are splitting and not waited for (#3084).
pub fn red_split_note(lines: &[String]) -> Option<String> {
    if lines.is_empty() {
        return None;
    }
    Some(format!(
        "not waited for: {} (red, splitting; a takeover goes on without it)",
        lines.join(", ")
    ))
}

/// `waiting for 2 checks and 1 batch: <lines>` (#1329); a part with none is left out.
pub fn wait_text(checks: &[String], batches: &[String]) -> String {
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut parts = vec![];
    if !checks.is_empty() {
        parts.push(plural(checks.len(), "check", "checks"));
    }
    if !batches.is_empty() || checks.is_empty() {
        parts.push(plural(batches.len(), "batch", "batches"));
    }
    format!(
        "waiting for {}: {}",
        parts.join(" and "),
        checks
            .iter()
            .chain(batches)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Wait until no batch that a restart would lose work of (promoting, or past its first
/// verification) and no check or test-step suite that began before the wait is running. Landing
/// batches go on forming and running meanwhile: the new daemon reopens one in its first
/// verification (`reopen`, #2033), so the wait does not hold them, and a batch or check begun
/// after the wait did is not waited for, so the wait cannot be extended. A new check or suite
/// still starts only if it is expected to end before the wait would (`drainfill`). Gives up after
/// `takeover_wait_s` (update.toml) and says which batches will be abandoned. The flag is left
/// set: [`drain_and_take_over`] clears it if the takeover fails.
pub fn drain(d: &Arc<Daemon>) {
    drain_within(d, drain_cap(d));
}

/// How long [`drain`] waits at most (`takeover_wait_s`).
pub fn drain_cap(d: &Daemon) -> Duration {
    Duration::from_secs(
        UpdateCfg::load(&d.cfg.config_dir).map_or(DEFAULT_TAKEOVER_WAIT_S, |c| c.takeover_wait_s),
    )
}

/// [`drain`] with the cap given (zero: do not wait at all).
pub fn drain_within(d: &Arc<Daemon>, cap: Duration) {
    drain_loop(d, cap, None, false);
}

/// [`drain_within`] for a planned update, which says whether it is urgent.
pub fn drain_planned(d: &Arc<Daemon>, cap: Duration, urgent: bool) {
    drain_loop(d, cap, None, urgent);
}

/// A built update `holding` waits for the landing batches; a newer request offered meanwhile
/// ([`accept_replacement`]) is built beside the wait, and when it passes it is the update that
/// takes over. Returns the commit to take over to: the replacement's, else `holding`.
fn drain_loop(
    d: &Arc<Daemon>,
    cap: Duration,
    held: Option<&str>,
    mut urgent: bool,
) -> Option<String> {
    let mut cur: Option<String> = held.map(String::from);
    type Building = std::thread::JoinHandle<Result<String, String>>;
    let mut building: Option<Building> = None;
    d.landing.set_draining(true);
    d.landing.set_batches_survive(true);
    d.landing.set_work_survives(true);
    d.update_now.store(false, Ordering::SeqCst);
    let deadline = Instant::now() + cap;
    let deadline_label = clock_after(cap);
    let since_ms = crate::daemon::now_ms();
    crate::takeover_cost::drain_start();
    let mut said = String::new();
    let done = |d: &Daemon| {
        d.update_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .wait = None;
    };
    let grace = Duration::from_secs(
        UpdateCfg::load(&d.cfg.config_dir).map_or(DEFAULT_TAKEOVER_PROMOTE_GRACE_S, |c| {
            c.takeover_promote_grace_s
        }),
    );
    let mut grace_at: Option<Instant> = None;
    let mut grace_said: Option<String> = None;
    let mut window_at: Option<Instant> = None;
    loop {
        if let Some(holding) = cur.clone() {
            if building.as_ref().is_some_and(|h| h.is_finished()) {
                let result = building.take().map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err("the build panicked".into()))
                });
                let newer = d
                    .update_replace
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_some();
                match result {
                    // Another request came in while this one built: only the latest is wanted.
                    Some(_) if newer => {}
                    Some(Ok(sha)) => {
                        let mut st = d.update_status.lock().unwrap_or_else(|e| e.into_inner());
                        st.log.push(format!(
                            "the replacement to {} takes the place of the waiting update to {}",
                            &sha[..sha.len().min(12)],
                            &holding[..holding.len().min(12)]
                        ));
                        st.holding = Some(sha.clone());
                        st.target = Some(sha.clone());
                        st.replacing = false;
                        drop(st);
                        cur = Some(sha);
                        said.clear();
                    }
                    Some(Err(why)) => {
                        let mut st = d.update_status.lock().unwrap_or_else(|e| e.into_inner());
                        let what = st
                            .target
                            .clone()
                            .unwrap_or_else(|| "the requested commit".into());
                        let msg = format!(
                            "the replacement to {what} failed: {why}; the waiting update to {holding} goes ahead"
                        );
                        // The alert goes first, so whoever sees `error` also sees it.
                        Runtimes::new(&d.cfg.data_dir).leave_alert(&msg);
                        st.log.push(msg.clone());
                        st.error = Some(msg.clone());
                        st.target = Some(holding.clone());
                        st.replacing = false;
                        drop(st);
                        tracing::warn!("{msg}");
                        said.clear();
                    }
                    None => {}
                }
            }
            if building.is_none() {
                let next = d
                    .update_replace
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(req) = next {
                    // An urgent replacement does not wait for what only a normal one does.
                    urgent |= req.urgent;
                    let d2 = d.clone();
                    let h = cur.clone().unwrap_or_default();
                    building = std::thread::Builder::new()
                        .name("update-replace".into())
                        .spawn(move || run_as(&d2, &req, Some(&h)))
                        .ok();
                }
            }
        }
        // A landing batch, check or suite that ends before the drain would end anyway may start
        // (#1601). The window is read every few seconds: it costs a pass over the step history.
        if window_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
            d.landing
                .set_drain_work_window(crate::drainfill::work_window_now(
                    d,
                    since_ms,
                    deadline.saturating_duration_since(Instant::now()),
                ));
            window_at = Some(Instant::now());
        }
        let checks = blocking_work(d, since_ms, urgent);
        let blocking = blocking_batches(d, since_ms);
        if blocking.is_empty() && checks.is_empty() {
            if building.is_some() {
                // Nothing left to wait for but the replacement: it is the update that takes
                // over, so it is waited for, unless the owner says Update now.
                if d.update_now.swap(false, Ordering::SeqCst) {
                    done(d);
                    crate::takeover_cost::drain_end(false, true, &[]);
                    say(
                        d,
                        "taking over",
                        "the owner chose Update now while a replacement was building: taking over with the waiting update; the replacement is dropped",
                    );
                    return finish_drain(d, cur);
                }
                d.landing.wait_idle_once(Duration::from_secs(1));
                continue;
            }
            let resumed = resumed_batches(d);
            done(d);
            crate::takeover_cost::drain_end(false, false, &[]);
            if !resumed.is_empty() {
                say(
                    d,
                    "taking over",
                    &format!("nothing is abandoned{}", resumed_text(&resumed)),
                );
            }
            return finish_drain(d, cur);
        }
        let lines: Vec<String> = blocking.iter().map(|b| batch_line(d, b)).collect();
        let all: Vec<String> = checks.iter().chain(&lines).cloned().collect();
        crate::takeover_cost::drain_saw(&all);
        let resumed_now = resumed_batches(d);
        let abandons = if all.is_empty() {
            "a running batch".into()
        } else {
            all.join(", ")
        };
        if d.update_now.swap(false, Ordering::SeqCst) {
            // The batches named below are dropped for good: a restart must not reopen them.
            // One that is reopened and assembled again keeps its record.
            for b in &blocking {
                let r = d.store.batch_resume(b.id).ok().flatten();
                if crate::reopen::survives_restart(b, r.as_ref()) {
                    continue;
                }
                crate::reopen::mark_not_to_reopen(
                    &d.store,
                    b.id,
                    &b.project,
                    "abandoned by the owner's Update now",
                );
                let _ = d
                    .store
                    .append_batch_note(b.id, "abandoned by the owner's Update now");
            }
            done(d);
            crate::takeover_cost::drain_end(false, true, &all);
            say(
                d,
                "taking over",
                &format!(
                    "the owner chose Update now; taking over without waiting, which abandons: {abandons}{}{}",
                    resumed_text(&resumed_now),
                    if building.is_some() { "; the replacement being built is dropped" } else { "" }
                ),
            );
            return finish_drain(d, cur);
        }
        // While express is on, a takeover waits for the batch in flight to land or be parked,
        // not for a fixed time (#2955). The owner's Update now was handled above.
        if Instant::now() >= deadline
            && crate::update_plan::drain_waits_for_batches(
                crate::update_plan::express_on(d),
                !blocking.is_empty(),
                false,
            )
        {
            let text = format!("express is on: {}", wait_text(&checks, &lines));
            if text != said && building.is_none() {
                say(d, "waiting for landing", &text);
                said = text;
            }
            d.landing.wait_idle_once(Duration::from_secs(1));
            continue;
        }
        if Instant::now() >= deadline {
            let promoting = promoting_batches(d);
            let step = grace_step(&mut grace_at, Instant::now(), grace, !promoting.is_empty());
            if let Grace::Waiting(left) = step {
                let text = format!(
                    "the wait of {}s is over; giving {} already promoting up to {}s more to land: {}",
                    cap.as_secs(),
                    promoting.join(", "),
                    left.as_secs(),
                    wait_text(&checks, &lines)
                );
                if grace_said.is_none() && building.is_none() {
                    grace_said = Some(promoting.join(", "));
                    d.update_status
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .wait = Some(wait_info(d, &deadline_label, since_ms, urgent));
                    say(d, "waiting for landing", &text);
                }
                d.landing.wait_idle_once(Duration::from_secs(1));
                continue;
            }
            done(d);
            crate::takeover_cost::drain_end(true, false, &all);
            let after = match (&step, &grace_said) {
                (Grace::Over, Some(g)) => format!(
                    " ({g} got a grace of {}s to finish landing and did not)",
                    grace.as_secs()
                ),
                (Grace::None, Some(g)) => format!(" ({g} landed within its grace)"),
                _ => String::new(),
            };
            say(
                d,
                "taking over",
                &format!(
                    "the wait of {}s is over; taking over anyway{after}, which abandons: {abandons}{}",
                    cap.as_secs(),
                    resumed_text(&resumed_now),
                ),
            );
            return finish_drain(d, cur);
        }
        let text = wait_text(&checks, &lines);
        if text != said && building.is_none() {
            d.update_status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .wait = Some(wait_info(d, &deadline_label, since_ms, urgent));
            say(d, "waiting for landing", &text);
            said = text;
        }
        d.landing.wait_idle_once(Duration::from_secs(1));
    }
}

/// The end of a wait with a held update: no replacement is pending or building any more.
fn finish_drain(d: &Daemon, cur: Option<String>) -> Option<String> {
    d.update_replace
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    let mut st = d.update_status.lock().unwrap_or_else(|e| e.into_inner());
    st.replacing = false;
    st.holding = None;
    cur
}

/// A request that arrives while an update is built and waiting for landing batches (or while
/// its replacement builds) replaces it, instead of being refused (#3033). Pure part: only
/// the phase decides. Returns the commit that was waiting.
pub fn offer_replacement(
    s: &Status,
    slot: &mut Option<Request>,
    req: Request,
) -> Result<String, String> {
    let holding = match &s.holding {
        Some(h)
            if s.phase == "waiting for landing"
                || (s.replacing
                    && matches!(s.phase.as_str(), "fetching" | "building" | "testing")) =>
        {
            h.clone()
        }
        _ => return Err("an update is already in progress".into()),
    };
    if req.check_only {
        return Err("--check cannot replace a waiting update".into());
    }
    *slot = Some(req);
    Ok(holding)
}

/// Whether an update is waiting for landing batches, or its replacement is being built:
/// "Update now" applies to both.
pub fn is_waiting(d: &Daemon) -> bool {
    let s = d.update_status.lock().unwrap_or_else(|e| e.into_inner());
    s.phase == "waiting for landing" || (s.replacing && s.holding.is_some())
}

/// Whether a new request would replace a waiting update rather than be refused.
pub fn is_replaceable(d: &Daemon) -> bool {
    offer_replacement(
        &d.update_status.lock().unwrap_or_else(|e| e.into_inner()),
        &mut None,
        Request::default(),
    )
    .is_ok()
}

/// Offer `req` as the replacement of the update waiting for landing (#3033). The direction
/// guard is applied against the waiting target as well as the running one (the latter when it
/// is built); a refused request leaves the waiting update as it was. The answer says what
/// happens.
pub fn accept_replacement(d: &Daemon, req: Request) -> Result<String, String> {
    let holding = {
        let s = d.update_status.lock().unwrap_or_else(|e| e.into_inner());
        offer_replacement(&s, &mut None, req.clone())?
    };
    let cfg = UpdateCfg::load(&d.cfg.config_dir)?;
    let channel = req.channel.clone().unwrap_or_else(|| cfg.channel.clone());
    if channel != Channel::Release {
        let rt = Runtimes::new(&d.cfg.data_dir);
        fetch_locked(d, &cfg, &rt).map_err(|e| format!("{TRY_LATER}: {e}"))?;
        let target = match &req.sha {
            Some(s) => git::rev_parse(&rt.mirror(), s)
                .map_err(|_| format!("{s} is not a commit in the source"))?,
            None => resolve_for(d, &channel, &rt.mirror())?,
        };
        if target == holding {
            return Err(format!("the waiting update already goes to {target}"));
        }
        check_move(
            &rt.mirror(),
            Some(&holding),
            &target,
            req.rollback,
            &rt.bad(),
        )?;
    }
    let mut slot = d.update_replace.lock().unwrap_or_else(|e| e.into_inner());
    let s = d.update_status.lock().unwrap_or_else(|e| e.into_inner());
    let holding = offer_replacement(&s, &mut slot, req)?;
    drop(s);
    drop(slot);
    d.poke();
    Ok(format!(
        "this replaces the waiting update to {}; it will take over in its place",
        &holding[..holding.len().min(12)]
    ))
}

/// The unfinished batches with their tasks and windows.
fn wait_info(d: &Daemon, deadline: &str, since_ms: u64, urgent: bool) -> Wait {
    let batches = blocking_batches(d, since_ms)
        .into_iter()
        .map(|b| WaitBatch {
            window_min: d
                .project_id_by_name(&b.project)
                .and_then(|p| crate::landing::load_config(d, p).ok())
                .map_or(0, |c| c.window.as_secs().div_ceil(60)),
            tasks: b
                .tasks
                .split(',')
                .filter_map(|t| t.trim().parse().ok())
                .collect(),
            project: b.project,
            id: b.id,
            phase: b.phase,
        })
        .collect();
    Wait {
        batches,
        checks: blocking_work(d, since_ms, urgent),
        deadline: deadline.into(),
        since_ms,
    }
}

/// The local clock time of `at_ms`, `HH:MM` (UTC if the local time cannot be had).
pub fn clock_at(at_ms: u64) -> String {
    clock_of_secs(at_ms / 1000)
}

/// The local clock time `after` from now, `HH:MM` (UTC if the local time cannot be had).
fn clock_after(after: Duration) -> String {
    clock_of_secs(now_ms() / 1000 + after.as_secs())
}

/// `HH:MM` local time of `at` (seconds since the epoch), formatted in this process: the views
/// ask for it on every build, and a `date` process each time is not worth a clock.
fn clock_of_secs(at: u64) -> String {
    local_hhmm(at).unwrap_or_else(|| format!("{:02}:{:02} UTC", at / 3600 % 24, at / 60 % 60))
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn local_hhmm(at: u64) -> Option<String> {
    use nix::libc;
    let t = libc::time_t::try_from(at).ok()?;
    // SAFETY: `localtime_r` writes only into the `tm` it is given, which is a valid, owned,
    // zeroed struct; `t` is a plain value.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::localtime_r(&t, &mut tm) };
    if r.is_null() {
        return None;
    }
    Some(format!("{:02}:{:02}", tm.tm_hour, tm.tm_min))
}

#[cfg(not(unix))]
fn local_hhmm(_at: u64) -> Option<String> {
    None
}

/// The owner's "Update now": stop waiting for landing batches. `Err` with the reason if no
/// update is waiting.
pub fn update_now(d: &Daemon) -> Result<(), String> {
    let s = d.update_status.lock().unwrap_or_else(|e| e.into_inner());
    if s.phase != "waiting for landing" && !(s.replacing && s.holding.is_some()) {
        return Err(format!(
            "no update is waiting for a landing batch (update: {})",
            s.phase
        ));
    }
    d.update_now.store(true, Ordering::SeqCst);
    drop(s);
    d.poke();
    Ok(())
}

/// Wait for the landing batches with the built update to `sha` held, as [`drain_and_take_over`]
/// does, and return the commit to take over to: `sha`, or the newest replacement that was built
/// and tested meanwhile (#3033). Takes no action itself (a test cannot survive the exec).
pub fn drain_for(d: &Arc<Daemon>, sha: &str, cap: Duration) -> String {
    d.update_replace
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    {
        let mut st = d.update_status.lock().unwrap_or_else(|e| e.into_inner());
        st.holding = Some(sha.to_string());
        st.replacing = false;
    }
    drain_loop(d, cap, Some(sha), false).unwrap_or_else(|| sha.to_string())
}

/// [`take_over`] after waiting for the running landing batches (unless `now`). Only returns
/// if the takeover failed; landing is then let go again.
pub fn drain_and_take_over(d: &Arc<Daemon>, sha: &str, now: bool) -> String {
    let sha = if now {
        sha.to_string()
    } else {
        drain_for(d, sha, drain_cap(d))
    };
    let r = take_over(d, &sha);
    d.landing.set_draining(false);
    r
}

/// The watchdog's script. It uses only `/bin/sh` builtins, `/bin/sleep`, `/bin/kill` and
/// `/usr/bin/grep`, which are Apple's and need no `syspolicyd` scan, so it runs when a hung
/// successor (stuck at `_dyld_start` or in `Daemon::start`) does not. Arguments: boots.log,
/// runtime sha, pid, earliest `reached-serving` time in ms, deadline in seconds. It exits at
/// once when that line is in, or the pid is gone; at the deadline it kills the pid with
/// SIGKILL, which the start tracker counts as a crash.
pub const WATCHDOG_SH: &str = r#"log=$1; sha=$2; pid=$3; since=$4; left=$5
served() {
  /usr/bin/grep " $sha reached-serving" "$log" 2>/dev/null | {
    while read -r t s e r; do
      [ "$t" -ge "$since" ] 2>/dev/null && exit 0
    done
    exit 1
  }
}
while [ "$left" -gt 0 ]; do
  served && exit 0
  /bin/kill -0 "$pid" 2>/dev/null || exit 0
  /bin/sleep 1
  left=$((left - 1))
done
served && exit 0
/bin/kill -9 "$pid" 2>/dev/null
exit 0
"#;

/// Starts the watchdog for the successor that will keep this pid. `None` when the deadline is 0
/// or the shell cannot start.
#[cfg(unix)]
fn start_watchdog(
    boots_log: &Path,
    sha: &str,
    since_ms: u64,
    deadline_s: u64,
) -> Option<std::process::Child> {
    use std::process::Stdio;
    if deadline_s == 0 {
        return None;
    }
    Command::new("/bin/sh")
        .arg("-c")
        .arg(WATCHDOG_SH)
        .arg("mason-watchdog")
        .arg(boots_log)
        .arg(sha)
        .arg(std::process::id().to_string())
        .arg(since_ms.to_string())
        .arg(deadline_s.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

/// Why a takeover must wait: `syspolicyd` is held (down or stuck) or pegged, so a new
/// non-Apple binary would hang at `_dyld_start`. Pure: `held` is the spawn hold, `reading` the
/// broker's (busy %, limit %, since).
pub fn syspolicyd_refusal(held: bool, reading: Option<(u32, u32, Option<u64>)>) -> Option<String> {
    if held {
        return Some("macOS's syspolicyd is not running or is stuck".into());
    }
    match reading {
        Some((busy, max, _)) if max > 0 && busy >= max => Some(format!(
            "macOS's syspolicyd is busy ({busy}%, limit {max}%)"
        )),
        _ => None,
    }
}

/// What a takeover writes before it execs `sha` (`current`, `previous`, a `start` in
/// `boots.log`), and how to take it back when the exec fails (#3996).
struct TakeoverRecord {
    rt: Runtimes,
    sha: String,
    current: Option<String>,
    previous: Option<String>,
}

impl TakeoverRecord {
    /// Make `sha` current. The `start` is recorded by [`Self::start`].
    fn set(rt: &Runtimes, sha: &str) -> std::io::Result<TakeoverRecord> {
        let was = TakeoverRecord {
            rt: Runtimes {
                root: rt.root.clone(),
            },
            sha: sha.to_string(),
            current: rt.current(),
            previous: rt.previous(),
        };
        rt.set_current(sha)?;
        Ok(was)
    }

    fn start(&self, at_ms: u64) {
        Boots::new(&self.rt).record(at_ms, &self.sha, "start");
    }

    /// The exec failed: both pointers as they were, and the start closed, so it is no crash.
    fn undo(&self, at_ms: u64) -> std::io::Result<()> {
        Boots::new(&self.rt).record(at_ms, &self.sha, "refused");
        self.rt
            .put_pointers(self.current.as_deref(), self.previous.as_deref())
    }
}

/// Replace this process with the new runtime, keeping its pid. The step hosts
/// are other processes and do not notice; the new daemon finds them as it
/// would after any restart. Only returns if the exec fails.
pub fn take_over(d: &Arc<Daemon>, sha: &str) -> String {
    if let Some(why) = syspolicyd_refusal(
        mason_platform::process::spawn_held(),
        d.broker.policy_hold(),
    ) {
        return fail(
            d,
            format!(
                "takeover waits: {why}, so the new runtime could hang at start; trying again later"
            ),
        );
    }
    let rt = Runtimes::new(&d.cfg.data_dir);
    // The bundle is built and signed first (it takes a while), and swapped in only once nothing
    // more can start from the old one: just before the exec.
    let staged = crate::stable_app::stage(&d.cfg, &rt, sha);
    let record = match TakeoverRecord::set(&rt, sha) {
        Ok(r) => r,
        Err(e) => return fail(d, format!("could not record the new runtime: {e}")),
    };
    let started_ms = now_ms();
    record.start(started_ms);
    // Let an event being appended finish; nothing is half-written when we go.
    d.quiesce();
    crate::takeover_cost::exec(d, sha);
    // A planned restart: the successor's `start` row is not a crash.
    let _ = d.store.add_health("planned", "", None, sha, now_ms());
    let mut args = d.cfg.exec_args.clone();
    // The same port, so clients that reconnect find it where it was.
    if let Some(port) = std::fs::read_to_string(d.cfg.info_path())
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["port"].as_u64())
    {
        if let Some(i) = args.iter().position(|a| a == "--port") {
            args.drain(i..(i + 2).min(args.len()));
        }
        args.extend(["--port".into(), port.to_string()]);
    }
    args.extend(["--runtime-sha".into(), sha.into()]);
    let exe = crate::stable_app::executable(staged.as_ref(), &rt, sha);
    // Agents' bridges wait for the controller for as long as this file exists (#2087); the
    // new daemon removes it once it serves.
    let marker = d
        .cfg
        .data_dir
        .join(mason_adapter_api::contract::TAKEOVER_MARKER);
    let _ = std::fs::write(&marker, now_ms().to_string());
    // A successor that hangs before it serves is killed after `serve_deadline_s`; the start
    // then counts as a crash and the rollback rule applies.
    #[cfg(unix)]
    let mut watchdog = {
        let deadline = UpdateCfg::load(&d.cfg.config_dir)
            .map_or(DEFAULT_SERVE_DEADLINE_S, |c| c.serve_deadline_s);
        start_watchdog(&rt.root.join("boots.log"), sha, started_ms, deadline)
    };
    // Tell the monitors this is on purpose and how long it takes. Only a message, and a wait of
    // at most two seconds for the sessions to flush it; nothing about the update changes.
    crate::restart_notice::announce(d, "update", sha, crate::restart_notice::FLUSH_BOUND);
    let err = mason_platform::process::replace_process(Command::new(exe).args(&args));
    // Still here: the exec failed. Put things back.
    #[cfg(unix)]
    if let Some(w) = watchdog.as_mut() {
        let _ = w.kill();
        let _ = w.wait();
    }
    let _ = std::fs::remove_file(&marker);
    if let Some(s) = &staged {
        s.revert();
    }
    let _ = d.store.add_health("cancelled", "", None, sha, now_ms());
    let mut why = format!("could not start the new runtime: {err}");
    if let Err(e) = record.undo(now_ms()) {
        why.push_str(&format!(
            "; the record of the runtime could not be put back: {e}"
        ));
    }
    fail(d, why)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_compat_binary_that_never_exits_leaves_no_file_and_returns() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("mason-compat-hang-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let bin = d.join("masond");
        std::fs::write(&bin, "#!/bin/sh\nsleep 60\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        Runtimes::write_compat_within(&d, Duration::from_millis(500));
        assert!(!d.join("COMPAT").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    fn run_watchdog(log: &str, pid: u32, since: u64, deadline: u64) -> std::process::ExitStatus {
        Command::new("/bin/sh")
            .arg("-c")
            .arg(WATCHDOG_SH)
            .arg("w")
            .arg(log)
            .arg("abc")
            .arg(pid.to_string())
            .arg(since.to_string())
            .arg(deadline.to_string())
            .status()
            .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn the_watchdog_kills_a_successor_that_never_serves() {
        let d = std::env::temp_dir().join(format!("mason-wd-kill-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let log = d.join("boots.log");
        std::fs::write(&log, "100 abc start\n50 abc reached-serving\n").unwrap();
        let mut dummy = Command::new("/bin/sleep").arg("300").spawn().unwrap();
        assert!(run_watchdog(log.to_str().unwrap(), dummy.id(), 100, 1).success());
        // Killed by SIGKILL: no exit code.
        assert!(dummy.wait().unwrap().code().is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn the_watchdog_exits_and_spares_a_successor_that_serves() {
        let d = std::env::temp_dir().join(format!("mason-wd-ok-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let log = d.join("boots.log");
        std::fs::write(&log, "100 abc start\n120 abc reached-serving\n").unwrap();
        let mut dummy = Command::new("/bin/sleep").arg("300").spawn().unwrap();
        assert!(run_watchdog(log.to_str().unwrap(), dummy.id(), 100, 30).success());
        assert!(dummy.try_wait().unwrap().is_none(), "still alive");
        let _ = dummy.kill();
        let _ = dummy.wait();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_held_or_pegged_syspolicyd_refuses_a_takeover() {
        assert!(syspolicyd_refusal(true, None).is_some());
        assert!(syspolicyd_refusal(false, Some((400, 300, Some(1)))).is_some());
        assert!(syspolicyd_refusal(false, Some((20, 300, None))).is_none());
        assert!(syspolicyd_refusal(false, None).is_none());
    }

    #[test]
    fn a_killed_successor_counts_as_a_crash_for_rollback() {
        // The watchdog's kill leaves a `start` with no `healthy`: three in five minutes roll back.
        let log = crashed("new");
        assert_eq!(crash_rule(&log, "new", 180_000), Some(Rule::Short));
    }

    #[cfg(unix)]
    #[test]
    fn the_clock_reads_the_same_as_date_does() {
        for at in [0u64, 86_399, 1_700_000_000, 1_765_800_000, 1_782_000_123] {
            let when = if cfg!(target_os = "macos") {
                at.to_string()
            } else {
                format!("@{at}")
            };
            let flag = if cfg!(target_os = "macos") {
                "-r"
            } else {
                "-d"
            };
            let out = Command::new("date")
                .args([flag, &when, "+%H:%M"])
                .output()
                .expect("date runs");
            let want = String::from_utf8_lossy(&out.stdout).trim().to_string();
            assert_eq!(clock_at(at * 1000), want, "at {at}");
        }
    }

    fn boot(at: u64, sha: &str, ev: &str) -> Boot {
        Boot {
            at_ms: at,
            sha: sha.into(),
            event: ev.into(),
            schema: None,
        }
    }

    fn cand(sha: &str, schema: u32, kinds: &[&str]) -> Candidate {
        Candidate {
            sha: sha.into(),
            ready: true,
            bad: false,
            compat: Some(Compat {
                schema,
                kinds: kinds.iter().map(|k| k.to_string()).collect(),
            }),
        }
    }

    fn needs(schema: u32, kinds: &[&str]) -> Needs {
        Compat {
            schema,
            kinds: kinds.iter().map(|k| k.to_string()).collect(),
        }
    }

    /// `decide` for a database nobody asked about: the plain crash rule.
    fn plain(current: &str, previous: Option<&str>, log: &[Boot], now: u64) -> Decision {
        let cands: Vec<Candidate> = previous
            .map(|p| Candidate {
                sha: p.into(),
                ready: true,
                bad: false,
                compat: None,
            })
            .into_iter()
            .collect();
        decide(current, previous, log, now, None, &cands, None)
    }

    fn crashed(sha: &str) -> Vec<Boot> {
        let m = 60_000;
        (0..3).map(|i| boot(i * m, sha, "start")).collect()
    }

    #[test]
    fn a_compatible_previous_is_rolled_back_to() {
        let log = crashed("new");
        let n = needs(5, &["a", "b"]);
        let cands = [
            cand("old", 5, &["a", "b", "c"]),
            cand("older", 9, &["a", "b"]),
        ];
        assert_eq!(
            decide("new", Some("old"), &log, 180_000, Some(&n), &cands, None),
            Decision::RollBack {
                from: "new".into(),
                to: "old".into()
            }
        );
    }

    #[test]
    fn a_previous_missing_a_kind_is_skipped_for_an_older_compatible_runtime() {
        let log = crashed("new");
        let n = needs(5, &["a", "b"]);
        let cands = [cand("old", 5, &["a"]), cand("older", 6, &["a", "b"])];
        assert_eq!(
            decide("new", Some("old"), &log, 180_000, Some(&n), &cands, None),
            Decision::RollBack {
                from: "new".into(),
                to: "older".into()
            }
        );
        // A schema one behind is skipped too, and a bad or incomplete runtime never chosen.
        let mut bad = cand("older", 6, &["a", "b"]);
        bad.bad = true;
        let mut unready = cand("oldest", 6, &["a", "b"]);
        unready.ready = false;
        let cands = [cand("old", 4, &["a", "b"]), bad, unready];
        assert!(matches!(
            decide("new", Some("old"), &log, 180_000, Some(&n), &cands, None),
            Decision::Stranded { .. }
        ));
    }

    #[test]
    fn none_compatible_restores_the_backup_or_runs_nothing() {
        let log = crashed("new");
        let n = needs(7, &["a", "x"]);
        let cands = [cand("old", 5, &["a"]), cand("older", 4, &["a"])];
        let b = needs(5, &["a"]);
        let backup = Path::new("/b/store-1.db");
        match decide(
            "new",
            Some("old"),
            &log,
            180_000,
            Some(&n),
            &cands,
            Some((backup, &b)),
        ) {
            Decision::Restore {
                from, to, backup, ..
            } => assert_eq!(
                (from.as_str(), to.as_str(), backup.to_str()),
                ("new", "old", Some("/b/store-1.db"))
            ),
            d => panic!("{d:?}"),
        }
        // No backup: nothing new runs.
        assert!(matches!(
            decide("new", Some("old"), &log, 180_000, Some(&n), &cands, None),
            Decision::Stranded { .. }
        ));
        // A backup the previous runtime cannot read does not help either.
        let too_new = needs(6, &["a"]);
        assert!(matches!(
            decide(
                "new",
                Some("old"),
                &log,
                180_000,
                Some(&n),
                &cands,
                Some((backup, &too_new))
            ),
            Decision::Stranded { .. }
        ));
    }

    #[test]
    fn an_incompatible_last_boot_is_not_a_crash_but_is_not_run_either() {
        let log = vec![
            boot(0, "new", "start"),
            boot(1, "new", "incompatible"),
            boot(2, "new", "start"),
            boot(3, "new", "incompatible"),
        ];
        assert_eq!(crashes_in(&log, "new", 10, CRASH_WINDOW_MS), 0);
        let n = needs(7, &[]);
        assert!(matches!(
            decide(
                "new",
                Some("old"),
                &log,
                10,
                Some(&n),
                &[cand("old", 5, &[])],
                None
            ),
            Decision::Stranded { .. }
        ));
        assert_eq!(
            decide(
                "new",
                Some("old"),
                &log,
                10,
                Some(&n),
                &[cand("old", 8, &[])],
                None
            ),
            Decision::RollBack {
                from: "new".into(),
                to: "old".into()
            }
        );
    }

    #[test]
    fn a_runtime_without_compat_reads_only_what_it_last_ran_healthy_on() {
        let mut healthy = boot(5, "old", "healthy");
        healthy.schema = Some(5);
        let log = vec![healthy];
        let c = Candidate {
            sha: "old".into(),
            ready: true,
            bad: false,
            compat: None,
        };
        assert!(cannot_read(&c, &needs(5, &["a"]), &log).is_none());
        assert!(cannot_read(&c, &needs(6, &[]), &log).is_some());
        assert!(
            cannot_read(&c, &needs(1, &[]), &[]).is_some(),
            "no record: unable"
        );
    }

    #[test]
    fn compat_round_trips_and_a_boot_line_with_a_schema_still_parses() {
        let c = Compat::this_build();
        assert_eq!(Compat::parse(&c.to_json()), Some(c));
        let d = tempfile::tempdir().unwrap();
        let rt = Runtimes::new(d.path());
        let boots = Boots::new(&rt);
        boots.record_with(1, "aaa", "healthy", Some(98));
        boots.record(2, "aaa", "start");
        let all = boots.all();
        assert_eq!((all[0].schema, all[1].schema), (Some(98), None));
        assert_eq!(all[0].event, "healthy");
    }

    #[test]
    fn restoring_moves_the_live_database_aside_and_keeps_it() {
        let d = tempfile::tempdir().unwrap();
        let mk = |p: &Path, n: i64| {
            let c = rusqlite::Connection::open(p).unwrap();
            c.execute_batch("CREATE TABLE events (seq INTEGER PRIMARY KEY, kind TEXT)")
                .unwrap();
            for _ in 0..n {
                c.execute("INSERT INTO events(kind) VALUES ('tick')", [])
                    .unwrap();
            }
        };
        let (live, backup) = (d.path().join("mason.db"), d.path().join("b.db"));
        mk(&live, 5);
        mk(&backup, 3);
        let (stranded, lost, restored) =
            restore_database(&live, &backup, &d.path().join("backups"), 42).unwrap();
        assert_eq!((lost, restored), (5, 3));
        assert!(stranded.ends_with("stranded-42.db") && stranded.is_file());
        assert_eq!(last_seq_of(&live), 3);
        assert_eq!(last_seq_of(&stranded), 5);
    }

    #[test]
    fn a_restore_whose_copy_fails_leaves_the_live_database_in_place() {
        let d = tempfile::tempdir().unwrap();
        let live = d.path().join("mason.db");
        let c = rusqlite::Connection::open(&live).unwrap();
        c.execute_batch(
            "CREATE TABLE events (seq INTEGER PRIMARY KEY, kind TEXT);
             INSERT INTO events(kind) VALUES ('tick');",
        )
        .unwrap();
        drop(c);
        let backups = d.path().join("backups");
        let garbage = d.path().join("garbage.db");
        std::fs::write(&garbage, "not a database, however long it is".repeat(100)).unwrap();
        // A copy that fails, and one that does not open.
        for backup in [d.path().join("gone.db"), garbage] {
            let err = restore_database(&live, &backup, &backups, 42).unwrap_err();
            assert!(err.contains("cannot copy"), "{err}");
            assert_eq!(last_seq_of(&live), 1);
            assert!(!with_suffix(&live, ".restoring").exists());
            assert_eq!(std::fs::read_dir(&backups).unwrap().count(), 0);
        }
    }

    #[test]
    fn a_move_to_another_volume_copies_the_file() {
        let d = tempfile::tempdir().unwrap();
        let (from, to) = (d.path().join("a"), d.path().join("b"));
        std::fs::write(&from, "live").unwrap();
        let other = |_: &Path, _: &Path| Err(std::io::ErrorKind::CrossesDevices.into());
        move_file(&from, &to, &other).unwrap();
        assert!(!from.exists());
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "live");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_exec_keeps_the_previous_runtime_and_leaves_no_open_start() {
        let d = tempfile::tempdir().unwrap();
        let rt = Runtimes::new(d.path());
        rt.set_current("older").unwrap();
        rt.set_current("old").unwrap();
        let record = TakeoverRecord::set(&rt, "new").unwrap();
        record.start(1);
        let err = mason_platform::process::replace_process(&mut Command::new("/no/such/program"));
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        record.undo(2).unwrap();
        assert_eq!(rt.current().as_deref(), Some("old"));
        assert_eq!(rt.previous().as_deref(), Some("older"));
        let log = Boots::new(&rt).all();
        assert_eq!(crashes_in(&log, "new", 3, CRASH_WINDOW_MS), 0);
        assert_eq!(unclean_in(&log, "new", 3, LONG_CRASH_WINDOW_MS), 0);
    }

    /// The copy starts out Apple-signed and ends ad-hoc signed, so the test never
    /// creates (or deletes) an unsigned Mach-O, which can crash syspolicyd.
    #[test]
    #[cfg(target_os = "macos")]
    fn installed_binaries_are_adhoc_signed_with_a_mason_identifier() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("masond");
        std::fs::copy("/usr/bin/true", &bin).unwrap();
        sign_installed(&bin, None).unwrap();
        let out = Command::new("/usr/bin/codesign")
            .arg("-dv")
            .arg(&bin)
            .output()
            .unwrap();
        let info = String::from_utf8_lossy(&out.stderr);
        assert!(info.contains("Signature=adhoc"), "{info}");
        assert!(
            info.contains("Identifier=com.brianm998.mason.masond"),
            "{info}"
        );
        assert!(Command::new(&bin).status().unwrap().success());
    }

    #[test]
    fn signing_reports_a_missing_file() {
        let d = tempfile::tempdir().unwrap();
        let missing = d.path().join("absent");
        if cfg!(target_os = "macos") {
            assert!(sign_installed(&missing, None).is_err());
        } else {
            assert!(sign_installed(&missing, None).is_ok());
        }
    }

    /// Checked as arguments, not by signing: a real identity reads the login keychain, which
    /// can put an approval dialog on screen, and nothing automated may do that.
    #[test]
    fn an_identity_signs_with_the_hardened_runtime_and_the_same_identifier() {
        let p = Path::new("/rt/abc/step-host");
        let with: Vec<String> = codesign_args(p, Some("Developer ID Application: X (T1)"))
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            with,
            [
                "--sign",
                "Developer ID Application: X (T1)",
                "--options",
                "runtime",
                "--force",
                "--identifier",
                "com.brianm998.mason.step-host",
                "/rt/abc/step-host"
            ]
        );
        let adhoc: Vec<String> = codesign_args(p, None)
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            adhoc,
            [
                "--sign",
                "-",
                "--force",
                "--identifier",
                "com.brianm998.mason.step-host",
                "/rt/abc/step-host"
            ]
        );
    }

    #[test]
    fn the_signing_identity_is_optional_and_blank_means_ad_hoc() {
        let none = UpdateCfg::parse("repo = \"/src\"\n").unwrap();
        assert_eq!(none.sign_identity, None);
        let blank = UpdateCfg::parse("repo = \"/src\"\nsign_identity = \"  \"\n").unwrap();
        assert_eq!(blank.sign_identity, None);
        let set = UpdateCfg::parse(
            "repo = \"/src\"\nsign_identity = \"79BBD50DFCA34E5242E55366B00A8D950F5A3A59\"\n",
        )
        .unwrap();
        assert_eq!(
            set.sign_identity.as_deref(),
            Some("79BBD50DFCA34E5242E55366B00A8D950F5A3A59")
        );
    }

    fn shas(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("{:040x}", i + 1)).collect()
    }

    fn proofs(table: &[(usize, Proof)]) -> impl Fn(&str) -> Proof + '_ {
        move |c: &str| {
            let i = usize::from_str_radix(c, 16).unwrap() - 1;
            table
                .iter()
                .find(|(k, _)| *k == i)
                .map_or(Proof::Untested, |(_, p)| *p)
        }
    }

    #[test]
    fn green_channel_picks_the_newest_commit_with_a_green_post_land_run() {
        let c = shas(4); // newest first
        let whole = proofs(&[(1, Proof::Green), (3, Proof::Green)]);
        let (pick, passed) = pick_green(&c, &whole, &|_| Proof::Untested, false).unwrap();
        assert_eq!(pick, c[1]);
        assert_eq!(passed.len(), 1);
    }

    #[test]
    fn green_channel_skips_a_newer_untested_commit() {
        let c = shas(3);
        let whole = proofs(&[(0, Proof::Untested), (1, Proof::Red), (2, Proof::Green)]);
        let (pick, passed) = pick_green(&c, &whole, &|_| Proof::Untested, false).unwrap();
        assert_eq!(pick, c[2]);
        assert!(passed[0].contains("no post-land run"), "{passed:?}");
        assert!(passed[1].contains("red"), "{passed:?}");
        let none = proofs(&[]);
        assert!(pick_green(&c, &none, &|_| Proof::Untested, false).is_err());
    }

    #[test]
    fn green_channel_counts_ledger_only_reds_as_green() {
        let c = shas(2);
        let whole = proofs(&[(0, Proof::LedgerOnly), (1, Proof::Green)]);
        let (pick, passed) = pick_green(&c, &whole, &|_| Proof::Untested, false).unwrap();
        assert_eq!(pick, c[0]);
        assert!(passed.is_empty());
        assert!(Proof::LedgerOnly.counts() && !Proof::Red.counts());
    }

    #[test]
    fn an_urgent_update_needs_only_its_own_range_green() {
        let c = shas(2);
        let whole = proofs(&[(1, Proof::Green)]);
        let range = proofs(&[(0, Proof::Green)]);
        let (calm, _) = pick_green(&c, &whole, &range, false).unwrap();
        assert_eq!(calm, c[1], "a calm update waits for the whole run");
        let (urgent, _) = pick_green(&c, &whole, &range, true).unwrap();
        assert_eq!(urgent, c[0]);
    }

    #[test]
    fn channels_parse() {
        assert_eq!(Channel::parse("stable").unwrap(), Channel::Stable);
        assert_eq!(Channel::parse("main").unwrap(), Channel::Main);
        assert_eq!(
            Channel::parse("branch:feature/x").unwrap(),
            Channel::Branch("feature/x".into())
        );
        assert!(Channel::parse("branch:-rf").is_err());
        assert!(Channel::parse("nightly").is_err());
        assert_eq!(Channel::Branch("a".into()).name(), "branch:a");
        assert_eq!(Channel::Green("a".into()).name(), "green:a");
    }

    #[test]
    fn the_config_names_what_is_missing() {
        let c = UpdateCfg::parse("repo = \"/src\"\nchannel = \"main\"\n").unwrap();
        assert_eq!(
            (c.channel, c.bins[0].as_str(), c.out_dir.as_str()),
            (Channel::Main, "masond", "target/release")
        );
        assert!(UpdateCfg::parse("channel = \"main\"")
            .unwrap_err()
            .contains("`repo` is required"));
        assert!(UpdateCfg::parse("repo = \"x\"\nbins = [\"step-host\"]")
            .unwrap_err()
            .contains("start with masond"));
        assert!(
            UpdateCfg::parse("repo = \"x\"\nbins = [\"masond\", \"../evil\"]")
                .unwrap_err()
                .contains("plain file names")
        );
        assert!(UpdateCfg::parse("repo = \"x\"\nchannel = \"nope\"").is_err());
    }

    #[test]
    fn stopped_starts_are_not_crashes() {
        let m = 60_000;
        let mut log = vec![];
        for i in 0..3 {
            log.push(boot(i * m, "new", "start"));
            log.push(boot(i * m + 1, "new", "stopped"));
        }
        assert_eq!(crashes_in(&log, "new", 3 * m, CRASH_WINDOW_MS), 0);
        assert_eq!(
            plain("new", Some("old"), &log, 3 * m),
            Decision::Run("new".into())
        );
        // Starts with no ending still count.
        let log: Vec<Boot> = (0..3).map(|i| boot(i * m, "new", "start")).collect();
        assert_eq!(crashes_in(&log, "new", 3 * m, CRASH_WINDOW_MS), 3);
    }

    #[test]
    fn refused_starts_are_not_crashes() {
        let m = 60_000;
        let mut log = vec![];
        for i in 0..3 {
            log.push(boot(i * m, "new", "start"));
            log.push(boot(i * m + 1, "new", "refused"));
        }
        assert_eq!(crashes_in(&log, "new", 3 * m, CRASH_WINDOW_MS), 0);
        assert_eq!(
            plain("new", Some("old"), &log, 3 * m),
            Decision::Run("new".into())
        );
        // Real crashes still count, refusals among them do not.
        let log = vec![
            boot(0, "new", "start"),
            boot(m, "new", "start"),
            boot(m + 1, "new", "refused"),
            boot(2 * m, "new", "start"),
            boot(3 * m, "new", "start"),
        ];
        assert_eq!(crashes_in(&log, "new", 4 * m, CRASH_WINDOW_MS), 3);
        let log = vec![
            boot(0, "new", "start"),
            boot(m, "new", "start"),
            boot(2 * m, "new", "start"),
        ];
        assert!(matches!(
            plain("new", Some("old"), &log, 3 * m),
            Decision::RollBack { .. }
        ));
    }

    #[test]
    fn healthy_waits_for_every_milestone_then_the_delay() {
        let after = Duration::from_millis(30_000);
        let mut r = vec![(Milestone::StoreOpen, 100), (Milestone::Recovered, 200)];
        assert_eq!(healthy_due(&r, 0, 1_000_000, after), None);
        r.push((Milestone::Admitted, 300));
        assert_eq!(healthy_due(&r, 0, 1_000_000, after), None);
        r.push((Milestone::Serving, 400));
        assert_eq!(healthy_due(&r, 0, 30_399, after), None);
        assert_eq!(healthy_due(&r, 0, 30_400, after), Some(30_400));
        assert_eq!(healthy_due(&r, 0, 99_999, Duration::ZERO), Some(400));
    }

    fn unclean(n: u64, healthy_between: bool) -> Vec<Boot> {
        let m = 60_000;
        let mut log = vec![];
        for i in 0..n {
            log.push(boot(i * 10 * m, "new", "start"));
            if healthy_between {
                log.push(boot(i * 10 * m + 1, "new", "healthy"));
            }
        }
        log
    }

    #[test]
    fn five_unclean_exits_in_an_hour_roll_back_even_when_healthy_between() {
        let m = 60_000;
        // Starts ten minutes apart: the short rule never sees three.
        let log = unclean(5, true);
        assert_eq!(crash_rule(&log, "new", 45 * m), Some(Rule::Long));
        assert_eq!(
            plain("new", Some("old"), &log, 45 * m),
            Decision::RollBack {
                from: "new".into(),
                to: "old".into()
            }
        );
        let log = unclean(4, true);
        assert_eq!(crash_rule(&log, "new", 35 * m), None);
        assert_eq!(
            plain("new", Some("old"), &log, 35 * m),
            Decision::Run("new".into())
        );
        // A clean stop clears the start before it.
        let mut log = unclean(5, true);
        log.insert(2, boot(2, "new", "stopped"));
        assert_eq!(crash_rule(&log, "new", 45 * m), None);
        // Outside the hour they no longer count.
        assert_eq!(crash_rule(&unclean(5, false), "new", 200 * m), None);
        // The short rule is as before.
        assert_eq!(crash_rule(&crashed("new"), "new", 3 * m), Some(Rule::Short));
    }

    #[test]
    fn decide_never_rolls_back_to_a_bad_build() {
        let log = crashed("old");
        let mut bad = cand("new", 5, &["a"]);
        bad.bad = true;
        let n = needs(5, &["a"]);
        let d = decide("old", Some("new"), &log, 3 * 60_000, Some(&n), &[bad], None);
        assert!(!matches!(d, Decision::RollBack { .. }), "{d:?}");
        let mut bad = cand("new", 5, &["a"]);
        bad.bad = true;
        let d = decide("old", Some("new"), &log, 3 * 60_000, None, &[bad], None);
        assert!(!matches!(d, Decision::RollBack { .. }), "{d:?}");
    }

    #[test]
    fn a_build_that_never_reaches_the_milestones_is_never_healthy_and_never_comes_back() {
        // A build that fails before the store opens records no milestone: not healthy even with a
        // zero delay, however late it is.
        assert_eq!(healthy_due(&[], 0, u64::MAX / 2, Duration::ZERO), None);
        // Three starts, none healthy: the short rule rolls back to the old build.
        let log = crashed("new");
        assert_eq!(
            plain("new", Some("old"), &log, 3 * 60_000),
            Decision::RollBack {
                from: "new".into(),
                to: "old".into()
            }
        );
        // Afterwards the old build runs and its crashes never send it back to the bad build.
        let d = tempfile::tempdir().unwrap();
        let rt = Runtimes::new(d.path());
        rt.set_current("old").unwrap();
        rt.set_current("new").unwrap();
        rt.mark_bad("new");
        rt.roll_back_to("old").unwrap();
        assert_ne!(rt.previous().as_deref(), Some("new"));
        let mut cands = vec![Candidate {
            sha: "new".into(),
            ready: true,
            bad: true,
            compat: None,
        }];
        cands.extend(rt.candidates("old").into_iter().filter(|c| c.sha != "new"));
        let d = decide(
            "old",
            rt.previous().as_deref(),
            &crashed("old"),
            3 * 60_000,
            None,
            &cands,
            None,
        );
        assert!(!matches!(d, Decision::RollBack { .. }), "{d:?}");
    }

    #[test]
    fn a_rollback_leaves_previous_alone() {
        let d = tempfile::tempdir().unwrap();
        let rt = Runtimes::new(d.path());
        rt.set_current("aaa").unwrap();
        rt.set_current("bbb").unwrap();
        rt.mark_bad("bbb");
        rt.roll_back_to("aaa").unwrap();
        assert_eq!(rt.current().as_deref(), Some("aaa"));
        assert_ne!(rt.previous().as_deref(), Some("bbb"));
        assert!(rt.bad().contains(&"bbb".to_string()));
        for sha in ["aaa", "bbb"] {
            std::fs::create_dir_all(rt.dir(sha)).unwrap();
            std::fs::write(rt.dir(sha).join("READY"), "").unwrap();
        }
        let log = crashed("aaa");
        let d = decide(
            "aaa",
            rt.previous().as_deref(),
            &log,
            3 * 60_000,
            None,
            &rt.candidates("aaa"),
            None,
        );
        assert!(!matches!(d, Decision::RollBack { .. }), "{d:?}");
    }

    #[test]
    fn the_last_milestone_is_read_from_the_log() {
        let log = vec![
            boot(0, "x", "start"),
            boot(1, "x", "reached-store-open"),
            boot(2, "x", "start"),
            boot(3, "x", "reached-store-open"),
            boot(4, "x", "reached-recovered"),
        ];
        assert_eq!(last_milestone(&log, "x").as_deref(), Some("recovered"));
        assert_eq!(last_milestone(&log[..1], "x"), None);
    }

    #[test]
    fn three_crashes_in_five_minutes_roll_back() {
        let m = 60_000;
        // Three starts, none healthy: the fourth start rolls back.
        let log = vec![
            boot(0, "new", "start"),
            boot(m, "new", "start"),
            boot(2 * m, "new", "start"),
        ];
        assert_eq!(
            plain("new", Some("old"), &log, 3 * m),
            Decision::RollBack {
                from: "new".into(),
                to: "old".into()
            }
        );
        // Two crashes: the third start still runs.
        let log = vec![boot(0, "new", "start"), boot(m, "new", "start")];
        assert_eq!(
            plain("new", Some("old"), &log, 2 * m),
            Decision::Run("new".into())
        );
        // A healthy mark in between resets the count.
        let log = vec![
            boot(0, "new", "start"),
            boot(m, "new", "start"),
            boot(2 * m, "new", "healthy"),
            boot(3 * m, "new", "start"),
        ];
        assert_eq!(
            plain("new", Some("old"), &log, 4 * m),
            Decision::Run("new".into())
        );
        // Crashes spread over more than five minutes do not add up.
        let log = vec![
            boot(0, "new", "start"),
            boot(4 * m, "new", "start"),
            boot(8 * m, "new", "start"),
        ];
        assert_eq!(
            plain("new", Some("old"), &log, 9 * m),
            Decision::Run("new".into())
        );
        // Nothing to go back to: run anyway.
        let log = vec![
            boot(0, "new", "start"),
            boot(m, "new", "start"),
            boot(2 * m, "new", "start"),
        ];
        assert!(matches!(
            plain("new", None, &log, 3 * m),
            Decision::RunAnyway { crashes: 3, .. }
        ));
        // Another version's crashes are not this one's.
        let log = vec![
            boot(0, "old", "start"),
            boot(m, "old", "start"),
            boot(2 * m, "old", "start"),
        ];
        assert_eq!(
            plain("new", Some("old"), &log, 3 * m),
            Decision::Run("new".into())
        );
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn prune_keeps_the_newest_n_restore_points_and_stranded_files() {
        let all = names(&[
            "store-100-aaa.db",
            "store-300-ccc.db",
            "store-200-bbb.db",
            "store-400-ddd.db",
            "stranded-50.db",
            "selftest-9.db",
        ]);
        let gone = prune_selection(&all, 2, &[]);
        assert_eq!(gone, names(&["store-200-bbb.db", "store-100-aaa.db"]));
        // A restore point stays even when it is old.
        let gone = prune_selection(&all, 2, &names(&["store-100-aaa.db"]));
        assert_eq!(gone, names(&["store-200-bbb.db"]));
        // Nothing to prune under the limit.
        assert!(prune_selection(&all, 4, &[]).is_empty());
    }

    #[test]
    fn prune_never_deletes_the_newest_backup() {
        let all = names(&["store-1-a.db", "store-2-b.db"]);
        assert_eq!(prune_selection(&all, 0, &[]), names(&["store-1-a.db"]));
        assert!(prune_selection(&names(&["store-1-a.db"]), 0, &[]).is_empty());
    }

    #[test]
    fn prune_removes_files_but_not_restore_points() {
        let d = tempfile::tempdir().unwrap();
        let rt = Runtimes::new(d.path());
        std::fs::create_dir_all(rt.backups_dir()).unwrap();
        for n in [
            "store-1-a.db",
            "store-2-b.db",
            "store-3-c.db",
            "stranded-9.db",
        ] {
            std::fs::write(rt.backups_dir().join(n), b"x").unwrap();
        }
        rt.set_current("aaa").unwrap();
        rt.set_backup_for("aaa", &rt.backups_dir().join("store-1-a.db"));
        let gone = rt.prune_backups(1);
        assert_eq!(gone, names(&["store-2-b.db"]));
        let left: Vec<String> = rt.backup_files().into_iter().map(|(n, _)| n).collect();
        assert_eq!(
            left,
            names(&["store-1-a.db", "store-3-c.db", "stranded-9.db"])
        );
        let j = rt.backups_json();
        assert_eq!(j[0]["restores_to"], "aaa");
    }

    #[test]
    fn backups_keep_defaults_to_five_and_zero_is_refused() {
        let base = "repo = \"r\"\n";
        assert_eq!(UpdateCfg::parse(base).unwrap().backups_keep, 5);
        let c = UpdateCfg::parse(&format!("{base}[backups]\nkeep = 2\n")).unwrap();
        assert_eq!(c.backups_keep, 2);
        assert!(UpdateCfg::parse(&format!("{base}[backups]\nkeep = 0\n")).is_err());
    }

    #[test]
    fn the_runtimes_directory_keeps_current_previous_and_bad() {
        let d = tempfile::tempdir().unwrap();
        let rt = Runtimes::new(d.path());
        assert_eq!((rt.current(), rt.previous()), (None, None));
        rt.set_current("aaa").unwrap();
        rt.set_current("bbb").unwrap();
        assert_eq!(
            (rt.current().as_deref(), rt.previous().as_deref()),
            (Some("bbb"), Some("aaa"))
        );
        rt.set_current("bbb").unwrap();
        assert_eq!(
            rt.previous().as_deref(),
            Some("aaa"),
            "setting the same one again keeps the previous"
        );
        rt.mark_bad("ccc");
        rt.mark_bad("ccc");
        assert_eq!(rt.bad(), ["ccc"]);
        rt.leave_alert("rolled back");
        assert_eq!(rt.take_alert().as_deref(), Some("rolled back"));
        assert_eq!(rt.take_alert(), None, "an alert is read once");
        assert!(!rt.is_ready("bbb"));
    }

    fn sh(cwd: &Path, args: &[&str]) -> String {
        git::run(cwd, args).unwrap_or_else(|e| panic!("{e}"))
    }

    /// A source repository: a -> b -> c on main, a side branch off a, a tag per commit.
    fn source() -> (tempfile::TempDir, Runtimes, UpdateCfg, [String; 4]) {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path().join("src");
        std::fs::create_dir_all(&repo).unwrap();
        sh(&repo, &["init", "-q", "-b", "main"]);
        let mut shas = vec![];
        for (i, f) in ["a", "b", "c"].iter().enumerate() {
            std::fs::write(repo.join(f), f).unwrap();
            sh(&repo, &["add", "-A"]);
            sh(
                &repo,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-qm",
                    f,
                ],
            );
            sh(&repo, &["tag", &format!("v0.{i}.0")]);
            shas.push(sh(&repo, &["rev-parse", "HEAD"]));
        }
        sh(&repo, &["checkout", "-q", "-b", "side", &shas[0]]);
        std::fs::write(repo.join("s"), "s").unwrap();
        sh(&repo, &["add", "-A"]);
        sh(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "s",
            ],
        );
        shas.push(sh(&repo, &["rev-parse", "HEAD"]));
        sh(&repo, &["checkout", "-q", "main"]);
        let cfg = UpdateCfg::parse(&format!(
            "repo = \"{}\"\nchannel = \"main\"\n",
            repo.display()
        ))
        .unwrap();
        let rt = Runtimes::new(&d.path().join("data"));
        fetch_source(&cfg, &rt).unwrap();
        (
            d,
            rt,
            cfg,
            [
                shas[0].clone(),
                shas[1].clone(),
                shas[2].clone(),
                shas[3].clone(),
            ],
        )
    }

    #[test]
    fn channels_resolve_to_commits() {
        let (_d, rt, _cfg, s) = source();
        assert_eq!(resolve(&Channel::Main, &rt.mirror()).unwrap(), s[2]);
        assert_eq!(
            resolve(&Channel::Stable, &rt.mirror()).unwrap(),
            s[2],
            "the newest v* tag"
        );
        assert_eq!(
            resolve(&Channel::Branch("side".into()), &rt.mirror()).unwrap(),
            s[3]
        );
        assert!(resolve(&Channel::Branch("nope".into()), &rt.mirror()).is_err());
    }

    #[test]
    fn an_update_to_an_ancestor_is_refused_without_an_explicit_rollback() {
        let (_d, rt, _cfg, s) = source();
        let m = rt.mirror();
        assert_eq!(
            check_move(&m, Some(&s[1]), &s[2], false, &[]).unwrap(),
            Move::Forward
        );
        assert_eq!(
            check_move(&m, Some(&s[2]), &s[2], false, &[]).unwrap(),
            Move::Same
        );
        let e = check_move(&m, Some(&s[2]), &s[0], false, &[]).unwrap_err();
        assert!(
            e.contains("ancestor") && e.contains("2 commit(s)") && e.contains("--rollback"),
            "{e}"
        );
        assert_eq!(
            check_move(&m, Some(&s[2]), &s[0], true, &[]).unwrap(),
            Move::Rollback
        );
        // Another branch is neither forward nor back: allowed.
        assert_eq!(
            check_move(&m, Some(&s[2]), &s[3], false, &[]).unwrap(),
            Move::Sideways
        );
        // A running version the source has never heard of cannot be compared.
        assert!(check_move(&m, Some("deadbeef"), &s[2], false, &[])
            .unwrap_err()
            .contains("not in the source"));
        // A build that crashed and was rolled back from is not tried again by accident.
        assert!(
            check_move(&m, Some(&s[1]), &s[2], false, std::slice::from_ref(&s[2]))
                .unwrap_err()
                .contains("rolled back")
        );
        assert_eq!(
            check_move(&m, Some(&s[1]), &s[2], true, std::slice::from_ref(&s[2])).unwrap(),
            Move::Forward
        );
        // First runtime ever: nothing to drop.
        assert_eq!(
            check_move(&m, None, &s[0], false, &[]).unwrap(),
            Move::Forward
        );
    }

    /// One more commit on main, changing `files`.
    fn commit(repo: &Path, files: &[&str]) -> String {
        for f in files {
            let p = repo.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, format!("{f} {:?}", std::time::SystemTime::now())).unwrap();
        }
        sh(repo, &["add", "-A"]);
        sh(
            repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "more",
            ],
        );
        sh(repo, &["rev-parse", "HEAD"])
    }

    #[test]
    fn a_daemon_is_out_of_date_only_when_a_step_forward_changes_what_goes_into_it() {
        let (d, rt, cfg, s) = source();
        let repo = d.path().join("src");
        let m = rt.mirror();
        let main = Channel::Main;
        // At the tip, and from a build directory: nothing to say.
        assert!(!assess(&main, &m, Some(&s[2]), &[]).unwrap().outdated);
        assert!(!assess(&main, &m, None, &[]).unwrap().outdated);

        // One commit forward: behind by one.
        let code = commit(&repo, &["crates/daemon/x.rs"]);
        fetch_source(&cfg, &rt).unwrap();
        let c = assess(&main, &m, Some(&s[2]), &[]).unwrap();
        assert_eq!(
            (c.outdated, c.behind, c.latest.as_str()),
            (true, 1, code.as_str())
        );

        // Commits that cannot change the daemon do not count on their own.
        let tip = commit(
            &repo,
            &["README.md", "docs/stages/s1.md", "clients/swift/App.swift"],
        );
        fetch_source(&cfg, &rt).unwrap();
        let c = assess(&main, &m, Some(&code), &[]).unwrap();
        assert_eq!(c.latest, tip);
        assert!(!c.outdated, "docs and clients only: {c:?}");
        // But they are counted once the daemon is behind for a real reason.
        assert_eq!(assess(&main, &m, Some(&s[2]), &[]).unwrap().behind, 2);

        // A nested markdown file outside docs is still source.
        let nested = commit(&repo, &["prompts/develop.md"]);
        fetch_source(&cfg, &rt).unwrap();
        assert!(assess(&main, &m, Some(&tip), &[]).unwrap().outdated);

        // Ahead of the channel, on another branch, or moving to a bad build: no offer.
        assert!(
            !assess(&Channel::Branch("side".into()), &m, Some(&s[2]), &[])
                .unwrap()
                .outdated
        );
        assert!(
            !assess(
                &Channel::Main,
                &m,
                Some(&tip),
                std::slice::from_ref(&nested)
            )
            .unwrap()
            .outdated
        );
    }

    #[test]
    fn a_monitor_is_out_of_date_only_when_its_own_source_changed() {
        let (d, rt, cfg, s) = source();
        let repo = d.path().join("src");
        let latest = |c: &Check, k: &str| {
            c.monitors
                .iter()
                .find(|(n, _)| n == k)
                .map(|(_, l)| l.clone())
                .unwrap()
        };
        let swift = commit(&repo, &["clients/swift/App.swift"]);
        let compose = commit(&repo, &["clients/compose/Main.kt"]);
        let schema = commit(&repo, &["schemas/mason.proto"]);
        let _unrelated = commit(&repo, &["crates/daemon/x.rs", "README.md"]);
        fetch_source(&cfg, &rt).unwrap();
        let c = assess(&Channel::Main, &rt.mirror(), Some(&s[0]), &[]).unwrap();
        assert_eq!(latest(&c, "swift"), swift, "generated Swift is checked in");
        assert_eq!(
            latest(&c, "compose"),
            schema,
            "Wire reads the schema at build time"
        );
        assert_ne!(compose, schema);
    }

    fn check(outdated: bool) -> Check {
        Check {
            channel: "branch:develop".into(),
            latest: "bbbbbbbbbbbb".into(),
            behind: 3,
            outdated,
            ..Default::default()
        }
    }

    #[test]
    fn the_banner_says_where_an_update_is_and_when_the_button_is_live() {
        let idle = Status {
            phase: "idle".into(),
            ..Default::default()
        };
        assert_eq!(
            daemon_banner(&check(true), "aaaaaaaaaaaa", &idle),
            (
                "masond is 3 commits behind develop (aaaaaaaa → bbbbbbbb).".to_string(),
                true
            )
        );
        assert_eq!(
            daemon_banner(&check(false), "a", &idle),
            (String::new(), false)
        );
        for phase in ["fetching", "building", "testing", "taking over"] {
            let s = Status {
                phase: phase.into(),
                ..Default::default()
            };
            let (text, live) = daemon_banner(&check(true), "a", &s);
            assert!(
                text.starts_with("Updating masond") && !live,
                "{phase}: {text}"
            );
        }
        let failed = Status {
            phase: "failed".into(),
            error: Some("`cargo build` failed:\nlots\nof lines".into()),
            ..Default::default()
        };
        let (text, live) = daemon_banner(&check(true), "a", &failed);
        assert!(
            text.contains("`cargo build` failed:") && !text.contains("lots") && live,
            "{text}"
        );
        assert_eq!(
            daemon_banner(&check(false), "a", &failed),
            (String::new(), false)
        );
    }

    #[test]
    fn a_request_while_waiting_for_landing_is_kept_as_the_replacement() {
        let mut held = waiting();
        held.holding = Some("47d6e3e6aaaaaaaa".into());
        let mut slot = None;
        let first = Request {
            sha: Some("b1".into()),
            ..Default::default()
        };
        assert_eq!(
            offer_replacement(&held, &mut slot, first).unwrap(),
            "47d6e3e6aaaaaaaa"
        );
        assert_eq!(slot.as_ref().unwrap().sha.as_deref(), Some("b1"));
        // While the replacement builds, a newer one takes its place in the slot.
        held.phase = "building".into();
        held.replacing = true;
        let newer = Request {
            sha: Some("b2".into()),
            ..Default::default()
        };
        offer_replacement(&held, &mut slot, newer).unwrap();
        assert_eq!(slot.as_ref().unwrap().sha.as_deref(), Some("b2"));
        // A check-only request is not a replacement and leaves the slot as it was.
        let check = Request {
            check_only: true,
            ..Default::default()
        };
        assert!(offer_replacement(&held, &mut slot, check).is_err());
        assert_eq!(slot.unwrap().sha.as_deref(), Some("b2"));
    }

    #[test]
    fn a_request_while_building_is_still_refused() {
        for phase in ["fetching", "building", "testing", "taking over"] {
            let s = Status {
                phase: phase.into(),
                ..Default::default()
            };
            let mut slot = None;
            let why = offer_replacement(&s, &mut slot, Request::default()).unwrap_err();
            assert_eq!(why, "an update is already in progress", "{phase}");
            assert!(slot.is_none(), "{phase}");
        }
        // Waiting without a built update held (nothing to replace) is refused as well.
        let mut slot = None;
        assert!(offer_replacement(&waiting(), &mut slot, Request::default()).is_err());
        assert!(slot.is_none());
    }

    fn waiting() -> Status {
        Status {
            phase: "waiting for landing".into(),
            target: Some("47d6e3e6aaaaaaaa".into()),
            wait: Some(Wait {
                batches: vec![WaitBatch {
                    project: "star".into(),
                    id: 142,
                    phase: "verifying".into(),
                    tasks: vec![161, 194, 195],
                    window_min: 20,
                }],
                checks: vec![],
                deadline: "20:53".into(),
                since_ms: 0,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn a_waiting_update_names_the_running_checks_and_what_update_now_drops() {
        let check = "#1291 check (exit-scripts, marmot, 12 min)".to_string();
        assert_eq!(
            wait_text(std::slice::from_ref(&check), &[]),
            format!("waiting for 1 check: {check}")
        );
        assert_eq!(
            wait_text(
                &[check.clone(), check.clone()],
                &["star #3 (verifying)".into()]
            ),
            format!("waiting for 2 checks and 1 batch: {check}, {check}, star #3 (verifying)")
        );
        let mut s = waiting();
        s.wait.as_mut().unwrap().checks = vec![check.clone()];
        let text = wait_view(&s, true).0;
        assert!(
            text.contains(&check) && text.contains("or at 20:53 at the latest"),
            "{text}"
        );
        let confirm = button_for(&s, true).1;
        assert!(
            confirm.contains(&check) && confirm.contains("star #142"),
            "{confirm}"
        );
        let line = status_line(&s, 0).unwrap();
        assert!(
            line.contains("1 check(s) and 1 batch(es)") && line.contains(&check),
            "{line}"
        );
        // Only a check: nothing to say about batches, and Update now still names it.
        s.wait.as_mut().unwrap().batches.clear();
        assert!(button_for(&s, true).1.contains(&check));
    }

    fn brow(phase: &str, round: u64, at: u64) -> mason_store::BatchRow {
        mason_store::BatchRow {
            id: 1,
            project: "p".into(),
            at,
            finished_at: None,
            phase: phase.into(),
            tasks: "1".into(),
            landed: String::new(),
            parked: String::new(),
            note: String::new(),
            head: String::new(),
            round,
            base_tip: String::new(),
        }
    }

    #[test]
    fn a_takeover_waits_only_for_a_batch_a_restart_would_lose_work_of() {
        let busy = vec!["p".to_string()];
        let w = |b: &mason_store::BatchRow| takeover_waits_for(b, &busy, 100);
        // Reopened by the new daemon: not waited for.
        assert!(!w(&brow("forming", 0, 50)));
        assert!(!w(&brow("merged", 1, 50)));
        assert!(!w(&brow("verifying", 1, 50)));
        // Lost by a restart: waited for.
        assert!(w(&brow("promoting", 1, 50)));
        assert!(w(&brow("verifying", 2, 50)));
        // A red split is reopened from its recorded round, in any round (#3084).
        assert!(!w(&brow("red", 1, 50)));
        assert!(!w(&brow("red", 3, 50)));
        // One that began after the wait did never extends it.
        assert!(!w(&brow("promoting", 1, 150)));
        // A row a dead daemon left (its project runs nothing) is not waited for.
        assert!(!takeover_waits_for(&brow("promoting", 1, 50), &[], 100));
        // Nor one that is finished.
        let mut f = brow("promoting", 1, 50);
        f.finished_at = Some(60);
        assert!(!w(&f));
    }

    #[test]
    fn a_promoting_batch_gets_a_bounded_grace_then_is_abandoned() {
        let t0 = Instant::now();
        let g = Duration::from_secs(600);
        let mut at = None;
        // Nothing promoting: no grace, and nothing is remembered.
        assert_eq!(grace_step(&mut at, t0, g, false), Grace::None);
        assert!(at.is_none());
        assert_eq!(grace_step(&mut at, t0, g, true), Grace::Waiting(g));
        let mid = t0 + Duration::from_secs(200);
        assert_eq!(
            grace_step(&mut at, mid, g, true),
            Grace::Waiting(Duration::from_secs(400))
        );
        // The batch finished within the grace: take over.
        assert_eq!(grace_step(&mut at, mid, g, false), Grace::None);
        let end = t0 + g;
        assert_eq!(grace_step(&mut at, end, g, true), Grace::Over);
        // A zero grace is no grace.
        let mut z = None;
        assert_eq!(grace_step(&mut z, t0, Duration::ZERO, true), Grace::Over);
    }

    #[test]
    fn a_waiting_update_says_so_offers_update_now_and_confirms() {
        let s = waiting();
        let (text, live) = daemon_banner(&check(true), "a", &s);
        assert_eq!(
            text,
            "masond 47d6e3e6 is built and tested, and will take over when 1 landing batch finishes (star #142, verifying), or at 20:53 at the latest."
        );
        assert!(live);
        let (button, confirm) = button_for(&s, true);
        assert_eq!(button, "Update now");
        for part in ["star #142", "tasks #161, #194, #195", "20 min", "abandoned"] {
            assert!(confirm.contains(part), "{part}: {confirm}");
        }
        // Every other phase keeps its button and asks nothing.
        let idle = Status {
            phase: "idle".into(),
            ..Default::default()
        };
        assert_eq!(
            button_for(&idle, true),
            ("Update masond".into(), String::new())
        );
        assert_eq!(button_for(&idle, false), (String::new(), String::new()));
        let (text, _, _) = wait_view(&idle, true);
        assert!(text.is_empty());
    }

    #[test]
    fn a_monitor_build_is_complete_or_absent_and_gets_its_commit() {
        let (_d, rt, mut cfg, s) = source();
        let kind = monitor_kind("swift").unwrap();
        cfg.monitor_swift_build =
            Some("mkdir \"$MASON_MONITOR_OUT/MASON.app\" && echo \"$MASON_BUILD_SHA\" > \"$MASON_MONITOR_OUT/MASON.app/stamp\"".into());
        let app = build_monitor(&cfg, &rt, kind, &s[0]).unwrap();
        assert!(app.ends_with("MASON.app"));
        assert_eq!(
            std::fs::read_to_string(app.join("stamp")).unwrap().trim(),
            s[0]
        );
        assert!(!rt
            .root
            .join("src")
            .join(format!("monitor-swift-{}", s[0]))
            .exists());
        // A finished build is not repeated.
        cfg.monitor_swift_build = Some("exit 1".into());
        assert_eq!(build_monitor(&cfg, &rt, kind, &s[0]).unwrap(), app);
        // A failing build, or one that makes nothing, leaves nothing that looks complete.
        let e = build_monitor(&cfg, &rt, kind, &s[1]).unwrap_err();
        assert!(e.contains("failed"), "{e}");
        cfg.monitor_swift_build = Some("true".into());
        let e = build_monitor(&cfg, &rt, kind, &s[1]).unwrap_err();
        assert!(e.contains("did not produce"), "{e}");
        assert!(!rt.monitors().join(format!("swift-{}", s[1])).exists());
    }

    #[test]
    fn old_monitor_builds_are_removed_but_the_one_before_stays() {
        let (_d, rt, mut cfg, s) = source();
        let kind = monitor_kind("swift").unwrap();
        cfg.monitor_swift_build = Some("mkdir \"$MASON_MONITOR_OUT/MASON.app\"".into());
        for sha in &s[..3] {
            build_monitor(&cfg, &rt, kind, sha).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let there = |sha: &str| rt.monitors().join(format!("swift-{sha}")).exists();
        assert!(!there(&s[0]) && there(&s[1]) && there(&s[2]));
    }

    #[test]
    fn a_build_exiting_75_is_a_try_later_failure_and_others_are_not() {
        let (_d, rt, mut cfg, s) = source();
        cfg.build = "echo host away >&2; exit 75".into();
        let e = build(&cfg, &rt, &s[0]).unwrap_err();
        assert!(is_try_later(&e), "{e}");
        cfg.build = "exit 3".into();
        let e = build(&cfg, &rt, &s[0]).unwrap_err();
        assert!(!is_try_later(&e), "{e}");
    }

    #[test]
    fn a_build_lands_in_its_own_directory_and_is_complete_or_absent() {
        let (_d, rt, mut cfg, s) = source();
        cfg.build = "mkdir -p target/release && cp a target/release/masond && cp a target/release/step-host && cp a target/release/mason-mcp".into();
        build(&cfg, &rt, &s[0]).unwrap();
        assert!(rt.is_ready(&s[0]) && rt.masond(&s[0]).is_file());
        assert_eq!(
            std::fs::read_to_string(rt.dir(&s[0]).join("SHA")).unwrap(),
            s[0]
        );
        assert!(
            !rt.root.join("src").join(&s[0]).exists(),
            "the scratch copy is gone"
        );
        // A failing build leaves nothing that looks complete.
        cfg.build = "echo broken >&2; exit 3".into();
        let e = build(&cfg, &rt, &s[1]).unwrap_err();
        assert!(e.contains("broken"), "{e}");
        assert!(!rt.is_ready(&s[1]) && !rt.dir(&s[1]).exists());
        // A build that does not produce the daemon is refused.
        cfg.build = "mkdir -p target/release && cp a target/release/step-host".into();
        assert!(build(&cfg, &rt, &s[2])
            .unwrap_err()
            .contains("did not produce"));
        // Building what is built is a no-op.
        cfg.build = "exit 1".into();
        build(&cfg, &rt, &s[0]).unwrap();
    }

    #[test]
    fn a_self_update_build_runs_cargo_with_a_capped_job_count() {
        let (_d, rt, mut cfg, s) = source();
        let seen = rt.root.join("jobs-seen");
        cfg.build = format!(
            "echo \"$CARGO_BUILD_JOBS\" > '{}' && mkdir -p target/release && cp a target/release/masond && cp a target/release/step-host && cp a target/release/mason-mcp",
            seen.display()
        );
        build(&cfg, &rt, &s[0]).unwrap();
        let cpus = std::thread::available_parallelism().map_or(8, |n| n.get());
        let want = update_build_jobs(
            cpus,
            std::env::var("MASON_UPDATE_BUILD_JOBS").ok().as_deref(),
        );
        assert_eq!(
            std::fs::read_to_string(&seen).unwrap().trim(),
            want.to_string()
        );
    }

    #[test]
    fn the_update_build_job_count_is_an_eighth_of_the_machine_or_the_override() {
        assert_eq!(update_build_jobs(36, None), 4);
        assert_eq!(update_build_jobs(8, None), 2);
        assert_eq!(update_build_jobs(2, None), 2);
        assert_eq!(update_build_jobs(36, Some("6")), 6);
        assert_eq!(update_build_jobs(36, Some("0")), 4, "0 is no override");
        assert_eq!(update_build_jobs(36, Some("lots")), 4);
    }
    fn gap(last: Option<u64>, now: u64, urgent: bool, steps: usize, quiet: bool) -> Gap {
        gap_decision(&GapInput {
            last_update_ms: last,
            now_ms: now,
            min_gap_s: 7200,
            urgent,
            steps_running: steps,
            quiet,
            floor_s: 900,
            ..Default::default()
        })
    }

    fn floor_in(urgent: bool, steps: usize, failed: bool, since_s: u64) -> Gap {
        let last = 50_000_000u64;
        gap_decision(&GapInput {
            last_update_ms: Some(last),
            now_ms: last + since_s * 1000,
            min_gap_s: 10800,
            floor_s: 900,
            urgent,
            steps_running: steps,
            last_failed: failed,
            ..Default::default()
        })
    }

    #[test]
    fn the_five_recorded_pairs_now_take_over_once() {
        // 2026-12-09/10 pairs, minutes of the day; the second build lands 2-3 minutes after.
        let pairs = [
            (514u64, 516u64),
            (617, 619),
            (232, 234),
            (284, 287),
            (1057, 1060),
        ];
        for (a, b) in pairs {
            for urgent in [true, false] {
                let g = gap_decision(&GapInput {
                    last_update_ms: Some(a * 60_000),
                    now_ms: b * 60_000,
                    min_gap_s: 10800,
                    floor_s: 900,
                    urgent_min_gap_s: Some(7200),
                    urgent,
                    steps_running: if urgent { 4 } else { 0 },
                    ..Default::default()
                });
                assert!(matches!(g, Gap::Wait { .. }), "{a}/{b} urgent={urgent}");
            }
        }
    }

    #[test]
    fn an_urgent_update_inside_the_floor_waits() {
        assert_eq!(
            floor_in(true, 3, false, 180),
            Gap::Wait {
                next_ms: 50_000_000 + 900_000
            }
        );
        assert_eq!(floor_in(true, 3, false, 900), Gap::Take("urgent"));
    }

    #[test]
    fn an_idle_update_inside_the_floor_waits() {
        assert!(matches!(floor_in(false, 0, false, 120), Gap::Wait { .. }));
        assert_eq!(
            floor_in(false, 0, false, 901),
            Gap::Take("no step is running")
        );
    }

    #[test]
    fn a_failed_previous_takeover_does_not_hold_the_next() {
        assert_eq!(floor_in(true, 3, true, 60), Gap::Take("urgent"));
        assert_eq!(
            floor_in(false, 0, true, 60),
            Gap::Take("no step is running")
        );
    }

    #[test]
    fn an_urgent_gap_replaces_the_floor_for_urgent_updates() {
        let g = |urgent_gap| {
            gap_decision(&GapInput {
                last_update_ms: Some(1_000_000),
                now_ms: 1_000_000 + 1_200_000,
                min_gap_s: 10800,
                floor_s: 900,
                urgent: true,
                urgent_min_gap_s: urgent_gap,
                ..Default::default()
            })
        };
        assert!(matches!(g(Some(7200)), Gap::Wait { .. }));
        assert_eq!(g(Some(0)), Gap::Take("urgent"));
        assert_eq!(g(None), Gap::Take("urgent"));
    }

    #[test]
    fn two_commits_ten_minutes_apart_give_one_update() {
        let h = 3_600_000u64;
        let last = 10 * h;
        // The first update was just taken; the next commit arrives 10 minutes later.
        assert_eq!(
            gap(Some(last), last + 600_000, false, 3, false),
            Gap::Wait {
                next_ms: last + 2 * h
            }
        );
        // Still waiting at 20 minutes, busy, and the window is the same one.
        assert_eq!(
            gap(Some(last), last + 1_200_000, false, 3, true),
            Gap::Wait {
                next_ms: last + 2 * h
            }
        );
    }

    #[test]
    fn the_gap_ends_urgent_idle_and_quiet_updates_go() {
        let h = 3_600_000u64;
        let last = 10 * h;
        assert_eq!(
            gap(Some(last), last + 1_200_000, true, 3, false),
            Gap::Take("urgent")
        );
        assert!(matches!(
            gap(Some(last), last + 1_200_000, false, 0, false),
            Gap::Take(_)
        ));
        assert!(matches!(gap(None, last, false, 3, false), Gap::Take(_)));
        assert!(matches!(
            gap(Some(last), last + 2 * h, false, 3, false),
            Gap::Take(_)
        ));
        // A quiet moment counts only from half the gap.
        assert!(matches!(
            gap(Some(last), last + h / 2, false, 3, true),
            Gap::Wait { .. }
        ));
        assert!(matches!(
            gap(Some(last), last + h, false, 3, true),
            Gap::Take("a quiet moment")
        ));
        assert!(matches!(
            gap(Some(last), last + h, false, 3, false),
            Gap::Wait { .. }
        ));
    }

    #[test]
    fn min_gap_defaults_to_two_hours_and_reads_from_update_toml() {
        let c = UpdateCfg::parse("repo = \"x\"\n").unwrap();
        assert_eq!(c.min_gap_s, 7200);
        let c = UpdateCfg::parse("repo = \"x\"\nmin_gap_s = 0\n").unwrap();
        assert_eq!(c.min_gap_s, 0);
    }

    #[test]
    fn the_build_asks_the_broker_for_compile() {
        let dir = tempfile::tempdir().unwrap();
        let b = crate::sched::broker_with_waiting(dir.path(), 0);
        let seen = with_compile_lease(
            &b,
            "self-update build",
            false,
            Duration::from_secs(1800),
            &|| Duration::ZERO,
            &|| {},
            &|| false,
            || b.compile_holders(),
        )
        .unwrap();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!(seen[0].label.contains("self-update build"), "{seen:?}");
        assert!(
            !seen[0].interactive,
            "it ranks as pipeline work, not a person's"
        );
        assert!(b.compile_holders().is_empty(), "the slot is given back");
    }

    #[test]
    fn a_build_that_turns_up_while_the_request_waits_ends_the_wait_without_running_f() {
        let dir = tempfile::tempdir().unwrap();
        // Capacity 1, held by a task for the whole test.
        let b = crate::sched::broker_with_waiting(dir.path(), 1);
        assert_eq!(b.compile_holders().len(), 1);
        let polls = std::cell::Cell::new(0);
        let ran = std::cell::Cell::new(false);
        let r = with_compile_lease(
            &b,
            "self-update build",
            true,
            Duration::from_secs(1800),
            &|| Duration::ZERO,
            &|| {},
            // True from the third look on: it turned up while the request waited.
            &|| {
                polls.set(polls.get() + 1);
                polls.get() >= 3
            },
            || ran.set(true),
        );
        assert!(r.is_none());
        assert!(!ran.get(), "f never ran");
        assert!(polls.get() >= 3, "it was looked at on each poll");
        // The request is closed: the other holder alone has the slot, and nothing waits behind it.
        let holders = b.compile_holders();
        assert_eq!(holders.len(), 1, "{holders:?}");
        assert!(
            !holders[0].label.contains("self-update build"),
            "{holders:?}"
        );
        // Done at the start: nothing is asked for at all.
        let r = with_compile_lease(
            &b,
            "self-update build",
            true,
            Duration::from_secs(1800),
            &|| Duration::ZERO,
            &|| {},
            &|| true,
            || ran.set(true),
        );
        assert!(r.is_none() && !ran.get());
    }

    #[test]
    fn an_update_goes_ahead_at_once_for_the_owner_and_after_the_wait_for_an_automatic_one() {
        let max = Duration::from_secs(1800);
        assert!(update_promoted(true, Duration::ZERO, max));
        // A fake clock: fixed readings.
        assert!(!update_promoted(false, Duration::ZERO, max));
        assert!(!update_promoted(false, Duration::from_secs(1799), max));
        assert!(update_promoted(false, Duration::from_secs(1800), max));
    }

    #[test]
    fn a_build_directory_of_any_name_is_not_a_packaged_install() {
        let t = tempfile::tempdir().unwrap();
        let exe = |dir: &str| {
            let d = t.path().join(dir);
            std::fs::create_dir_all(&d).unwrap();
            d.join("masond")
        };
        let (own, named) = (exe("src/target/debug"), exe("cache/mason-b1/debug/deps"));
        let installed = exe("data/runtimes/1.2.3");
        std::fs::write(t.path().join("src/Cargo.toml"), "").unwrap();
        std::fs::write(t.path().join("cache/mason-b1/.rustc_info.json"), "{}").unwrap();
        assert!(in_build_dir(&own));
        assert!(in_build_dir(&named), "a --target-dir of another name");
        assert!(!in_build_dir(&installed));
    }

    #[test]
    fn an_http_release_api_does_not_load() {
        let base = "repo = \"/x\"\n";
        let e = UpdateCfg::parse(&format!("{base}release_api = \"http://x/api\"\n")).unwrap_err();
        assert!(e.contains("https"), "{e}");
        assert!(UpdateCfg::parse(&format!("{base}release_api = \"https://x/api\"\n")).is_ok());
    }

    #[test]
    fn update_wait_max_defaults_to_half_an_hour_and_reads_from_update_toml() {
        let base = "repo = \"/x\"\n";
        let c = UpdateCfg::parse(base).unwrap();
        assert_eq!(c.update_wait_max_s, 1800);
        let c = UpdateCfg::parse(&format!("{base}update_wait_max_s = 60\n")).unwrap();
        assert_eq!(c.update_wait_max_s, 60);
    }

    #[test]
    fn an_urgent_marker_in_a_commit_message_is_not_found() {
        // #2417: no commit message makes an update urgent; an automatic update
        // inside the floor waits whatever its range says.
        assert_eq!(
            floor_in(false, 3, false, 900),
            floor_in(false, 3, false, 900)
        );
        assert!(matches!(floor_in(false, 3, false, 900), Gap::Wait { .. }));
        assert!(matches!(floor_in(false, 3, true, 60), Gap::Wait { .. }));
    }

    // The executable fixture uses /bin/sh, /dev/zero and Unix mode bits.
    #[cfg(unix)]
    #[test]
    #[cfg(unix)]
    fn a_selftest_with_huge_output_fails_with_its_first_lines() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let rt = Runtimes::new(d.path());
        std::fs::create_dir_all(rt.dir("abc")).unwrap();
        let bin = rt.masond("abc");
        std::fs::write(
            &bin,
            "#!/bin/sh\necho 'first line says why' >&2\nhead -c 10000000 /dev/zero | tr '\\0' 'x' >&2\necho >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let db = d.path().join("copy.db");
        // The limit is only a hang guard: the assertion is on the text.
        let err = selftest(&rt, "abc", &db, d.path(), Duration::from_secs(120)).unwrap_err();
        assert!(err.starts_with("the self-test failed"), "{err:.200}");
        assert!(err.contains("first line says why"));
        assert!(err.contains("copy.selftest-output.txt"));
        assert!(err.len() < 400_000, "{}", err.len());
        assert!(d.path().join("copy.selftest-output.txt").exists());
    }
}
