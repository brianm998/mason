// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason node doctor` and the node's start-up probe (`docs/multi-machine-nodes-plan.md`,
//! §3.14). A node runs as its own macOS user from a LaunchDaemon, with nobody logged in, so it
//! can never answer a privacy prompt: macOS denies the request, and the process gets `EPERM` or,
//! at worst, blocks. So the node checks, in words, everything it depends on: that it is signed
//! by a team (an ad-hoc signature changes with every build and drops every grant); that every
//! path it will write is writable, within a deadline so that a stalled disk or a denial reports
//! instead of hanging; that a configured volume is mounted; that its listener is up; and that its
//! toolchains run. A failure that stops it doing a job turns into `accepting = false` with a
//! `why_not` the owner can act on.
//!
//! What is checked is data (`Inputs`), judged by a pure function (`evaluate`), so the table of
//! failures is a table test; `gather` is the part that touches the machine.

use crate::node_run::job_path;
use mason_step_host::host::{check_sock_path, MAX_SOCK_PATH};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

/// How long one path or one tool may take before it is reported as stalled.
pub const DEADLINE: Duration = Duration::from_secs(10);

/// What the node's own executable is signed with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signature {
    /// Anchored to a team: the grants hold across updates. The team id, if the system said it.
    Team(Option<String>),
    /// Ad hoc: its requirement is the hash of this build, which changes with every build.
    AdHoc,
    /// Not signed at all.
    Unsigned,
    /// `codesign` said something that is not understood, or did not answer.
    Unknown(String),
    /// Not looked at: not macOS, or the owner said a development node may be unsigned.
    Unchecked,
}

/// What came of writing, reading and deleting a probe file in a directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathState {
    Ok,
    /// `EPERM`/`EACCES`: macOS (or the file's owner) said no.
    Denied,
    /// Did not answer within the deadline.
    Stalled,
    /// Under `/Volumes/<name>`, and `<name>` is not mounted.
    NotMounted(String),
    Other(String),
}

/// What mDNS did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mdns {
    Advertising,
    /// Registration failed: why.
    Failed(String),
    /// Not asked to (tests, or no listener).
    Off,
}

/// Everything the checks look at.
#[derive(Clone, Debug)]
pub struct Inputs {
    pub signature: Signature,
    pub paths: Vec<(PathBuf, PathState)>,
    /// The socket of a job's step host under the data directory (all are as long).
    pub host_socket: PathBuf,
    pub listener_bound: bool,
    pub mdns: Mdns,
    /// `(tool, Ok(what it printed) | Err(why it did not run))`, for `cargo`, `xcode-select` and
    /// `java`.
    pub tools: Vec<(String, Result<String, String>)>,
    /// Whether `com.apple.testmanagerd.control` can be looked up from this process: `None` when
    /// not asked (not macOS, or a test).
    pub xctest: Option<bool>,
    /// Each `needs` entry a paired coordinator asked about, with whether a job here has it.
    pub needs: Vec<(String, bool)>,
    /// The node user's signing keychains; `None` when not asked (not macOS, or a test).
    pub signing: Option<Signing>,
}

/// One keychain of the node user's search list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keychain {
    pub path: PathBuf,
    pub locked: bool,
}

/// What the node user can sign with (`security`), as of the last look.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Signing {
    /// The node user's login name, for the unlock command.
    pub user: String,
    /// This machine's name and when it last started (`HH:MM`), for the words around it.
    pub host: String,
    pub boot: String,
    /// The search list without the System keychains.
    pub keychains: Vec<Keychain>,
    /// Valid code-signing identities (`security find-identity -v -p codesigning`).
    pub identities: u32,
    /// Where the node runs: `daemon` (a LaunchDaemon, in the system session), `login` (the user's
    /// own session) or empty (an older node, which is taken to be `login`).
    pub session: String,
    /// The password file the node unlocks its keychain from (never its content).
    pub pass_file: String,
    /// What came of it: empty (not looked at), `ready`, `missing`, `refused: <why>` or
    /// `failed: <why>` (the password did not unlock it).
    pub pass: String,
    /// When the machine last started and when this node first saw a keychain locked (Unix s; 0 =
    /// not known).
    pub boot_secs: u64,
    pub locked_since: u64,
}

/// The advice for a locked keychain: what the owner does on the node. The sudo line only for a
/// node that runs in the user's login session, whose unlock reaches it.
pub fn unlock_advice(sg: &Signing, path: &Path) -> String {
    if sg.session != "daemon" {
        return unlock_command(&sg.user, path);
    }
    let file = if sg.pass_file.is_empty() {
        "~/.config/mason/signing-keychain.pass"
    } else {
        &sg.pass_file
    };
    let who = if sg.user.is_empty() {
        "the node user"
    } else {
        &sg.user
    };
    match sg.pass.as_str() {
        p if p.starts_with("refused") => format!(
            "fix {file}: {p}; it must be mode 0600 and owned by {who}; the node then unlocks the keychain itself"
        ),
        p if p.starts_with("failed") => format!(
            "{file} does not hold this keychain's password ({p}); put the right one there (mode 0600, owned by {who})"
        ),
        _ => format!(
            "create {file} holding the keychain's password (mode 0600, owned by {who}); the node then unlocks the keychain itself"
        ),
    }
}

/// `HH:MM` local time of a Unix time (`HH:MM UTC` on a UTC machine).
pub(crate) fn hhmm(secs: u64) -> String {
    hhmm_tz(
        secs,
        crate::localtime::offset_min_at(secs.saturating_mul(1000)),
    )
}

fn hhmm_tz(secs: u64, tz_min: i32) -> String {
    mason_core::local_time::hm(secs.saturating_mul(1000), tz_min)
}

/// The command that unlocks `path` for `user`, to run on the node as an administrator.
pub fn unlock_command(user: &str, path: &Path) -> String {
    if user.is_empty() {
        format!("security unlock-keychain {}", path.display())
    } else {
        format!(
            "sudo -u {user} -H security unlock-keychain {}",
            path.display()
        )
    }
}

impl Signing {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "user": self.user, "host": self.host, "boot": self.boot,
            "keychains": self.keychains.iter().map(|k| serde_json::json!({
                "path": k.path.display().to_string(), "locked": k.locked,
            })).collect::<Vec<_>>(),
            "identities": self.identities,
            "session": self.session, "pass_file": self.pass_file, "pass": self.pass,
            "boot_secs": self.boot_secs, "locked_since": self.locked_since,
            "unlock": self.unlock(),
        })
    }

    /// Read what [`Signing::to_json`] wrote (a node's status); `None` when it reports none.
    pub fn from_json(v: &serde_json::Value) -> Option<Signing> {
        let ks = v["keychains"].as_array()?;
        Some(Signing {
            user: v["user"].as_str().unwrap_or_default().into(),
            host: v["host"].as_str().unwrap_or_default().into(),
            boot: v["boot"].as_str().unwrap_or_default().into(),
            keychains: ks
                .iter()
                .filter_map(|k| {
                    Some(Keychain {
                        path: PathBuf::from(k["path"].as_str()?),
                        locked: k["locked"].as_bool().unwrap_or(false),
                    })
                })
                .collect(),
            identities: v["identities"].as_u64().unwrap_or(0) as u32,
            session: v["session"].as_str().unwrap_or_default().into(),
            pass_file: v["pass_file"].as_str().unwrap_or_default().into(),
            pass: v["pass"].as_str().unwrap_or_default().into(),
            boot_secs: v["boot_secs"].as_u64().unwrap_or(0),
            locked_since: v["locked_since"].as_u64().unwrap_or(0),
        })
    }

    /// The first locked keychain's unlock command, if any is locked.
    pub fn unlock(&self) -> Option<String> {
        self.keychains
            .iter()
            .find(|k| k.locked)
            .map(|k| unlock_advice(self, &k.path))
    }
}

/// One line of the report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    /// What was found, or what to do.
    pub detail: String,
    /// A failure of this check stops the node taking work.
    pub blocks: bool,
}

impl Check {
    /// The command the owner should run for this check, when it has one (a locked keychain):
    /// what follows the marker in its detail.
    pub fn command(&self) -> Option<&str> {
        if self.ok || self.name != "signing keychain" {
            return None;
        }
        self.detail
            .split_once(UNLOCK_MARK)
            .map(|(_, c)| c.trim())
            .filter(|c| !c.is_empty())
    }
}

/// What comes just before the unlock command in a locked keychain's detail.
const UNLOCK_MARK: &str = "do this on the node: ";

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub at_ms: u64,
    pub checks: Vec<Check>,
}

impl Report {
    /// Why the node cannot take work: the first failed check that blocks, in words.
    pub fn problem(&self) -> Option<String> {
        self.checks
            .iter()
            .find(|c| !c.ok && c.blocks)
            .map(|c| c.detail.clone())
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "at_ms": self.at_ms,
            "ok": self.checks.iter().all(|c| c.ok || !c.blocks),
            "checks": self.checks.iter().map(|c| serde_json::json!({
                "name": c.name, "ok": c.ok, "detail": c.detail, "blocks": c.blocks,
                "command": c.command().unwrap_or_default(),
            })).collect::<Vec<_>>(),
        })
    }
}

/// The volume a path is on, when it is under `/Volumes`: `/Volumes/sp/x` is `sp`.
pub fn volume_of(path: &Path) -> Option<String> {
    let mut c = path.components();
    if !matches!(c.next(), Some(std::path::Component::RootDir)) {
        return None;
    }
    match (c.next(), c.next()) {
        (Some(std::path::Component::Normal(v)), Some(std::path::Component::Normal(n)))
            if v == "Volumes" =>
        {
            Some(n.to_string_lossy().into_owned())
        }
        _ => None,
    }
}

/// The checks, judged. Pure.
pub fn evaluate(i: &Inputs, at_ms: u64) -> Report {
    let mut checks = vec![];
    let mut add = |name: &str, ok: bool, blocks: bool, detail: String| {
        checks.push(Check {
            name: name.to_string(),
            ok,
            detail,
            blocks,
        })
    };

    match &i.signature {
        Signature::Team(t) => add(
            "signature",
            true,
            true,
            format!(
                "signed by team {}: privacy grants hold across updates",
                t.as_deref().unwrap_or("(not named)")
            ),
        ),
        Signature::AdHoc => add(
            "signature",
            false,
            true,
            "masond is signed ad hoc; privacy grants will not hold: install the runtime from the coordinator (`mason node export-runtime`)".into(),
        ),
        Signature::Unsigned => add(
            "signature",
            false,
            true,
            "masond is not signed; macOS will not keep any privacy grant for it: install the runtime from the coordinator (`mason node export-runtime`)".into(),
        ),
        Signature::Unknown(why) => add(
            "signature",
            false,
            true,
            format!("could not read masond's signature: {why}"),
        ),
        Signature::Unchecked => add("signature", true, false, "not checked".into()),
    }

    for (path, st) in &i.paths {
        let shown = path.display();
        let vol = volume_of(path);
        let (ok, detail) = match st {
            PathState::Ok => (true, format!("{shown} is writable")),
            PathState::Denied => (
                false,
                match &vol {
                    Some(v) => format!(
                        "macOS denied access to /Volumes/{v}: give MASON Daemon.app Full Disk Access (System Settings → Privacy & Security → Full Disk Access)"
                    ),
                    None => format!(
                        "access to {shown} was denied: it must be owned and writable by the node's user; if macOS is guarding it, give MASON Daemon.app Full Disk Access"
                    ),
                },
            ),
            PathState::Stalled => (
                false,
                format!(
                    "{shown} did not answer within {} s (a stalled or asleep disk?); keep the node's data on the internal disk",
                    DEADLINE.as_secs()
                ),
            ),
            PathState::NotMounted(v) => (
                false,
                format!(
                    "/Volumes/{v} is not mounted; see AutomountDisksWithoutUserLogin in docs/nodes.md"
                ),
            ),
            PathState::Other(e) => (false, format!("{shown}: {e}")),
        };
        add("path", ok, true, detail);
    }

    let len = i.host_socket.as_os_str().len();
    let fits = check_sock_path(&i.host_socket);
    add(
        "socket path",
        fits.is_ok(),
        true,
        match fits {
            Ok(()) => format!("step host sockets fit ({len} of {MAX_SOCK_PATH} characters)"),
            Err(e) => format!("no job can start: {e}"),
        },
    );

    add(
        "listener",
        i.listener_bound,
        true,
        if i.listener_bound {
            "the node listener is bound".into()
        } else {
            "the node listener is not bound".into()
        },
    );
    match &i.mdns {
        Mdns::Advertising => add("mdns", true, false, advertising_message()),
        Mdns::Off => add("mdns", true, false, "not advertising (switched off)".into()),
        // A node can still be reached by address (`[nodes] static`), so this does not stop it.
        Mdns::Failed(e) => add(
            "mdns",
            false,
            false,
            format!("mDNS is not advertising ({e}): a coordinator must be given this node's address (`mason node add --host`)"),
        ),
    }

    for (tool, r) in &i.tools {
        // A node with no Rust cannot do the job it is for; Xcode and Java matter only to the
        // projects that use them, and the coordinator already sends those only to a node that has
        // them, so they are reported and do not stop the node.
        let blocks = tool == "cargo";
        if tool == "rust-targets" {
            // What a build for the coordinator needs of this node (#1953): the coordinator's
            // architecture as a target. Reported, never blocking: a node without it is only not
            // chosen for builds.
            let have: Vec<&str> = r
                .as_deref()
                .map(|o| o.split_whitespace().collect())
                .unwrap_or_default();
            let want = match crate::node_runtime::host_arch() {
                "arm64" => "x86_64-apple-darwin",
                _ => "aarch64-apple-darwin",
            };
            let ok = have.contains(&want);
            add(
                tool,
                ok,
                false,
                if ok {
                    format!("rust targets: {}; it can build MASON for a coordinator of the other architecture", have.join(" "))
                } else {
                    format!("no rustup target {want}: this node is not chosen to build MASON for a coordinator of the other architecture (`rustup target add {want}` as this user)")
                },
            );
            continue;
        }
        match r {
            Ok(out) => add(
                tool,
                true,
                blocks,
                format!("{tool}: {}", out.lines().next().unwrap_or("").trim()),
            ),
            Err(why) => add(
                tool,
                false,
                blocks,
                format!(
                    "`{tool}` does not run as this user: {why}{}",
                    if tool == "xcode-select" {
                        " (a new user may need `sudo xcodebuild -license accept` and `sudo xcodebuild -runFirstLaunch`)"
                    } else if tool == "cargo" && why.contains(NO_TOOLCHAIN) {
                        " (rustup has no default toolchain: run `rustup default <version>` as this user, for example `rustup default 1.96.0`)"
                    } else {
                        ""
                    }
                ),
            ),
        }
    }
    match i.xctest {
        Some(true) => add(
            "xctest",
            true,
            false,
            "testmanagerd is reachable: `xcodebuild test` can run".into(),
        ),
        // Only a run that tests needs it (a build does not), so this does not stop the node: the
        // coordinator keeps `xcodebuild test` runs away from it (`nodes::covers_run`).
        Some(false) => add(
            "xctest",
            false,
            false,
            "testmanagerd is not reachable from this node's launchd domain, so `xcodebuild test` fails at once (\"Connection init failed at lookup with error 3\"): it is a per-login-session service (LimitLoadToSessionType Aqua), and this user has no GUI session. Builds still work; test runs stay on the coordinator until the node user is logged in at the console".into(),
        ),
        None => {}
    }
    // A suite that needs what is missing here is kept away; the node takes the others.
    for (need, ok) in &i.needs {
        let what = match need.strip_prefix(mason_testing::NEED_ENV) {
            Some(v) => format!("the variable {v} set in the node daemon's environment"),
            None => format!("`{need}` on the PATH a job gets"),
        };
        let detail = if *ok {
            format!("need {need}: {what}")
        } else {
            format!(
                "missing need {need}: a suite that needs {what} is not sent to this node (docs/nodes.md)"
            )
        };
        add("need", *ok, false, detail);
    }
    if let Some(sg) = &i.signing {
        if sg.keychains.is_empty() {
            add(
                "signing keychain",
                true,
                false,
                "no signing keychain".into(),
            );
        }
        for k in &sg.keychains {
            let p = k.path.display();
            if k.locked {
                add(
                    "signing keychain",
                    false,
                    false,
                    format!(
                        "{p} is locked{} ({} last started at {}): {UNLOCK_MARK}{}",
                        if sg.locked_since > 0 {
                            format!(" since {}", hhmm(sg.locked_since))
                        } else {
                            String::new()
                        },
                        sg.host,
                        sg.boot,
                        unlock_advice(sg, &k.path)
                    ),
                );
            } else {
                add(
                    "signing keychain",
                    true,
                    false,
                    format!(
                        "{p} is unlocked ({} valid code-signing identit{})",
                        sg.identities,
                        if sg.identities == 1 { "y" } else { "ies" }
                    ),
                );
            }
        }
    }
    Report { at_ms, checks }
}

// ---- the signing keychains ---------------------------------------------------------------------

/// The keychains `security list-keychains` printed, without the System ones. Pure.
pub fn parse_keychains(out: &str) -> Vec<PathBuf> {
    out.lines()
        .map(|l| l.trim().trim_matches('"'))
        .filter(|l| l.starts_with('/'))
        .filter(|l| !l.starts_with("/Library/Keychains/") && !l.starts_with("/System/"))
        .map(PathBuf::from)
        .collect()
}

/// How many identities `security find-identity -v` found. Pure.
pub fn parse_identities(out: &str) -> u32 {
    out.lines()
        .find_map(|l| {
            let l = l.trim();
            l.strip_suffix(" valid identities found")
                .or_else(|| l.strip_suffix(" valid identity found"))
                .and_then(|n| n.trim().parse().ok())
        })
        .unwrap_or(0)
}

/// Is a keychain locked, going by what `security show-keychain-info` said? Pure.
pub fn is_locked(ok: bool, out: &str) -> bool {
    !ok && out.contains("User interaction is not allowed")
}

/// A program run for [`read_signing`]: whether it succeeded and what it printed.
pub type RunSecurity<'a> = dyn Fn(&str, &[&str]) -> Result<(bool, String), String> + 'a;

/// The keychain password file as found: what the node may use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PassFile {
    Missing,
    /// Why it is not used (wrong mode or owner, unreadable, empty).
    Refused(String),
    /// The password (the first line). Never printed, logged or sent anywhere.
    Ready(String),
}

/// Read the password file at `path` as the process whose effective uid is `uid`: only a regular
/// file of mode 0600 owned by `uid` is used. Never follows a symlink.
#[cfg(unix)]
pub fn read_pass_file(path: &Path, uid: u32) -> PassFile {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let md = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return PassFile::Missing,
        Err(e) => return PassFile::Refused(format!("cannot look at it: {}", e.kind())),
    };
    if !md.file_type().is_file() {
        return PassFile::Refused("not a regular file".into());
    }
    let mode = md.permissions().mode() & 0o777;
    if mode != 0o600 {
        return PassFile::Refused(format!("mode is {mode:04o}, not 0600"));
    }
    if md.uid() != uid {
        return PassFile::Refused(format!("owned by uid {}, not the node user", md.uid()));
    }
    match std::fs::read_to_string(path) {
        Ok(t) => match t.lines().next().map(str::trim_end) {
            Some(l) if !l.is_empty() => PassFile::Ready(l.to_string()),
            _ => PassFile::Refused("empty".into()),
        },
        Err(e) => PassFile::Refused(format!("cannot read it: {}", e.kind())),
    }
}

/// Off Unix there is no mode or owner to check, so the password file is never used.
#[cfg(not(unix))]
pub fn read_pass_file(_path: &Path, _uid: u32) -> PassFile {
    PassFile::Refused("only used on Unix".into())
}

/// What the node knows about unlocking, besides `security`: the password file and its place.
#[derive(Clone, Debug)]
pub struct UnlockInfo {
    pub pass_file: PathBuf,
    pub pass: PassFile,
    /// When the keychain was first seen locked by this node (Unix s; 0 = not locked).
    pub locked_since: u64,
}

/// Look at the node user's keychains through `run` (`security` and friends, which a test fakes).
/// A locked keychain is unlocked here from the password file (`-p` to the `security` child the
/// daemon starts itself, with no shell), then set to no timeout and no lock on sleep, and looked
/// at again.
pub fn read_signing(
    run: &RunSecurity<'_>,
    user: String,
    host: String,
    info: &UnlockInfo,
) -> Option<Signing> {
    let (ok, list) = run("/usr/bin/security", &["list-keychains", "-d", "user"]).ok()?;
    if !ok {
        return None;
    }
    let sec = "/usr/bin/security";
    let mut pass = match &info.pass {
        PassFile::Missing => "missing".to_string(),
        PassFile::Refused(w) => format!("refused: {w}"),
        PassFile::Ready(_) => "ready".to_string(),
    };
    let keychains: Vec<Keychain> = parse_keychains(&list)
        .into_iter()
        .map(|path| {
            let p = path.display().to_string();
            let check =
                || run(sec, &["show-keychain-info", &p]).is_ok_and(|(ok, out)| is_locked(ok, &out));
            let mut locked = check();
            if locked {
                if let PassFile::Ready(pw) = &info.pass {
                    let done = run(sec, &["unlock-keychain", "-p", pw, &p]);
                    // `security` may echo its arguments; never keep more than the verdict.
                    if done.is_ok_and(|(ok, _)| ok) {
                        let _ = run(sec, &["set-keychain-settings", &p]);
                    }
                    locked = check();
                    if locked {
                        pass = "failed: the password did not unlock it".into();
                    }
                }
            }
            Keychain { path, locked }
        })
        .collect();
    let daemon =
        run("/bin/launchctl", &["managername"]).is_ok_and(|(ok, out)| ok && out.trim() == "System");
    let identities = run(
        "/usr/bin/security",
        &["find-identity", "-v", "-p", "codesigning"],
    )
    .map(|(_, out)| parse_identities(&out))
    .unwrap_or(0);
    let boot_secs: u64 = run("/usr/sbin/sysctl", &["-n", "kern.boottime"])
        .ok()
        .and_then(|(_, out)| {
            out.split("sec =")
                .nth(1)?
                .split(',')
                .next()?
                .trim()
                .parse()
                .ok()
        })
        .unwrap_or(0);
    let boot = (boot_secs > 0)
        .then(|| run("/bin/date", &["-r", &boot_secs.to_string(), "+%H:%M"]).ok())
        .flatten()
        .map(|(_, t)| t.trim().to_string())
        .unwrap_or_default();
    let any_locked = keychains.iter().any(|k| k.locked);
    Some(Signing {
        user,
        host,
        boot,
        keychains,
        identities,
        session: if daemon { "daemon" } else { "login" }.into(),
        pass_file: info.pass_file.display().to_string(),
        pass,
        boot_secs,
        locked_since: if any_locked { info.locked_since } else { 0 },
    })
}

/// This process's effective uid.
#[cfg(unix)]
#[allow(unsafe_code)]
pub(crate) fn effective_uid() -> u32 {
    extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: `geteuid` takes no arguments, cannot fail and touches no memory.
    unsafe { geteuid() }
}

/// Off Unix there is no uid; the password file is not read there anyway.
#[cfg(not(unix))]
fn effective_uid() -> u32 {
    0
}

/// The node's signing state now: `MASON_NODE_SIGNING` or `MASON_NODE_SIGNING_FILE` (a test's, in
/// the status's own JSON) if set,
/// else what `security` says on macOS, looked at at most once a minute. `None` where there is
/// nothing to say.
pub fn signing_state() -> Option<Signing> {
    // A file is read each time, so a test can change it while the node runs.
    let said = std::env::var("MASON_NODE_SIGNING_FILE")
        .ok()
        .map(|f| std::fs::read_to_string(f).unwrap_or_default())
        .or_else(|| std::env::var("MASON_NODE_SIGNING").ok());
    if let Some(t) = said {
        let v: serde_json::Value = serde_json::from_str(&t).ok()?;
        return Signing::from_json(&v);
    }
    // A test's own `security` (a program that answers like it); without it, only macOS has one.
    let fake = std::env::var("MASON_NODE_SECURITY_BIN").ok();
    #[cfg(not(target_os = "macos"))]
    fake.as_ref()?;
    static CACHE: std::sync::Mutex<Option<(std::time::Instant, Option<Signing>)>> =
        std::sync::Mutex::new(None);
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if fake.is_none() {
        if let Some((at, v)) = &*g {
            if at.elapsed() < Duration::from_secs(60) {
                return v.clone();
            }
        }
    }
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_default();
    let pass_file = std::env::var_os("MASON_NODE_SIGNING_PASS_FILE")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".config/mason/signing-keychain.pass"))
        })
        .unwrap_or_else(|| PathBuf::from("signing-keychain.pass"));
    let pass = read_pass_file(&pass_file, effective_uid());
    static LOCKED_SINCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let seen = LOCKED_SINCE.load(std::sync::atomic::Ordering::Relaxed);
    let daemon_session = std::env::var("MASON_NODE_SESSION").ok();
    let v = read_signing(
        &|cmd, args| match (&fake, cmd) {
            (Some(bin), "/usr/bin/security") => run_status(bin, args, DEADLINE),
            (Some(_), "/bin/launchctl") if daemon_session.is_some() => Ok((
                true,
                if daemon_session.as_deref() == Some("daemon") {
                    "System"
                } else {
                    "Aqua"
                }
                .into(),
            )),
            _ => run_status(cmd, args, DEADLINE),
        },
        user,
        crate::lan::hostname(),
        &UnlockInfo {
            pass_file,
            pass,
            locked_since: if seen == 0 { now } else { seen },
        },
    );
    let locked_since = v
        .as_ref()
        .filter(|s| s.keychains.iter().any(|k| k.locked))
        .map_or(0, |s| s.locked_since);
    LOCKED_SINCE.store(locked_since, std::sync::atomic::Ordering::Relaxed);
    *g = Some((std::time::Instant::now(), v.clone()));
    v
}

// ---- testmanagerd ------------------------------------------------------------------------------

/// The mach service `xcodebuild test` looks up first; it is what fails with "error 3" when the
/// caller's bootstrap namespace has no such service.
pub const TESTMANAGERD_SERVICE: &str = "com.apple.testmanagerd.control";

/// Can `service` be looked up in this process's bootstrap namespace? A LaunchDaemon that runs as
/// a user, with nobody logged in, has only the system domain, and a per-session agent such as
/// testmanagerd is not in it. `None` where there is no bootstrap namespace to ask.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn service_reachable(service: &str) -> Option<bool> {
    use std::ffi::CString;
    use std::os::raw::{c_char, c_int};
    extern "C" {
        static bootstrap_port: u32;
        fn bootstrap_look_up(bp: u32, name: *const c_char, sp: *mut u32) -> c_int;
    }
    let name = CString::new(service).ok()?;
    let mut port: u32 = 0;
    // SAFETY: `bootstrap_port` is libSystem's own global; `name` is a live NUL-terminated string
    // and `port` a live `mach_port_t` for the call to fill in.
    let kr = unsafe { bootstrap_look_up(bootstrap_port, name.as_ptr(), &mut port) };
    Some(kr == 0)
}

#[cfg(not(target_os = "macos"))]
pub fn service_reachable(_service: &str) -> Option<bool> {
    None
}

/// [`service_reachable`] for testmanagerd.
pub fn testmanagerd_reachable() -> Option<bool> {
    service_reachable(TESTMANAGERD_SERVICE)
}

// ---- reading the signature --------------------------------------------------------------------

/// What `codesign -dr - <file>` and `-dvv` said, as a [`Signature`]. Pure.
pub fn parse_signature(requirement: &str, details: &str) -> Signature {
    if requirement.contains("not signed at all") || details.contains("not signed at all") {
        return Signature::Unsigned;
    }
    let team = details
        .lines()
        .find_map(|l| l.strip_prefix("TeamIdentifier="))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty() && t != "not set");
    if requirement.contains("certificate leaf[subject.OU]")
        || requirement.contains("anchor apple generic")
    {
        return Signature::Team(team);
    }
    if requirement.contains("cdhash") || details.contains("Signature=adhoc") {
        return Signature::AdHoc;
    }
    Signature::Unknown(requirement.lines().next().unwrap_or("").trim().to_string())
}

/// Run a program within `limit` and give back whether it succeeded and what it printed (both
/// streams), or why it did not finish.
pub fn run_status(cmd: &str, args: &[&str], limit: Duration) -> Result<(bool, String), String> {
    let mut command = std::process::Command::new(cmd);
    command.args(args);
    finish_within(command, limit)
}

/// [`run_status`] for a command already set up (its environment and directory).
fn finish_within(
    mut command: std::process::Command,
    limit: Duration,
) -> Result<(bool, String), String> {
    let mut child = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() >= limit => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("did not finish in {} s", limit.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let o = child.wait_with_output().map_err(|e| e.to_string())?;
    let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&o.stderr));
    Ok((o.status.success(), text))
}

/// [`run_status`] where a failing exit is an error, with the first line it printed.
pub fn run_deadline(cmd: &str, args: &[&str], limit: Duration) -> Result<String, String> {
    judge(run_status(cmd, args, limit)?)
}

/// What rustup says when `cargo` is there and no toolchain is chosen for it.
const NO_TOOLCHAIN: &str = "could not choose a version";

/// What a tool printed, or the line of it that says why it failed.
fn judge((ok, text): (bool, String)) -> Result<String, String> {
    if ok {
        return Ok(text);
    }
    let lines = || text.trim().lines();
    Err(lines()
        .find(|l| l.contains(NO_TOOLCHAIN))
        .or_else(|| lines().next())
        .unwrap_or("it failed")
        .to_string())
}

/// [`run_deadline`] for a tool as a job would find it: on the `PATH` a job gets
/// ([`job_path`]), from the node user's home, so that no project's `rust-toolchain.toml` is in
/// force.
fn run_as_a_job(
    cmd: &str,
    args: &[&str],
    base: &dyn Fn(&str) -> Option<String>,
) -> Result<String, String> {
    let home = base("HOME").unwrap_or_default();
    let mut command = std::process::Command::new(cmd);
    command.args(args).env(
        "PATH",
        job_path(None, &home, &base("PATH").unwrap_or_default()),
    );
    for k in [
        "HOME",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "DEVELOPER_DIR",
        "JAVA_HOME",
    ] {
        if let Some(v) = base(k) {
            command.env(k, v);
        }
    }
    if Path::new(&home).is_dir() {
        command.current_dir(&home);
    }
    judge(finish_within(command, DEADLINE)?)
}

/// How `exe` is signed, read with `codesign` (macOS), within the deadline.
pub fn signature_of(exe: &Path) -> Signature {
    signature_of_within(exe, DEADLINE)
}

/// [`signature_of`] with each `codesign` call given `limit`.
pub fn signature_of_within(exe: &Path, limit: Duration) -> Signature {
    if !cfg!(target_os = "macos") {
        return Signature::Unchecked;
    }
    let f = exe.to_string_lossy().into_owned();
    // `codesign` exits non-zero for a file that is not signed, and says so in words: read both.
    let req = run_status("/usr/bin/codesign", &["-dr", "-", &f], limit);
    let det = run_status("/usr/bin/codesign", &["-dvv", &f], limit);
    match (req, det) {
        (Ok((_, r)), Ok((_, d))) => parse_signature(&r, &d),
        (Err(e), _) | (_, Err(e)) => Signature::Unknown(e),
    }
}

/// Which file a path was when it was read: its inode, size and modification time. A signature
/// cannot change while all three are the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileId(u64, u64, std::time::SystemTime);

impl FileId {
    pub fn of(path: &Path) -> Option<FileId> {
        let m = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        let ino = {
            use std::os::unix::fs::MetadataExt;
            m.ino()
        };
        // The inode is not read off Unix (std's windows file_index is unstable); size and
        // mtime still identify a replaced binary.
        #[cfg(not(unix))]
        let ino = 0u64;
        Some(FileId(ino, m.len(), m.modified().ok()?))
    }
}

/// The signatures read so far, by path, with the file each was read from.
pub type SignatureCache = std::sync::Mutex<std::collections::HashMap<PathBuf, (FileId, Signature)>>;

/// [`signature_of`] for the node's own executable, asked every ten minutes while `syspolicyd` can
/// keep `codesign` waiting past the deadline. A signature that was read is kept for that file (its
/// inode, size and mtime) and `codesign` is not asked again until the file is a different one;
/// one that could not be read (`Unknown`) is not kept, so the next check asks again. A file that
/// changed is read afresh, so a bad new signature is still refused.
///
/// A first read can find `syspolicyd` so busy that `codesign` never finishes within the
/// deadline, and then nothing would ever be kept. So the read runs on its own thread with a
/// longer limit ([`SLOW_SIGNATURE`]); the check waits the usual deadline for it, and if it is not
/// back by then the check says "could not read" while the read carries on and fills the cache
/// for the next check. One read per binary is in flight at a time.
pub fn signature_cached(exe: &Path, cache: &'static SignatureCache) -> Signature {
    static IN_FLIGHT: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
        std::sync::LazyLock::new(Default::default);
    if let Some(sig) = cached(exe, cache) {
        return sig;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let started = IN_FLIGHT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(exe.to_path_buf());
    if started {
        let path = exe.to_path_buf();
        let spawned = std::thread::Builder::new()
            .name("node-signature".into())
            .spawn(move || {
                let sig = signature_cached_with(&path, cache, &|p| {
                    signature_of_within(p, SLOW_SIGNATURE)
                });
                IN_FLIGHT
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&path);
                let _ = tx.send(sig);
            });
        if spawned.is_err() {
            IN_FLIGHT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(exe);
            return signature_cached_with(exe, cache, &signature_of);
        }
        match rx.recv_timeout(2 * DEADLINE) {
            Ok(sig) => sig,
            Err(_) => Signature::Unknown(format!(
                "did not finish in {} s (still reading in the background)",
                2 * DEADLINE.as_secs()
            )),
        }
    } else {
        Signature::Unknown("an earlier read is still waiting on codesign".into())
    }
}

/// How long one background `codesign` call may take in [`signature_cached`].
pub const SLOW_SIGNATURE: Duration = Duration::from_secs(300);

/// The kept signature for `exe`, when the file is still the one it was read from.
fn cached(exe: &Path, cache: &SignatureCache) -> Option<Signature> {
    let id = FileId::of(exe)?;
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(exe)
        .filter(|(was, _)| *was == id)
        .map(|(_, sig)| sig.clone())
}

/// [`signature_cached`] with the reader given: a fake in a test.
pub fn signature_cached_with(
    exe: &Path,
    cache: &SignatureCache,
    read: &dyn Fn(&Path) -> Signature,
) -> Signature {
    let Some(id) = FileId::of(exe) else {
        return read(exe);
    };
    if let Some((_, sig)) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(exe)
        .filter(|(was, _)| *was == id)
    {
        return sig.clone();
    }
    let sig = read(exe);
    if !matches!(sig, Signature::Unknown(_)) {
        cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(exe.to_path_buf(), (id, sig.clone()));
    }
    sig
}

/// The team id `exe` is signed with, when it is signed by a team.
pub fn team_of(exe: &Path) -> Option<String> {
    match signature_of(exe) {
        Signature::Team(t) => t,
        _ => None,
    }
}

// ---- touching the machine --------------------------------------------------------------------

/// Create `dir`, write a probe file in it, read it back and delete it, on a thread that is given
/// up on after `limit`.
pub fn probe_path(dir: &Path, limit: Duration) -> PathState {
    if let Some(v) = volume_of(dir) {
        if !Path::new("/Volumes").join(&v).exists() {
            return PathState::NotMounted(v);
        }
    }
    let (tx, rx) = mpsc::channel();
    let d = dir.to_path_buf();
    std::thread::spawn(move || {
        let r = (|| -> std::io::Result<()> {
            std::fs::create_dir_all(&d)?;
            let f = d.join(format!(".mason-probe-{}", std::process::id()));
            std::fs::write(&f, b"probe")?;
            let back = std::fs::read(&f)?;
            std::fs::remove_file(&f)?;
            if back != b"probe" {
                return Err(std::io::Error::other("what was written did not read back"));
            }
            Ok(())
        })();
        let _ = tx.send(r);
    });
    match rx.recv_timeout(limit) {
        Ok(Ok(())) => PathState::Ok,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::PermissionDenied => PathState::Denied,
        Ok(Err(e)) => PathState::Other(e.to_string()),
        Err(_) => PathState::Stalled,
    }
}

/// Every path the node writes, for the checks: its data directory and what is under it, the
/// build cache and the toolchain homes.
pub fn paths_of(data_dir: &Path, home: &Path, cargo_home: Option<&str>) -> Vec<PathBuf> {
    let mut v = vec![
        data_dir.to_path_buf(),
        data_dir.join("node").join("mirrors"),
        data_dir.join("node").join("work"),
        data_dir.join("runtimes"),
        home.join(".cache").join("mason-target"),
    ];
    if let Some(c) = cargo_home {
        v.push(PathBuf::from(c));
    } else {
        v.push(home.join(".cargo"));
    }
    v.dedup();
    v
}

/// The longest socket path a job's step host can need under `data_dir`.
pub fn longest_host_socket(data_dir: &Path) -> PathBuf {
    crate::node_run::host_socket(data_dir, &"0".repeat(crate::node_run::HOST_KEY_LEN))
}

/// Look at the machine.
pub fn gather(
    exe: &Path,
    data_dir: &Path,
    listener_bound: bool,
    mdns: Mdns,
    allow_unsigned: bool,
) -> Inputs {
    let base = |k: &str| std::env::var(k).ok();
    gather_in(&base, exe, data_dir, listener_bound, mdns, allow_unsigned)
}

/// The signatures this process has read, so the periodic check asks `codesign` once per binary.
static SIGNATURES: std::sync::LazyLock<SignatureCache> = std::sync::LazyLock::new(Default::default);

/// [`gather`] with the environment given: `base` is this process's variables.
pub fn gather_in(
    base: &dyn Fn(&str) -> Option<String>,
    exe: &Path,
    data_dir: &Path,
    listener_bound: bool,
    mdns: Mdns,
    allow_unsigned: bool,
) -> Inputs {
    let home = PathBuf::from(base("HOME").unwrap_or_default());
    let paths = paths_of(data_dir, &home, base("CARGO_HOME").as_deref())
        .into_iter()
        .map(|p| {
            let st = probe_path(&p, DEADLINE);
            (p, st)
        })
        .collect();
    let tool = |cmd: &str, args: &[&str]| run_as_a_job(cmd, args, base);
    let tools = vec![
        ("cargo".to_string(), tool("cargo", &["--version"])),
        (
            "xcode-select".to_string(),
            tool("/usr/bin/xcode-select", &["-p"]),
        ),
        ("java".to_string(), tool("java", &["-version"])),
        (
            "rust-targets".to_string(),
            tool("rustup", &["target", "list", "--installed"]),
        ),
    ];
    Inputs {
        signature: if allow_unsigned {
            Signature::Unchecked
        } else {
            signature_cached(exe, &SIGNATURES)
        },
        paths,
        host_socket: longest_host_socket(data_dir),
        listener_bound,
        mdns,
        tools,
        xctest: testmanagerd_reachable(),
        needs: vec![],
        signing: None,
    }
}

/// What the doctor says about the advertised name. On macOS the system responder answers for
/// the current `LocalHostName`; if `gethostname` (what a long-running process may still hold)
/// differs, say so.
fn advertising_message() -> String {
    let advertised = crate::lan::hostname();
    #[allow(unused_mut)]
    let mut m = format!("advertising over mDNS as {advertised}.local");
    #[cfg(target_os = "macos")]
    if let Some(h) = mason_platform::host::name() {
        let h = h.trim_end_matches(".local");
        if !h.is_empty() && h != advertised {
            m.push_str(&format!(
                " (system LocalHostName is {advertised}, gethostname says {h}: they differ)"
            ));
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_locked_since_clock_follows_the_offset() {
        assert_eq!(hhmm_tz(15 * 3600, 0), "15:00 UTC");
        assert_eq!(hhmm_tz(15 * 3600, -480), "07:00");
    }

    fn good() -> Inputs {
        Inputs {
            signature: Signature::Team(Some("ABCDE12345".into())),
            paths: vec![(PathBuf::from("/Users/masonnode/data"), PathState::Ok)],
            host_socket: PathBuf::from("/Users/masonnode/data/node/hosts/0123456789abcdef/sock"),
            listener_bound: true,
            mdns: Mdns::Advertising,
            tools: vec![
                ("cargo".into(), Ok("cargo 1.96.0 (abc)\n".into())),
                (
                    "xcode-select".into(),
                    Ok("/Applications/Xcode.app\n".into()),
                ),
                ("java".into(), Ok("openjdk 21\n".into())),
            ],
            xctest: Some(true),
            needs: vec![],
            signing: None,
        }
    }

    fn problem(i: &Inputs) -> Option<String> {
        evaluate(i, 1).problem()
    }

    #[test]
    fn a_clean_node_has_no_problem() {
        let r = evaluate(&good(), 7);
        assert_eq!(r.problem(), None);
        assert!(r.checks.iter().all(|c| c.ok), "{:?}", r.checks);
        assert_eq!(r.at_ms, 7);
        assert_eq!(r.to_json()["ok"], true);
    }

    #[test]
    fn each_failure_is_a_why_not_the_owner_can_act_on() {
        let mut rows: Vec<(&str, Inputs, &str)> = vec![];
        let mut i = good();
        i.signature = Signature::AdHoc;
        rows.push((
            "ad hoc",
            i,
            "masond is signed ad hoc; privacy grants will not hold",
        ));
        let mut i = good();
        i.signature = Signature::Unsigned;
        rows.push(("unsigned", i, "masond is not signed"));
        let mut i = good();
        i.signature = Signature::Unknown("codesign did not finish in 10 s".into());
        rows.push(("unknown", i, "could not read masond's signature"));
        let mut i = good();
        i.paths
            .push((PathBuf::from("/Volumes/X/work"), PathState::Denied));
        rows.push((
            "volume denied",
            i,
            "macOS denied access to /Volumes/X: give MASON Daemon.app Full Disk Access",
        ));
        let mut i = good();
        i.paths.push((
            PathBuf::from("/Volumes/X/work"),
            PathState::NotMounted("X".into()),
        ));
        rows.push((
            "not mounted",
            i,
            "/Volumes/X is not mounted; see AutomountDisksWithoutUserLogin",
        ));
        let mut i = good();
        i.paths
            .push((PathBuf::from("/Volumes/X/work"), PathState::Stalled));
        rows.push(("stalled", i, "did not answer within 10 s"));
        let mut i = good();
        i.paths
            .push((PathBuf::from("/Users/masonnode/x"), PathState::Denied));
        rows.push(("home denied", i, "access to /Users/masonnode/x was denied"));
        let mut i = good();
        i.paths.push((
            PathBuf::from("/Users/masonnode/x"),
            PathState::Other("No space left".into()),
        ));
        rows.push(("other", i, "/Users/masonnode/x: No space left"));
        let mut i = good();
        i.listener_bound = false;
        rows.push(("listener", i, "the node listener is not bound"));
        let mut i = good();
        i.tools[0].1 = Err("No such file or directory".into());
        rows.push(("no cargo", i, "`cargo` does not run as this user"));
        let mut i = good();
        i.tools[0].1 = Err("error: rustup could not choose a version of cargo to run".into());
        rows.push(("no default toolchain", i, "run `rustup default <version>`"));
        for (name, i, want) in rows {
            let p = problem(&i).unwrap_or_else(|| panic!("{name}: no problem"));
            assert!(p.contains(want), "{name}: {p}");
        }
    }

    #[test]
    fn what_only_matters_to_some_projects_is_reported_and_does_not_stop_the_node() {
        let mut i = good();
        i.mdns = Mdns::Failed("no multicast".into());
        i.tools[1].1 = Err("no developer tools".into());
        i.tools[2].1 = Err("not installed".into());
        let r = evaluate(&i, 1);
        assert_eq!(r.problem(), None, "{:?}", r.checks);
        let failed: Vec<&str> = r
            .checks
            .iter()
            .filter(|c| !c.ok)
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(failed, ["mdns", "xcode-select", "java"]);
        let xc = r.checks.iter().find(|c| c.name == "xcode-select").unwrap();
        assert!(
            xc.detail.contains("sudo xcodebuild -license accept"),
            "{}",
            xc.detail
        );
        assert_eq!(r.to_json()["ok"], true);
        // An unsigned development node, said to be allowed, is not judged by its signature.
        let mut i = good();
        i.signature = Signature::Unchecked;
        assert_eq!(problem(&i), None);
    }

    #[test]
    fn a_socket_path_of_101_characters_is_refused_with_its_length() {
        let mut i = good();
        i.host_socket = PathBuf::from(format!("/{}", "a".repeat(99)));
        assert_eq!(problem(&i), None, "100 characters fit");
        i.host_socket = PathBuf::from(format!("/{}", "a".repeat(100)));
        let p = problem(&i).expect("101 characters do not fit");
        assert!(p.contains("101 characters"), "{p}");
        assert!(p.contains(&"a".repeat(100)), "{p}");
    }

    #[test]
    fn the_first_blocking_failure_is_the_one_told() {
        let mut i = good();
        i.signature = Signature::AdHoc;
        i.listener_bound = false;
        assert!(problem(&i).unwrap().contains("signed ad hoc"));
    }

    #[test]
    fn a_volume_is_named_from_its_path() {
        assert_eq!(
            volume_of(Path::new("/Volumes/sp/git/x")).as_deref(),
            Some("sp")
        );
        assert_eq!(volume_of(Path::new("/Volumes/sp")).as_deref(), Some("sp"));
        assert_eq!(volume_of(Path::new("/Volumes")), None);
        assert_eq!(volume_of(Path::new("/Users/me")), None);
        assert_eq!(volume_of(Path::new("relative/Volumes/x")), None);
    }

    fn temp_exe(tag: &str, body: &[u8]) -> PathBuf {
        let p = std::env::temp_dir().join(format!("sigcache-{}-{tag}", std::process::id()));
        std::fs::write(&p, body).unwrap();
        p
    }

    fn timed_out() -> Signature {
        Signature::Unknown("did not finish in 10 s".into())
    }

    #[test]
    fn a_read_signature_is_kept_for_the_same_file_and_survives_a_timeout() {
        let exe = temp_exe("keep", b"one");
        let c = SignatureCache::default();
        let team = Signature::Team(Some("ABCDE12345".into()));
        let t = team.clone();
        assert_eq!(signature_cached_with(&exe, &c, &move |_| t.clone()), team);
        // codesign is not asked again, so a busy syspolicyd cannot matter.
        let again = signature_cached_with(&exe, &c, &|_| panic!("asked again"));
        assert_eq!(again, team);
        let _ = std::fs::remove_file(&exe);
    }

    #[test]
    fn a_first_time_timeout_is_not_kept_and_is_asked_again() {
        let exe = temp_exe("first", b"one");
        let c = SignatureCache::default();
        assert_eq!(
            signature_cached_with(&exe, &c, &|_| timed_out()),
            timed_out()
        );
        assert!(problem(&Inputs {
            signature: timed_out(),
            ..good()
        })
        .unwrap()
        .contains("could not read masond's signature"));
        let team = Signature::Team(None);
        let t = team.clone();
        assert_eq!(signature_cached_with(&exe, &c, &move |_| t.clone()), team);
        let _ = std::fs::remove_file(&exe);
    }

    #[test]
    fn a_changed_binary_is_read_again_and_a_bad_signature_is_refused() {
        let exe = temp_exe("changed", b"one");
        let c = SignatureCache::default();
        let team = Signature::Team(Some("ABCDE12345".into()));
        let t = team.clone();
        signature_cached_with(&exe, &c, &move |_| t.clone());
        // A different size is a different file, whatever the clock says.
        std::fs::write(&exe, b"another, longer").unwrap();
        let got = signature_cached_with(&exe, &c, &|_| Signature::AdHoc);
        assert_eq!(got, Signature::AdHoc);
        assert!(problem(&Inputs {
            signature: got,
            ..good()
        })
        .unwrap()
        .contains("signed ad hoc"));
        // And one that then cannot be read is not taken for the old good one.
        std::fs::write(&exe, b"a third, longer still").unwrap();
        assert_eq!(
            signature_cached_with(&exe, &c, &|_| timed_out()),
            timed_out()
        );
        let _ = std::fs::remove_file(&exe);
    }

    #[test]
    fn codesign_output_is_read_as_a_team_ad_hoc_or_unsigned() {
        let team_req = "designated => anchor apple generic and identifier \"com.brianm998.mason.masond\" and certificate leaf[subject.OU] = ABCDE12345\n";
        let team_det = "Identifier=com.brianm998.mason.masond\nTeamIdentifier=ABCDE12345\n";
        assert_eq!(
            parse_signature(team_req, team_det),
            Signature::Team(Some("ABCDE12345".into()))
        );
        let adhoc_req = "designated => cdhash H\"abcdef\"\n";
        assert_eq!(
            parse_signature(adhoc_req, "Signature=adhoc\nTeamIdentifier=not set\n"),
            Signature::AdHoc
        );
        assert_eq!(
            parse_signature("/x: code object is not signed at all\n", ""),
            Signature::Unsigned
        );
        assert!(matches!(
            parse_signature("something else\n", ""),
            Signature::Unknown(_)
        ));
        // A team requirement whose id the details do not give is still a team signature.
        assert_eq!(
            parse_signature(team_req, "TeamIdentifier=not set\n"),
            Signature::Team(None)
        );
    }

    #[test]
    fn a_path_is_probed_by_writing_reading_and_deleting() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("a/b");
        assert_eq!(probe_path(&d, Duration::from_secs(10)), PathState::Ok);
        assert!(d.is_dir());
        assert_eq!(
            std::fs::read_dir(&d).unwrap().count(),
            0,
            "the probe file is gone"
        );
        // A path under a volume that is not there is not mounted, whatever its owner.
        assert_eq!(
            probe_path(
                Path::new("/Volumes/mason-no-such-volume-xyz/x"),
                Duration::from_secs(10)
            ),
            PathState::NotMounted("mason-no-such-volume-xyz".into())
        );
        // A file where a directory should be is another failure, said as it is.
        let f = t.path().join("file");
        std::fs::write(&f, "x").unwrap();
        assert!(matches!(
            probe_path(&f.join("sub"), Duration::from_secs(10)),
            PathState::Other(_)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_that_may_not_be_written_is_denied() {
        use std::os::unix::fs::PermissionsExt;
        // Root writes anywhere; the check means nothing there.
        if std::env::var("USER").is_ok_and(|u| u == "root") {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("locked");
        std::fs::create_dir(&d).unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o500)).unwrap();
        let r = probe_path(&d, Duration::from_secs(10));
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(r, PathState::Denied);
    }

    #[test]
    fn a_tool_that_hangs_is_reported_not_waited_for() {
        let r = run_deadline("/bin/sleep", &["5"], Duration::from_millis(200));
        assert!(r.unwrap_err().contains("did not finish"));
        assert!(run_deadline("/nonexistent/tool", &[], Duration::from_secs(1)).is_err());
        assert_eq!(
            run_deadline("/bin/echo", &["hi"], Duration::from_secs(5))
                .unwrap()
                .trim(),
            "hi"
        );
    }

    #[test]
    fn an_unreachable_testmanagerd_is_reported_and_does_not_stop_the_node() {
        let mut i = good();
        i.xctest = Some(false);
        let r = evaluate(&i, 1);
        assert_eq!(r.problem(), None, "{:?}", r.checks);
        let c = r.checks.iter().find(|c| c.name == "xctest").unwrap();
        assert!(!c.ok && !c.blocks);
        assert!(c.detail.contains("error 3"), "{}", c.detail);
        // Not asked (not macOS): no line at all.
        i.xctest = None;
        assert!(evaluate(&i, 1).checks.iter().all(|c| c.name != "xctest"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_service_nobody_registered_is_not_reachable() {
        assert_eq!(
            service_reachable("com.mason.no-such-service-xyz"),
            Some(false)
        );
    }

    const KC: &str = "/Users/masonnode/Library/Keychains/mason-signing.keychain-db";

    fn with_signing(locked: Option<bool>, identities: u32) -> Inputs {
        let mut i = good();
        i.signing = Some(Signing {
            user: "masonnode".into(),
            host: "marmot".into(),
            boot: "09:12".into(),
            keychains: locked
                .map(|l| Keychain {
                    path: PathBuf::from(KC),
                    locked: l,
                })
                .into_iter()
                .collect(),
            identities,
            ..Signing::default()
        });
        i
    }

    #[test]
    fn a_locked_signing_keychain_is_reported_with_the_command_that_unlocks_it() {
        let r = evaluate(&with_signing(Some(true), 1), 1);
        assert_eq!(r.problem(), None, "it does not stop the node");
        let c = r
            .checks
            .iter()
            .find(|c| c.name == "signing keychain")
            .unwrap();
        assert!(!c.ok && !c.blocks);
        let line = format!("sudo -u masonnode -H security unlock-keychain {KC}");
        assert!(c.detail.contains(&line), "{}", c.detail);
        assert!(
            c.detail.contains("marmot last started at 09:12"),
            "{}",
            c.detail
        );
        assert_eq!(c.command(), Some(line.as_str()));
        assert_eq!(
            r.to_json()["checks"].as_array().unwrap().last().unwrap()["command"],
            line
        );
    }

    #[test]
    fn an_unlocked_keychain_or_none_at_all_is_fine() {
        for i in [with_signing(Some(false), 1), with_signing(None, 0)] {
            let r = evaluate(&i, 1);
            let c = r
                .checks
                .iter()
                .find(|c| c.name == "signing keychain")
                .unwrap();
            assert!(c.ok && c.command().is_none(), "{c:?}");
        }
        let none = evaluate(&with_signing(None, 0), 1);
        assert!(none
            .checks
            .iter()
            .any(|c| c.detail == "no signing keychain"));
    }

    #[test]
    fn what_security_prints_is_read() {
        let list = "    \"/Users/masonnode/Library/Keychains/mason-signing.keychain-db\"\n    \"/Library/Keychains/System.keychain\"\n";
        assert_eq!(parse_keychains(list), [PathBuf::from(KC)]);
        assert_eq!(
            parse_identities("  1) ABC \"Apple Development: x\"\n     1 valid identities found\n"),
            1
        );
        assert_eq!(parse_identities("     0 valid identities found\n"), 0);
        assert!(is_locked(
            false,
            "SecKeychainCopySettings: User interaction is not allowed."
        ));
        assert!(!is_locked(true, ""));
        let fake = |cmd: &str, args: &[&str]| -> Result<(bool, String), String> {
            Ok(match (cmd, args.first().copied()) {
                (_, Some("list-keychains")) => (true, format!("    \"{KC}\"\n")),
                (_, Some("show-keychain-info")) => {
                    (false, "User interaction is not allowed.".into())
                }
                (_, Some("find-identity")) => (true, "     0 valid identities found\n".into()),
                _ => (false, String::new()),
            })
        };
        let s = read_signing(
            &fake,
            "masonnode".into(),
            "marmot".into(),
            &info(PassFile::Missing),
        )
        .unwrap();
        assert_eq!(s.keychains.len(), 1);
        assert!(s.keychains[0].locked);
        assert_eq!(s.identities, 0);
        assert_eq!(Signing::from_json(&s.to_json()), Some(s));
    }

    fn info(pass: PassFile) -> UnlockInfo {
        UnlockInfo {
            pass_file: PathBuf::from("/Users/masonnode/.config/mason/signing-keychain.pass"),
            pass,
            locked_since: 1_000,
        }
    }

    const PW: &str = "s3cret-pw";

    /// A fake `security` whose keychain unlocks only with `-p PW`; records every call.
    fn fake_security<'a>(
        locked: &'a std::cell::Cell<bool>,
        calls: &'a std::cell::RefCell<Vec<String>>,
    ) -> impl Fn(&str, &[&str]) -> Result<(bool, String), String> + 'a {
        move |cmd, args| {
            calls.borrow_mut().push(format!("{cmd} {}", args.join(" ")));
            Ok(match args.first().copied() {
                Some("list-keychains") => (true, format!("    \"{KC}\"\n")),
                Some("show-keychain-info") if locked.get() => {
                    (false, "User interaction is not allowed.".into())
                }
                Some("show-keychain-info") => (true, "no-timeout".into()),
                Some("unlock-keychain") => {
                    if args.get(1) == Some(&"-p") && args.get(2) == Some(&PW) {
                        locked.set(false);
                        (true, String::new())
                    } else {
                        (false, format!("bad password {}", args.join(" ")))
                    }
                }
                Some("launchctl") => (true, String::new()),
                _ if cmd == "/bin/launchctl" => (true, "System\n".into()),
                _ => (true, String::new()),
            })
        }
    }

    #[test]
    fn a_locked_keychain_is_unlocked_from_the_password_file_and_set_to_stay_open() {
        let locked = std::cell::Cell::new(true);
        let calls = std::cell::RefCell::new(vec![]);
        let f = fake_security(&locked, &calls);
        let s = read_signing(
            &f,
            "masonnode".into(),
            "marmot".into(),
            &info(PassFile::Ready(PW.into())),
        )
        .unwrap();
        assert!(!s.keychains[0].locked);
        assert_eq!(s.pass, "ready");
        assert_eq!(s.session, "daemon");
        assert_eq!(s.locked_since, 0);
        let calls = calls.borrow();
        assert!(calls
            .iter()
            .any(|c| c == &format!("/usr/bin/security set-keychain-settings {KC}")));
        // The status says nothing of the password.
        let j = s.to_json().to_string();
        assert!(!j.contains(PW), "{j}");
        assert!(j.contains("\"unlock\":null"), "{j}");
    }

    #[test]
    fn a_wrong_password_leaves_it_locked_and_says_so_without_the_password() {
        let locked = std::cell::Cell::new(true);
        let calls = std::cell::RefCell::new(vec![]);
        let f = fake_security(&locked, &calls);
        let s = read_signing(
            &f,
            "masonnode".into(),
            "marmot".into(),
            &info(PassFile::Ready("nope".into())),
        )
        .unwrap();
        assert!(s.keychains[0].locked);
        assert!(s.pass.starts_with("failed"), "{}", s.pass);
        assert!(!s.to_json().to_string().contains("nope"));
        assert_eq!(s.locked_since, 1_000);
    }

    #[cfg(unix)]
    #[test]
    fn the_password_file_must_be_0600_and_the_node_users() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("pass");
        assert_eq!(read_pass_file(&f, 1), PassFile::Missing);
        std::fs::write(&f, format!("{PW}\n")).unwrap();
        let uid = std::os::unix::fs::MetadataExt::uid(&std::fs::metadata(&f).unwrap());
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(read_pass_file(&f, uid), PassFile::Refused(w) if w.contains("0644")));
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_pass_file(&f, uid), PassFile::Ready(PW.into()));
        assert!(matches!(read_pass_file(&f, uid + 1), PassFile::Refused(w) if w.contains("owned")));
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&f, &link).unwrap();
        assert!(matches!(read_pass_file(&link, uid), PassFile::Refused(_)));
    }

    #[test]
    fn the_advice_is_the_password_file_for_a_daemon_and_sudo_for_a_login_session() {
        let mut i = with_signing(Some(true), 1);
        let sg = i.signing.as_mut().unwrap();
        sg.session = "daemon".into();
        sg.pass = "missing".into();
        sg.pass_file = "/Users/masonnode/.config/mason/signing-keychain.pass".into();
        let r = evaluate(&i, 1);
        let c = r
            .checks
            .iter()
            .find(|c| c.name == "signing keychain")
            .unwrap();
        let cmd = c.command().unwrap();
        assert!(
            cmd.contains("signing-keychain.pass") && cmd.contains("0600"),
            "{cmd}"
        );
        assert!(!c.detail.contains("sudo"), "{}", c.detail);
        let sg = i.signing.as_mut().unwrap();
        sg.pass = "refused: mode is 0644, not 0600".into();
        assert!(sg.unlock().unwrap().contains("0644"));
        sg.session = "login".into();
        assert!(sg.unlock().unwrap().starts_with("sudo -u masonnode"));
    }
}
