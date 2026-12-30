// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::proc::{self, ProcError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitError {
    pub args: Vec<String>,
    pub code: Option<i32>,
    pub stderr: String,
    /// The deadline passed and the process group was killed: not a git failure.
    pub timed_out: bool,
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.timed_out {
            return write!(
                f,
                "git {} timed out: {}",
                self.args.join(" "),
                self.stderr.trim()
            );
        }
        write!(
            f,
            "git {} failed ({:?}): {}",
            self.args.join(" "),
            self.code,
            self.stderr.trim()
        )
    }
}

impl std::error::Error for GitError {}

/// How long an ordinary git call may take. Generous: the slowest healthy calls
/// (a fetch of a large repository) take well under a minute.
pub const DEFAULT_DEADLINE: Duration = Duration::from_secs(300);
/// A clone moves the whole history.
pub const CLONE_DEADLINE: Duration = Duration::from_secs(1800);

static DEADLINE_MS: AtomicU64 = AtomicU64::new(0);

/// Change the default deadline (tests shorten it; `MASON_GIT_TIMEOUT_SECS` does
/// the same for a whole process). Zero restores the built-in default.
pub fn set_default_deadline(d: Duration) {
    DEADLINE_MS.store(d.as_millis() as u64, Ordering::SeqCst);
}

pub fn default_deadline() -> Duration {
    let ms = DEADLINE_MS.load(Ordering::SeqCst);
    if ms > 0 {
        return Duration::from_millis(ms);
    }
    std::env::var("MASON_GIT_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|s| *s > 0.0)
        .map_or(DEFAULT_DEADLINE, Duration::from_secs_f64)
}

/// The git subcommand in `args`, skipping global options such as `-c k=v`.
fn subcommand<'a>(args: &[&'a str]) -> Option<&'a str> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if *a == "-c" || *a == "-C" {
            it.next();
        } else if !a.starts_with('-') {
            return Some(a);
        }
    }
    None
}

/// Where the subcommand is in `args`.
fn sub_position(args: &[&str]) -> Option<usize> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "-c" || args[i] == "-C" {
            i += 2;
        } else if !args[i].starts_with('-') {
            return Some(i);
        } else {
            i += 1;
        }
    }
    None
}

/// What MASON appends to every ssh command: never ask, never hang. ssh takes the first value of
/// an option, so a key or option already in the base command wins.
pub const SSH_OPTIONS: &str =
    "-o BatchMode=yes -o ConnectTimeout=30 -o ServerAliveInterval=15 -o ServerAliveCountMax=4";

/// The ssh command registered for the repository at `repo` (`ssh_command` in the project's
/// registration file), or none to remove it. The registration is the owner's; the repository's
/// own `.git/config` is writable by agents and is never read for this. Keyed like the fetch
/// lock: by the repository's canonical common directory, so every worktree shares it.
pub fn set_ssh_command(repo: &Path, cmd: Option<String>) {
    let key = repo_key(repo);
    let mut m = SSH_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    let m = m.get_or_insert_with(Default::default);
    match cmd.filter(|c| !c.trim().is_empty()) {
        Some(c) => m.insert(key, c),
        None => m.remove(&key),
    };
}

static SSH_REGISTRY: std::sync::Mutex<Option<std::collections::HashMap<PathBuf, String>>> =
    std::sync::Mutex::new(None);

fn registered_ssh(cwd: &Path) -> Option<String> {
    let key = repo_key(cwd);
    SSH_REGISTRY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&key).cloned())
}

/// The ssh command for network git in `cwd`: the registration's, else the daemon's own
/// `GIT_SSH_COMMAND` (or `GIT_SSH`), else `ssh`, with MASON's never-ask options appended.
fn ssh_for(registered: Option<String>) -> String {
    let base = registered
        .or_else(|| {
            std::env::var("GIT_SSH_COMMAND")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .or_else(|| {
            std::env::var("GIT_SSH")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .unwrap_or_else(|| "ssh".to_string());
    format!("{base} {SSH_OPTIONS}")
}

static GLOBAL_CONFIG: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// The global git config every MASON git call reads instead of the owner's `~/.gitconfig`
/// (`GIT_CONFIG_GLOBAL`). Set once per process by the daemon; none leaves git's own lookup.
pub fn set_global_config(path: Option<PathBuf>) {
    let mut current = GLOBAL_CONFIG.lock().unwrap_or_else(|e| e.into_inner());
    *current = match (path, KEPT_CONFIG.get()) {
        // Copied under the lock, so two daemons never share the temporary file.
        (Some(p), Some(kept)) => {
            let tmp = kept.with_extension("tmp");
            let copied = std::fs::copy(&p, &tmp).and_then(|_| std::fs::rename(&tmp, kept));
            Some(if copied.is_ok() { kept.clone() } else { p })
        }
        (p, _) => p,
    };
}

static KEPT_CONFIG: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// For test processes, which start many daemons whose data directories are deleted as tests
/// end: from now on [`set_global_config`] copies the file it is given to one path that stays,
/// and git is pointed there. Call it before the process starts its first daemon. The live
/// daemon has one lasting data directory and never calls this.
pub fn keep_global_config() {
    quiet_test_repos();
    KEPT_CONFIG.get_or_init(|| {
        std::env::temp_dir().join(format!("mason-test-gitconfig-{}", std::process::id()))
    });
}

/// For test processes: no automatic maintenance in repositories git creates from now on, by
/// this process or a child of it (`GIT_TEMPLATE_DIR` puts the setting in each new repository's
/// own config). The receiving side of a local push reads that; it gets neither `-c` nor
/// `GIT_CONFIG_COUNT`. The live daemon never calls this: real repositories have no other gc.
pub fn quiet_test_repos() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let tmp = std::env::temp_dir();
        let dir = tmp.join("mason-test-git-template");
        // Written beside the template, not in it: a concurrent `git init` copies all it finds.
        let new = tmp.join(format!("mason-test-git-config-{}", std::process::id()));
        let written = std::fs::create_dir_all(dir.join("hooks"))
            .and_then(|()| std::fs::create_dir_all(dir.join("info")))
            .and_then(|()| std::fs::write(&new, "[maintenance]\n\tauto = false\n"))
            .and_then(|()| std::fs::rename(&new, dir.join("config")));
        if written.is_ok() {
            std::env::set_var("GIT_TEMPLATE_DIR", &dir);
        }
    });
}

/// Write the daemon-owned global git config: the identity, no fsmonitor,
/// (no `core.hooksPath` here: `-c` carries it, and `GIT_CONFIG_GLOBAL` reaches the receiving
/// repository of a local-path remote, whose own hooks must keep running) no `ext::`
/// transport, and nothing from the owner's `~/.gitconfig`. `credential_helper` is the one
/// helper per remote the registrations asked for: `helpers` is `(remote URL, helper)`, and each
/// helper is written under `credential.<origin>.helper` for that URL's scheme and host (what git
/// matches a credential on), so a project that names none gets none, never another project's.
pub fn write_global_config(path: &Path, helpers: &[(String, String)]) -> std::io::Result<()> {
    let mut s = String::from(
        "# Written by masond at start; edits are lost.\n\
         [user]\n\tname = MASON\n\temail = mason@localhost\n\
         [core]\n\tfsmonitor = false\n\
         [protocol \"ext\"]\n\tallow = never\n",
    );
    let mut seen: Vec<(String, String)> = vec![];
    for (url, h) in helpers {
        let (h, Some(origin)) = (h.trim(), credential_origin(url)) else {
            continue;
        };
        if h.is_empty()
            || h.contains(['\n', '\r'])
            || seen.contains(&(origin.clone(), h.to_string()))
        {
            continue;
        }
        s.push_str(&format!("[credential \"{origin}\"]\n\thelper = {h}\n"));
        seen.push((origin, h.to_string()));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, s)?;
    std::fs::rename(&tmp, path)
}

/// `scheme://host[:port]` of an http(s) remote URL (no user, no path): the scope a credential is
/// looked up under. `None` for anything else (ssh, a path).
pub fn credential_origin(url: &str) -> Option<String> {
    let u = url.trim();
    let (scheme, rest) = u.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return None;
    }
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = auth.rsplit_once('@').map_or(auth, |(_, h)| h);
    if host.is_empty() || host.contains(['"', '\\', ' ']) {
        return None;
    }
    Some(format!("{scheme}://{}", host.to_ascii_lowercase()))
}

/// Does the daemon's own git config (and its credential helpers) give a password for `origin`
/// without asking? Runs `git credential fill` with prompts off. Only whether a password came
/// back is returned: the answer is never kept, logged or put in an error.
pub fn credential_available(origin: &str) -> bool {
    use std::io::Write;
    use std::process::Stdio;
    let Some((scheme, host)) = origin.split_once("://") else {
        return false;
    };
    let mut c = command();
    c.args(["credential", "fill"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = c.spawn() else {
        return false;
    };
    if let Some(mut i) = child.stdin.take() {
        let _ = i.write_all(format!("protocol={scheme}\nhost={host}\n\n").as_bytes());
    }
    // A helper that never answers must not hold the daemon: a watchdog kills it.
    let pid = child.id();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = done.clone();
    std::thread::spawn(move || {
        for _ in 0..200 {
            if flag.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if !flag.load(Ordering::SeqCst) {
            #[cfg(unix)]
            {
                let _ = Command::new("/bin/kill")
                    .arg("-9")
                    .arg(pid.to_string())
                    .status();
            }
            let _ = pid;
        }
    });
    let out = child.wait_with_output();
    done.store(true, Ordering::SeqCst);
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .any(|l| l.strip_prefix("password=").is_some_and(|p| !p.is_empty())),
        _ => false,
    }
}

/// The settings every MASON git call carries, beating anything in `.git/config`.
pub const HYGIENE_ARGS: [&str; 12] = [
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "protocol.ext.allow=never",
    "-c",
    "merge.verifySignatures=false",
    "-c",
    "rerere.enabled=false",
    "-c",
    "rerere.autoUpdate=false",
];

/// Does a local config key name something git would run?
fn code_running_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    let part = |pre: &str, post: &str| {
        k.starts_with(pre) && k.ends_with(post) && k.len() > pre.len() + post.len()
    };
    matches!(
        k.as_str(),
        "core.gitproxy" | "core.askpass" | "diff.external"
    ) || [
        "filter.",
        "include.",
        "includeif.",
        "credential.",
        "url.",
        "uploadpack.",
        "gpg.",
    ]
    .iter()
    .any(|p| k.starts_with(p))
        || part("merge.", ".driver")
        || part("diff.", ".command")
        || part("diff.", ".textconv")
        || part("remote.", ".uploadpack")
        || part("remote.", ".receivepack")
}

/// The first key of `names` (one per line) that can run code.
pub fn first_code_running_key(names: &str) -> Option<&str> {
    names.lines().map(str::trim).find(|k| code_running_key(k))
}

/// The first code-running key of a config file, by the file's exact bytes. Keyed on the bytes
/// and nothing about the file: a time or a size can be put back after a change, the content
/// cannot. Worktrees of one repository share the entry for their common `config`.
type Listed = std::collections::HashMap<Vec<u8>, Option<String>>;
static LISTED: std::sync::Mutex<Option<Listed>> = std::sync::Mutex::new(None);
/// The cache is emptied when it reaches this many files.
const LISTED_MAX: usize = 512;
/// The largest file whose answer is cached (and the largest `.git`, `HEAD` or `commondir` read).
pub(crate) const CONFIG_MAX: u64 = 1 << 20;

pub(crate) enum Small {
    Missing,
    Bytes(Vec<u8>),
    /// Not a regular file, too large or unreadable.
    Other,
}

/// Read a small regular file without blocking: an agent can put a FIFO or a link to a device
/// where git expects a file, and this read has no deadline.
fn read_small(path: &Path) -> Small {
    read_capped(path, CONFIG_MAX)
}

/// [`read_small`] with a size limit of the caller's choosing.
pub(crate) fn read_capped(path: &Path, max: u64) -> Small {
    use std::io::Read;
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NONBLOCK);
    }
    let file = match o.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Small::Missing,
        Err(_) => return Small::Other,
    };
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Small::Other;
    }
    let mut bytes = vec![];
    match file.take(max + 1).read_to_end(&mut bytes) {
        Ok(n) if n as u64 <= max => Small::Bytes(bytes),
        _ => Small::Other,
    }
}

/// What reading the repository's files says about `cwd`.
pub(crate) enum Found {
    /// The canonical common and git directories.
    Repo(PathBuf, PathBuf),
    /// No directory from `cwd` up holds a `.git` or a `HEAD`: not a repository.
    Nothing,
    /// Anything else: git decides.
    Unsure,
}

/// git's test of `objects` and `refs`: may this process enter the directory? Looking up `.`
/// inside it needs that permission.
fn searchable(dir: &Path) -> bool {
    std::fs::metadata(dir.join(".")).is_ok_and(|m| m.is_dir())
}

/// The git directory and common directory of `gitdir`, when it is plainly a git directory:
/// a `HEAD` naming a ref or a commit, and `objects` and `refs` in its common directory.
fn plain_git_dir(gitdir: &Path) -> Option<(PathBuf, PathBuf)> {
    // A symbolic link `HEAD` has rules of its own: git decides.
    let head = gitdir.join("HEAD");
    if !std::fs::symlink_metadata(&head).is_ok_and(|m| m.is_file()) {
        return None;
    }
    let Small::Bytes(head) = read_small(&head) else {
        return None;
    };
    let head = std::str::from_utf8(&head).ok()?.trim_end();
    let detached = matches!(head.len(), 40 | 64) && head.bytes().all(|b| b.is_ascii_hexdigit());
    if !head.starts_with("ref: refs/") && !detached {
        return None;
    }
    let common = match read_small(&gitdir.join("commondir")) {
        Small::Missing => gitdir.to_path_buf(),
        // git strips line ends and nothing else: a trailing space is part of the name.
        Small::Bytes(b) => {
            gitdir.join(std::str::from_utf8(&b).ok()?.trim_end_matches(['\n', '\r']))
        }
        Small::Other => return None,
    };
    // Where git would reject the directory and walk on up, this must not accept it: the
    // config vetted would not be the one git reads.
    if !searchable(&common.join("objects")) || !searchable(&common.join("refs")) {
        return None;
    }
    Some((
        std::fs::canonicalize(common).ok()?,
        std::fs::canonicalize(gitdir).ok()?,
    ))
}

/// git's own discovery, for a plain clone, a linked worktree and a bare repository, without
/// starting git. Read afresh on every call: a `.git` file can be rewritten to name another
/// directory.
pub(crate) fn discover(cwd: &Path) -> Found {
    let redirected = ["GIT_DIR", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY"];
    if redirected.iter().any(|v| std::env::var_os(v).is_some()) {
        return Found::Unsure;
    }
    // git walks up the physical path.
    let Ok(start) = std::fs::canonicalize(cwd) else {
        return Found::Unsure;
    };
    for dir in start.ancestors() {
        let dot = dir.join(".git");
        let gitdir = match std::fs::symlink_metadata(&dot) {
            Ok(_) if dot.is_dir() => Some(dot),
            Ok(_) => {
                let Small::Bytes(b) = read_small(&dot) else {
                    return Found::Unsure;
                };
                let Some(to) = std::str::from_utf8(&b)
                    .ok()
                    .and_then(|t| t.strip_prefix("gitdir: "))
                else {
                    return Found::Unsure;
                };
                Some(dir.join(to.trim_end_matches(['\n', '\r'])))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Found::Unsure,
        };
        let gitdir = match gitdir {
            Some(g) => g,
            None if std::fs::symlink_metadata(dir.join("HEAD")).is_ok_and(|m| !m.is_dir()) => {
                dir.to_path_buf()
            }
            None => continue,
        };
        return match plain_git_dir(&gitdir) {
            Some((common, gitdir)) => Found::Repo(common, gitdir),
            None => Found::Unsure,
        };
    }
    Found::Nothing
}

/// The common and git directories of `cwd`, or none when it is not a repository.
#[track_caller]
fn git_dirs(cwd: &Path) -> Option<(PathBuf, PathBuf)> {
    match discover(cwd) {
        Found::Repo(common, gitdir) => return Some((common, gitdir)),
        Found::Nothing => return None,
        Found::Unsure => {}
    }
    count_spawn(std::panic::Location::caller());
    let o = proc::output(
        command()
            .args(["rev-parse", "--git-common-dir", "--git-dir"])
            .current_dir(cwd),
        default_deadline(),
    )
    .ok()
    .filter(|o| o.status.success())?;
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    let mut l = text.lines();
    let (c, g) = (l.next()?, l.next()?);
    let full = |p: &str| std::fs::canonicalize(cwd.join(p)).unwrap_or_else(|_| cwd.join(p));
    Some((full(c), full(g)))
}

/// The key names in `file`, one per line; none when git cannot list it.
fn list_keys(cwd: &Path, file: &Path) -> Option<String> {
    count_spawn(std::panic::Location::caller());
    proc::output(
        command()
            .args(["config", "--file"])
            .arg(file)
            .args(["--name-only", "--list"])
            .current_dir(cwd),
        default_deadline(),
    )
    .ok()
    .filter(|o| o.status.success())
    .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
}

/// The first key of the config file at `path` that can run code.
fn code_running_key_in(cwd: &Path, path: &Path) -> Option<String> {
    let first = |names: String| first_code_running_key(&names).map(str::to_string);
    let bytes = match read_small(path) {
        Small::Missing => return None,
        Small::Bytes(b) => b,
        // git reads it under a deadline, and nothing is remembered.
        Small::Other => return list_keys(cwd, path).and_then(first),
    };
    if let Some(known) = LISTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&bytes).cloned())
    {
        return known;
    }
    // git lists a copy of the bytes the answer is remembered under, never the file itself,
    // which could change between the read and the listing.
    let Some(copy) = tempfile::NamedTempFile::new()
        .ok()
        .filter(|f| std::fs::write(f.path(), &bytes).is_ok())
    else {
        return list_keys(cwd, path).and_then(first);
    };
    // A failed listing is not remembered.
    let found = first(list_keys(cwd, copy.path())?);
    let mut g = LISTED.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(Default::default);
    if m.len() >= LISTED_MAX {
        m.clear();
    }
    m.insert(bytes, found.clone());
    found
}

/// Refuse a repository whose local config can run code. `-c` cannot unset a filter or merge
/// driver whose name it does not know and git always reads `.git/config`, so the config is
/// listed and a key that can run code (`filter.*`, `merge.*.driver`, `include.*`, `url.*`, ...)
/// fails the call, naming the key and the file. `core.sshCommand`, `core.hooksPath` and
/// `core.fsmonitor` are overridden on every call and are not refused. `config` and
/// `config.worktree` are read on every call and listed again only when their bytes are new. A
/// directory that is not a repository has nothing to refuse.
pub fn vet_local_config(cwd: &Path) -> Result<(), String> {
    let Some((common, gitdir)) = git_dirs(cwd) else {
        return Ok(());
    };
    for file in [common.join("config"), gitdir.join("config.worktree")] {
        if let Some(k) = code_running_key_in(cwd, &file) {
            return Err(format!(
                "refusing to run git: {} sets `{k}`, which can run code outside MASON's \
                 control. Remove it with `git config --file {} --unset {k}` (a driver MASON \
                 should allow is named in the project's registration, never in the repository)",
                file.display(),
                file.display()
            ));
        }
    }
    Ok(())
}

/// Why GitHub (or the host) refused to let this client in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthFailure {
    /// The account the host saw, when it said so ("denied to brian-preffect").
    pub seen_as: Option<String>,
}

/// Is `stderr` a refusal of credentials, as opposed to a network failure or a rejected push?
pub fn auth_failure(stderr: &str) -> Option<AuthFailure> {
    if let Some(i) = stderr.find(" denied to ") {
        let rest = &stderr[i + " denied to ".len()..];
        let user: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        return Some(AuthFailure {
            seen_as: (!user.is_empty()).then_some(user),
        });
    }
    let l = stderr.to_ascii_lowercase();
    if l.contains("permission denied (publickey")
        || l.contains("could not read username")
        || l.contains("could not read password")
        || l.contains("terminal prompts disabled")
        || (l.contains("the requested url returned error: 403"))
        || l.contains("authentication failed")
    {
        return Some(AuthFailure { seen_as: None });
    }
    None
}

fn is_network(sub: Option<&str>) -> bool {
    matches!(sub, Some("fetch" | "push" | "clone" | "pull" | "ls-remote"))
}

static FETCH_LOCKS: std::sync::Mutex<
    Option<std::collections::HashMap<PathBuf, std::sync::Arc<std::sync::Mutex<()>>>>,
> = std::sync::Mutex::new(None);

/// Two fetches in one repository collide on its refs, wherever they run from (a
/// worktree shares the repository's refs): one at a time per repository. This lock
/// is not the daemon's repository lock, so a slow fetch holds up other fetches and
/// nothing else.
fn fetch_lock(cwd: &Path) -> std::sync::Arc<std::sync::Mutex<()>> {
    let key = repo_key(cwd);
    FETCH_LOCKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Default::default)
        .entry(key)
        .or_default()
        .clone()
}

/// The repository `cwd` belongs to, as its canonical common directory. It does not change:
/// git is asked once per directory.
fn repo_key(cwd: &Path) -> PathBuf {
    type Keys = std::collections::HashMap<PathBuf, PathBuf>;
    static KEYS: std::sync::Mutex<Option<Keys>> = std::sync::Mutex::new(None);
    let known = KEYS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Default::default)
        .get(cwd)
        .cloned();
    known.unwrap_or_else(|| {
        let k = fetch_key(cwd);
        KEYS.lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(Default::default)
            .insert(cwd.to_path_buf(), k.clone());
        k
    })
}

fn fetch_key(cwd: &Path) -> PathBuf {
    let key = git_dirs(cwd).map_or_else(|| cwd.to_path_buf(), |(common, _)| common);
    std::fs::canonicalize(&key).unwrap_or(key)
}

/// Run `git` in `cwd` under the default deadline (longer for a clone).
/// Never prompts; commits and merges carry a fixed identity.
#[track_caller]
pub fn run(cwd: &Path, args: &[&str]) -> Result<String, GitError> {
    let d = if subcommand(args) == Some("clone") {
        default_deadline().max(CLONE_DEADLINE)
    } else {
        default_deadline()
    };
    run_for(cwd, args, d)
}

/// The git to run, resolved once per process. On macOS `git` on PATH is usually
/// `/usr/bin/git`, the xcrun shim: every call costs two execs and a directory-services
/// lookup, which a test suite starting thousands of them a minute turns into a hang.
/// `MASON_GIT` overrides; otherwise macOS asks `xcrun -f git` once; otherwise `git`.
pub fn program() -> &'static Path {
    static GIT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    GIT.get_or_init(|| {
        let xcrun = if cfg!(target_os = "macos") {
            Command::new("/usr/bin/xcrun")
                .args(["-f", "git"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        } else {
            None
        };
        resolve_program(std::env::var_os("MASON_GIT"), xcrun)
    })
}

/// The choice behind [`program`], from its inputs.
pub fn resolve_program(over: Option<std::ffi::OsString>, xcrun: Option<String>) -> PathBuf {
    if let Some(o) = over.filter(|o| !o.is_empty()) {
        return PathBuf::from(o);
    }
    if let Some(x) = xcrun {
        let p = PathBuf::from(&x);
        if p.is_absolute() && p != Path::new("/usr/bin/git") && is_executable(&p) {
            return p;
        }
    }
    PathBuf::from("git")
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// A `git` command using the resolved [`program`], safe to run in a repository an agent can
/// write to: no repository or user hooks, no fsmonitor, no `ext::` transport, no system
/// config, the daemon's own global config, never a prompt, and `GIT_SSH_COMMAND` set so that
/// the repository's `core.sshCommand` is not used. Use [`command_in`] when the directory is
/// known: it also refuses a repository whose config can run code.
pub fn command() -> Command {
    let mut c = Command::new(program());
    c.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_SSH_COMMAND", ssh_for(None));
    if let Some(g) = GLOBAL_CONFIG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        c.env("GIT_CONFIG_GLOBAL", g);
    }
    c.args(HYGIENE_ARGS);
    c
}

/// [`command`] for `cwd`: the project's registered ssh command, and the local-config check.
/// A repository that fails the check gets a command that only reports why, so the caller sees
/// an ordinary failed git call.
pub fn command_in(cwd: &Path) -> Command {
    if let Err(why) = vet_local_config(cwd) {
        return refused(&why);
    }
    let mut c = command();
    c.env("GIT_SSH_COMMAND", ssh_for(registered_ssh(cwd)))
        .current_dir(cwd);
    c
}

fn refused(why: &str) -> Command {
    #[cfg(unix)]
    {
        let mut c = Command::new("/bin/sh");
        c.arg("-c")
            .arg("echo \"$1\" >&2; exit 1")
            .arg("sh")
            .arg(why);
        c
    }
    #[cfg(not(unix))]
    {
        let mut c = Command::new("cmd");
        c.args(["/C", "exit", "1"]);
        let _ = why;
        c
    }
}

/// `args` as run: for a subcommand that shows diffs, `--no-ext-diff --no-textconv` right after it.
fn final_args<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let mut v = args.to_vec();
    if shows_diffs(subcommand(args)) {
        if let Some(i) = sub_position(args) {
            v.splice(i + 1..i + 1, ["--no-ext-diff", "--no-textconv"]);
        }
    }
    v
}

/// Subcommands whose output an external diff driver or textconv filter would produce.
fn shows_diffs(sub: Option<&str>) -> bool {
    matches!(
        sub,
        Some("diff" | "log" | "show" | "format-patch" | "range-diff")
    )
}

type SpawnLog = std::collections::HashMap<(&'static str, u32), Vec<std::time::Instant>>;
static SPAWNS: std::sync::Mutex<Option<SpawnLog>> = std::sync::Mutex::new(None);

thread_local! {
    static THREAD_SPAWNS: std::cell::RefCell<std::collections::HashMap<(&'static str, u32), usize>> =
        std::cell::RefCell::new(Default::default());
}

/// Git processes started by the calling thread whose call site (`file:line`) contains
/// `site_contains`. Monotonic, no clock: parallel tests cannot move it.
pub fn spawns_on_this_thread(site_contains: &str) -> usize {
    THREAD_SPAWNS.with(|m| {
        m.borrow()
            .iter()
            .filter(|((f, l), _)| format!("{f}:{l}").contains(site_contains))
            .map(|(_, n)| *n)
            .sum()
    })
}

/// Git processes started by the calling thread from a call site in a file whose path contains
/// `file`, on a line from `lo` to `hi` inclusive: the calls written in one function. Monotonic,
/// no clock, as [`spawns_on_this_thread`].
pub fn spawns_on_this_thread_between(file: &str, lo: u32, hi: u32) -> usize {
    THREAD_SPAWNS.with(|m| {
        m.borrow()
            .iter()
            .filter(|((f, l), _)| f.contains(file) && (lo..=hi).contains(l))
            .map(|(_, n)| *n)
            .sum()
    })
}

fn count_spawn(at: &'static std::panic::Location<'static>) {
    SPAWN_TOTAL.fetch_add(1, Ordering::Relaxed);
    THREAD_SPAWNS.with(|m| *m.borrow_mut().entry((at.file(), at.line())).or_default() += 1);
    let now = std::time::Instant::now();
    let mut g = SPAWNS.lock().unwrap_or_else(|e| e.into_inner());
    let v = g
        .get_or_insert_with(Default::default)
        .entry((at.file(), at.line()))
        .or_default();
    v.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
    v.push(now);
}

/// Git processes started in the last minute by call site (`file:line`), most first. A
/// regression that spawns git in a loop shows here (`mason status`).
pub fn spawns_per_minute() -> Vec<(String, usize)> {
    let now = std::time::Instant::now();
    let g = SPAWNS.lock().unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<(String, usize)> = g
        .iter()
        .flatten()
        .map(|((f, l), v)| {
            let n = v
                .iter()
                .filter(|t| now.duration_since(**t) < Duration::from_secs(60))
                .count();
            (format!("{f}:{l}"), n)
        })
        .filter(|(_, n)| *n > 0)
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

/// Total git processes started since the process began.
pub fn spawn_total() -> u64 {
    SPAWN_TOTAL.load(Ordering::Relaxed)
}
static SPAWN_TOTAL: AtomicU64 = AtomicU64::new(0);

/// Subcommands that may move a ref or add objects.
fn writes_refs(sub: &str) -> bool {
    matches!(
        sub,
        "fetch"
            | "push"
            | "pull"
            | "merge"
            | "update-ref"
            | "branch"
            | "tag"
            | "clone"
            | "reset"
            | "checkout"
            | "switch"
            | "commit"
            | "rebase"
            | "cherry-pick"
            | "worktree"
            | "symbolic-ref"
            | "am"
            | "revert"
            | "gc"
            | "remote"
            | "replace"
            | "notes"
    )
}

type Generations = std::collections::HashMap<PathBuf, u64>;
static REF_GENERATIONS: std::sync::Mutex<Option<Generations>> = std::sync::Mutex::new(None);

/// A counter for the repository at `repo` (the path callers pass), raised after each git
/// command run here that may write refs or objects. A cache of "this commit is missing"
/// answers is valid only for the generation it was made in.
pub fn ref_generation(repo: &Path) -> u64 {
    REF_GENERATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(repo).copied())
        .unwrap_or(0)
}

/// Raise the generation of `repo`: its refs or objects changed.
pub fn bump_ref_generation(repo: &Path) {
    *REF_GENERATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Default::default)
        .entry(repo.to_path_buf())
        .or_insert(0) += 1;
}

/// Like [`run`], with a deadline of the caller's choosing.
#[track_caller]
pub fn run_for(cwd: &Path, args: &[&str], limit: Duration) -> Result<String, GitError> {
    run_raw_for(cwd, args, limit).map(|b| String::from_utf8_lossy(&b).trim().to_string())
}

/// The bytes of `path` at `rev`, exactly as git stores them: nothing trimmed, nothing decoded.
/// [`run`] trims and decodes lossily, which loses a file's edge whitespace and invalid UTF-8.
/// A failure (no such file or revision included) is the [`GitError`] of the `git show`.
#[track_caller]
pub fn show_raw(cwd: &Path, rev: &str, path: &str) -> Result<Vec<u8>, GitError> {
    run_raw_for(cwd, &["show", &format!("{rev}:{path}")], default_deadline())
}

/// git's stdout as it came, for `-z` listings and file contents.
#[track_caller]
pub fn run_bytes(cwd: &Path, args: &[&str]) -> Result<Vec<u8>, GitError> {
    run_raw_for(cwd, args, default_deadline())
}

/// The canonical common directory of the repository at `cwd`, which its worktrees share; none
/// when `cwd` is in no repository or its config is refused. Read from the files where they are
/// plain, so no git is started.
#[track_caller]
pub fn common_dir(cwd: &Path) -> Option<PathBuf> {
    vet_local_config(cwd).ok()?;
    git_dirs(cwd).map(|(common, _)| common)
}

/// [`run_for`] without the decoding: git's stdout as it came. Some reads are answered without
/// starting git ([`crate::reads`]); only a git that starts is counted, at the caller's site.
#[track_caller]
fn run_raw_for(cwd: &Path, args: &[&str], limit: Duration) -> Result<Vec<u8>, GitError> {
    let at = std::panic::Location::caller();
    if let Err(why) = vet_local_config(cwd) {
        return Err(GitError {
            args: args.iter().map(|s| s.to_string()).collect(),
            code: None,
            stderr: why,
            timed_out: false,
        });
    }
    crate::reads::answer(cwd, args, &mut |asked| spawn(at, cwd, asked, limit))
}

/// Start git for [`run_raw_for`].
fn spawn(
    at: &'static std::panic::Location<'static>,
    cwd: &Path,
    args: &[&str],
    limit: Duration,
) -> Result<Vec<u8>, GitError> {
    let err = |code, stderr: String, timed_out| GitError {
        args: args.iter().map(|s| s.to_string()).collect(),
        code,
        stderr,
        timed_out,
    };
    let lock = (subcommand(args) == Some("fetch")).then(|| fetch_lock(cwd));
    let _held = lock
        .as_ref()
        .map(|l| l.lock().unwrap_or_else(|e| e.into_inner()));
    // Vetted again here, after the wait for the lock: a fetch can be held up as long as the one
    // before it, and the config is writable by agents all that time.
    if let Err(why) = vet_local_config(cwd) {
        return Err(err(None, why, false));
    }
    count_spawn(at);
    let mut cmd = command();
    cmd.args(["-c", "user.name=MASON", "-c", "user.email=mason@localhost"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.editor=true"]);
    let sub = subcommand(args);
    if is_network(sub) {
        // A connection that stalls or crawls must end, and ssh must never ask.
        cmd.args(["-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=60"]);
        cmd.env("GIT_SSH_COMMAND", ssh_for(registered_ssh(cwd)));
    }
    cmd.args(final_args(args));
    cmd.current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true");
    let out = match proc::output(&mut cmd, limit) {
        Ok(o) => o,
        Err(ProcError::Spawn(e)) => return Err(err(None, e.to_string(), false)),
        Err(ProcError::TimedOut { stderr, .. }) => {
            return Err(err(
                None,
                format!(
                    "no answer within {}s; the process was killed. {}",
                    limit.as_secs_f64().round(),
                    String::from_utf8_lossy(&stderr)
                ),
                true,
            ))
        }
    };
    if sub.is_some_and(writes_refs) {
        bump_ref_generation(cwd);
    }
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(err(
            out.status.code(),
            // Some git versions print the reason for a refused push on stdout.
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stderr),
                String::from_utf8_lossy(&out.stdout)
            ),
            false,
        ))
    }
}

/// The text of each of `paths` at `rev`, from one `git cat-file --batch` instead of one
/// `git show` each. A path the revision has no file for maps to `None`, as a failed `git show`
/// gives; the text is the lossy, trimmed one [`run`] gives. A path git did not answer as a blob
/// (a directory, say) or that cannot be asked for in one line is left out, and so is every
/// path when the batch itself fails or runs out of time: the caller asks for those one by
/// one, as it did before.
pub fn texts_at(
    cwd: &Path,
    rev: &str,
    paths: &[String],
) -> std::collections::BTreeMap<String, Option<String>> {
    use std::io::{Read, Write};
    use std::process::Stdio;
    let mut out = std::collections::BTreeMap::new();
    let asked: Vec<&String> = paths
        .iter()
        .filter(|p| !p.contains(['\n', '\r']) && !rev.contains(['\n', '\r']))
        .collect();
    if asked.is_empty() {
        return out;
    }
    count_spawn(std::panic::Location::caller());
    let mut cmd = command_in(cwd);
    cmd.args(["cat-file", "--batch"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return out;
    };
    let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return out;
    };
    let input: String = asked.iter().map(|p| format!("{rev}:{p}\n")).collect();
    // Written and read on their own threads, so neither pipe can fill while the other waits.
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut buf = vec![];
        let _ = stdout.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    let got = rx.recv_timeout(default_deadline());
    if got.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    let _ = writer.join();
    let _ = reader.join();
    let Ok(buf) = got else {
        return out;
    };
    let mut at = 0;
    for p in asked {
        let Some(nl) = buf[at..].iter().position(|b| *b == b'\n') else {
            break;
        };
        let header = String::from_utf8_lossy(&buf[at..at + nl]).to_string();
        at += nl + 1;
        // `<oid> blob <size>`, or `<spec> missing`, or `<spec> ambiguous`.
        if header.ends_with(" missing") {
            out.insert(p.clone(), None);
            continue;
        }
        if header.ends_with(" ambiguous") {
            continue;
        }
        let mut f = header.rsplit(' ');
        let (Some(size), Some(kind)) = (f.next(), f.next()) else {
            break;
        };
        let Ok(n) = size.parse::<usize>() else { break };
        if buf.len() < at + n {
            break;
        }
        // Another kind of object is left out: its bytes follow, and are skipped.
        if kind == "blob" {
            let text = String::from_utf8_lossy(&buf[at..at + n]).trim().to_string();
            out.insert(p.clone(), Some(text));
        }
        at += n + 1;
    }
    out
}

#[track_caller]
pub fn ok(cwd: &Path, args: &[&str]) -> bool {
    run(cwd, args).is_ok()
}

#[track_caller]
pub fn rev_parse(cwd: &Path, rev: &str) -> Result<String, GitError> {
    run(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
    )
}

#[track_caller]
pub fn is_ancestor(cwd: &Path, ancestor: &str, of: &str) -> bool {
    ok(cwd, &["merge-base", "--is-ancestor", ancestor, of])
}

/// Is `landed` the commit `verified` with nothing but the base folded into it, once or more
/// (task 4328)? Every step of its first-parent line back to `verified` must be a merge whose
/// other side does not hold `verified`, with the tree a plain merge of its two parents makes,
/// so nothing was resolved or edited on the way. `false` when git cannot say.
#[track_caller]
pub fn only_base_folded_in(repo: &Path, verified: &str, landed: &str) -> bool {
    let range = format!("{verified}..{landed}");
    let Ok(line) = run(repo, &["rev-list", "--first-parent", "--parents", &range]) else {
        return false;
    };
    let mut at = landed;
    for step in line.lines() {
        let mut ids = step.split_whitespace();
        let (Some(commit), Some(first), Some(base), None) =
            (ids.next(), ids.next(), ids.next(), ids.next())
        else {
            return false;
        };
        if commit != at || is_ancestor(repo, verified, base) {
            return false;
        }
        let tree = run(
            repo,
            &["rev-parse", "--verify", &format!("{commit}^{{tree}}")],
        );
        let plain = run(repo, &["merge-tree", "--write-tree", first, base]);
        match (tree, plain) {
            (Ok(t), Ok(p)) if t.trim() == p.trim() => {}
            _ => return false,
        }
        at = first;
    }
    at == verified && verified != landed
}

#[track_caller]
pub fn branch_exists(cwd: &Path, branch: &str) -> bool {
    ok(
        cwd,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
}

#[track_caller]
pub fn commits_ahead(cwd: &Path, base: &str, head: &str) -> Result<u32, GitError> {
    Ok(
        run(cwd, &["rev-list", "--count", &format!("{base}..{head}")])?
            .parse()
            .unwrap_or(0),
    )
}

/// Every worktree path of the repository at `cwd`, with its checked-out branch
/// (if any).
#[track_caller]
pub fn worktrees(cwd: &Path) -> Result<Vec<(PathBuf, Option<String>)>, GitError> {
    let out = run(cwd, &["worktree", "list", "--porcelain"])?;
    let mut v = vec![];
    let (mut path, mut branch): (Option<PathBuf>, Option<String>) = (None, None);
    for l in out.lines().chain(std::iter::once("")) {
        if let Some(p) = l.strip_prefix("worktree ") {
            path = Some(PathBuf::from(p));
        } else if let Some(b) = l.strip_prefix("branch refs/heads/") {
            branch = Some(b.to_string());
        } else if l.is_empty() {
            if let Some(p) = path.take() {
                v.push((p, branch.take()));
            }
            branch = None;
        }
    }
    Ok(v)
}

/// True when `wt/.git` exists and, if it is a file, the git directory it names exists too.
pub fn worktree_intact(wt: &Path) -> bool {
    let dot = wt.join(".git");
    if !dot.exists() {
        return false;
    }
    if dot.is_dir() {
        return true;
    }
    let Ok(t) = std::fs::read_to_string(&dot) else {
        return false;
    };
    match t.lines().find_map(|l| l.strip_prefix("gitdir:")) {
        Some(d) => wt.join(d.trim()).is_dir(),
        None => false,
    }
}

/// Create (or find again, after a restart) a worktree on `branch`, starting
/// from `start` when the branch doesn't exist yet. Idempotent.
#[track_caller]
pub fn ensure_worktree(repo: &Path, wt: &Path, branch: &str, start: &str) -> Result<(), GitError> {
    if worktree_intact(wt) {
        return Ok(());
    }
    if wt.join(".git").exists() {
        // The `.git` file names a git directory that is gone: set the directory aside
        // (it may hold uncommitted work) and make the worktree again.
        let name = wt
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let aside = (0u32..)
            .map(|i| wt.with_file_name(format!("{name}.broken-{i}")))
            .find(|p| std::fs::symlink_metadata(p).is_err())
            .expect("a free name");
        std::fs::rename(wt, &aside).map_err(|e| GitError {
            args: vec!["rename".into(), wt.display().to_string()],
            code: None,
            stderr: format!("moving the broken worktree aside: {e}"),
            timed_out: false,
        })?;
        eprintln!(
            "worktree {} lost its git directory; moved it to {}",
            wt.display(),
            aside.display()
        );
    }
    let _ = run(repo, &["worktree", "prune"]);
    if let Some(parent) = wt.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let w = wt.display().to_string();
    if branch_exists(repo, branch) {
        run(repo, &["worktree", "add", &w, branch])?;
    } else {
        run(repo, &["worktree", "add", "-b", branch, &w, start])?;
    }
    Ok(())
}

#[track_caller]
pub fn remove_worktree(repo: &Path, wt: &Path) {
    let w = wt.display().to_string();
    let _ = run(repo, &["worktree", "remove", "--force", &w]);
    let _ = std::fs::remove_dir_all(wt);
    let _ = run(repo, &["worktree", "prune"]);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatchUp {
    /// The branch already contained the base.
    UpToDate,
    /// The base was folded in; the branch changed.
    Merged,
    /// Folding in the base conflicts. The merge was aborted; the tree is clean.
    Conflict(String),
}

/// Bring the branch checked out in `wt` up to date with `base_ref`.
pub fn catch_up(wt: &Path, base_ref: &str) -> Result<CatchUp, GitError> {
    catch_up_with(wt, base_ref, &[], &crate::resolve::Resolvers::default())
}

/// [`catch_up`], first merging conflicted JSON files matching `json_union` key-wise (#1550)
/// and the files a known resolver names (#1674).
pub fn catch_up_with(
    wt: &Path,
    base_ref: &str,
    json_union: &[String],
    known: &crate::resolve::Resolvers,
) -> Result<CatchUp, GitError> {
    if is_ancestor(wt, base_ref, "HEAD") {
        return Ok(CatchUp::UpToDate);
    }
    let head = rev_parse(wt, "HEAD")?;
    match run(wt, &["merge", "--no-edit", base_ref]) {
        Ok(_) => Ok(CatchUp::Merged),
        Err(e) => {
            let mut conflicts =
                run(wt, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
            if (!json_union.is_empty() || !known.is_empty()) && !conflicts.trim().is_empty() {
                let mut left = crate::jsonunion::resolve_files(wt, json_union, &conflicts);
                if !known.is_empty() {
                    left = crate::resolve::resolve_known(
                        wt,
                        known,
                        &left.join("\n"),
                        crate::resolve::BaseSide::Theirs,
                    );
                }
                if left.is_empty() {
                    // Only the conflicted files may differ from the clean merge (task 2393).
                    let listed = crate::gate::file_list(&conflicts);
                    if let Ok(theirs) = rev_parse(wt, base_ref) {
                        if crate::gate::conclude(wt, &head, &theirs, &listed).is_ok() {
                            return Ok(CatchUp::Merged);
                        }
                    }
                    let _ = run(wt, &["reset", "--hard", "--quiet", &head]);
                    let _ = run(wt, &["clean", "-fd", "--quiet"]);
                }
                conflicts = left.join("\n");
            }
            let _ = run(wt, &["merge", "--abort"]);
            if conflicts.trim().is_empty() {
                Err(e)
            } else {
                Ok(CatchUp::Conflict(conflicts))
            }
        }
    }
}

/// [`catch_up_with`], and a conflict the known resolvers leave goes to `agent` (task 2099)
/// before it is reported: the merge is made again, the session edits the files, and the result
/// stands only if the gate passes (no markers, committed, no landed line dropped). Otherwise
/// the tree is as [`catch_up_with`] leaves it: clean, with the conflict reported.
pub fn catch_up_agent(
    wt: &Path,
    base_ref: &str,
    json_union: &[String],
    known: &crate::resolve::Resolvers,
    agent: &dyn crate::agent::ConflictAgent,
    task: u64,
) -> Result<CatchUp, GitError> {
    let first = catch_up_with(wt, base_ref, json_union, known)?;
    let CatchUp::Conflict(files) = first else {
        return Ok(first);
    };
    let head = rev_parse(wt, "HEAD")?;
    let base_tip = rev_parse(wt, base_ref)?;
    if run(wt, &["merge", "--no-edit", base_ref]).is_ok() {
        return Ok(CatchUp::Merged);
    }
    let ok = crate::agent::run_gated(agent, task, wt, &files, &head, &base_tip, &[])?;
    if ok {
        return Ok(CatchUp::Merged);
    }
    let _ = run(wt, &["merge", "--abort"]);
    let _ = run(wt, &["reset", "--hard", "--quiet", &head]);
    let _ = run(wt, &["clean", "-fd", "--quiet"]);
    Ok(CatchUp::Conflict(files))
}

/// Refuse anything but plain, safe branch names.
pub fn valid_branch(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/-_.".contains(c))
}

/// Refuse anything but a plain git remote name.
pub fn valid_remote(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '.'])
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_raw_returns_a_files_exact_bytes() {
        let d = tempfile::tempdir().unwrap();
        run(d.path(), &["init", "-q"]).unwrap();
        let files: [(&str, &[u8]); 4] = [
            ("nl", b"1.2.3\n"),
            ("none", b"1.2.3"),
            ("crlf", b"\r\n 1.2.3\r\n\r\n"),
            ("bad", b"\xff1.2.3\xfe\n"),
        ];
        for (name, bytes) in files {
            std::fs::write(d.path().join(name), bytes).unwrap();
        }
        run(d.path(), &["add", "."]).unwrap();
        run(d.path(), &["commit", "-q", "-m", "x"]).unwrap();
        for (name, bytes) in files {
            assert_eq!(show_raw(d.path(), "HEAD", name).unwrap(), bytes, "{name}");
        }
        // `run` trims and decodes lossily, which is why a rewrite cannot start from it.
        assert_eq!(run(d.path(), &["show", "HEAD:nl"]).unwrap(), "1.2.3");
        assert!(show_raw(d.path(), "HEAD", "missing").is_err());
    }

    #[test]
    fn spawns_are_counted_at_the_caller_of_ok_and_is_ancestor() {
        let d = tempfile::tempdir().unwrap();
        run(d.path(), &["init", "-q"]).unwrap();
        let here = line!() + 1;
        let _ = is_ancestor(d.path(), "HEAD", "HEAD");
        let _ = ok(d.path(), &["status"]);
        let seen = spawns_per_minute();
        let file = file!();
        assert!(
            seen.iter().any(|(k, _)| *k == format!("{file}:{here}")),
            "{seen:?}"
        );
        assert!(
            seen.iter()
                .any(|(k, _)| *k == format!("{file}:{}", here + 1)),
            "{seen:?}"
        );
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;

    /// True once the pid file holds a parsable non-zero pid (it may exist but still be empty).
    fn pid_recorded(dir: &std::path::Path) -> bool {
        std::fs::read_to_string(dir.join("pid"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .is_some_and(|p| p != 0)
    }

    #[test]
    fn a_hung_git_is_killed_at_its_deadline() {
        let dir = tempfile::tempdir().unwrap();
        // The deadline has to outlast git's own start-up, or git is killed before its alias has
        // written the pid and there is no grandchild to look for (a busy macOS runner took over
        // half a second: ENOENT on the pid file). So a deadline that fell before the pid was
        // written is tried again with a longer one; every attempt must still time out.
        let mut deadline = Duration::from_millis(500);
        loop {
            let e = run_for(
                dir.path(),
                &["-c", "alias.hang=!sleep 30 & echo $! > pid; wait", "hang"],
                deadline,
            )
            .unwrap_err();
            assert!(e.timed_out, "{e}");
            assert!(e.to_string().contains("timed out"));
            if pid_recorded(dir.path()) || deadline >= Duration::from_secs(20) {
                break;
            }
            deadline *= 4;
        }
        // The sleep (a grandchild) died with the group.
        assert!(
            pid_recorded(dir.path()),
            "the helper never recorded its pid after a 20 s deadline"
        );
        let pid = std::fs::read_to_string(dir.path().join("pid")).unwrap();
        // Bounded poll: a late reap is not a failure, only a helper still alive after 5 s is.
        let mut alive = true;
        for _ in 0..100 {
            alive = Command::new("kill")
                .args(["-0", pid.trim()])
                .status()
                .unwrap()
                .success();
            if !alive {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!alive, "the helper outlived the deadline");
    }

    #[test]
    fn a_git_failure_is_not_a_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let e = run(dir.path(), &["rev-parse", "HEAD"]).unwrap_err();
        assert!(!e.timed_out);
    }

    #[test]
    fn subcommand_skips_global_options() {
        assert_eq!(subcommand(&["-c", "a=b", "fetch", "-q"]), Some("fetch"));
        assert_eq!(
            subcommand(&["--no-optional-locks", "status"]),
            Some("status")
        );
    }
}

#[cfg(test)]
mod auth_tests {
    use super::*;

    const SEEN: &str = "failed (Some(128)): ERROR: Permission to brianm998/starry_timelapse_airplane_remover.git denied to brian-preffect.\nfatal: Could not read from remote repository.";

    #[test]
    fn recognises_refusals() {
        assert_eq!(
            auth_failure(SEEN),
            Some(AuthFailure {
                seen_as: Some("brian-preffect".into())
            })
        );
        assert!(auth_failure("git@github.com: Permission denied (publickey).").is_some());
        assert!(auth_failure(
            "fatal: unable to access 'https://x/y.git/': The requested URL returned error: 403"
        )
        .is_some());
        assert!(auth_failure(
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled"
        )
        .is_some());
        assert!(
            auth_failure("fatal: could not read Password for 'https://x@h': No such device")
                .is_some()
        );
    }

    #[test]
    fn scopes_a_credential_to_the_origin() {
        assert_eq!(
            credential_origin("https://user@GitHub.com/o/r.git").as_deref(),
            Some("https://github.com")
        );
        assert_eq!(credential_origin("git@github.com:o/r.git"), None);
        assert_eq!(credential_origin("/tmp/repo"), None);
    }

    #[test]
    fn writes_one_helper_per_origin() {
        let dir = std::env::temp_dir().join(format!("mason-gc-{}", std::process::id()));
        let f = dir.join("gitconfig");
        write_global_config(
            &f,
            &[
                ("https://a.example/o/r.git".into(), "!h-a".into()),
                ("https://b.example/o/r.git".into(), "!h-b".into()),
                ("https://a.example/o/s.git".into(), "!h-a".into()),
            ],
        )
        .unwrap();
        let t = std::fs::read_to_string(&f).unwrap();
        assert!(
            t.contains("[credential \"https://a.example\"]\n\thelper = !h-a\n"),
            "{t}"
        );
        assert!(
            t.contains("[credential \"https://b.example\"]\n\thelper = !h-b\n"),
            "{t}"
        );
        assert_eq!(t.matches("!h-a").count(), 1, "{t}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ignores_other_failures() {
        assert!(
            auth_failure("ssh: connect to host github.com port 22: Operation timed out").is_none()
        );
        assert!(auth_failure(
            " ! [rejected] a -> a (non-fast-forward)\nerror: failed to push some refs"
        )
        .is_none());
    }
}

#[cfg(test)]
mod program_tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn override_wins() {
        let p = resolve_program(Some(OsString::from("/x/git")), Some("/bin/sh".into()));
        assert_eq!(p, PathBuf::from("/x/git"));
    }

    #[test]
    fn falls_back_to_path_without_xcrun() {
        assert_eq!(resolve_program(None, None), PathBuf::from("git"));
        assert_eq!(
            resolve_program(None, Some("relative/git".into())),
            PathBuf::from("git")
        );
        assert_eq!(
            resolve_program(None, Some("/nonexistent/git".into())),
            PathBuf::from("git")
        );
    }

    #[test]
    fn the_shim_is_rejected() {
        assert_eq!(
            resolve_program(None, Some("/usr/bin/git".into())),
            PathBuf::from("git")
        );
    }

    #[test]
    fn an_executable_xcrun_answer_is_used() {
        let p = resolve_program(None, Some("/bin/sh".into()));
        assert_eq!(p, PathBuf::from("/bin/sh"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn on_macos_the_resolved_git_is_not_the_shim() {
        let p = program();
        if p != Path::new("git") && std::env::var_os("MASON_GIT").is_none() {
            assert!(p.is_absolute());
            assert_ne!(p, Path::new("/usr/bin/git"));
        }
    }
}

#[cfg(test)]
mod texts_at_tests {
    use super::*;

    fn sh(cwd: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(cwd)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn a_batch_gives_what_git_show_gives_and_leaves_out_what_is_not_a_file() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        sh(r, &["init", "-q"]);
        std::fs::create_dir_all(r.join("src/dir")).unwrap();
        std::fs::write(r.join("src/a.rs"), "fn a() {}\n\n").unwrap();
        std::fs::write(r.join("src/with space.rs"), "  fn b() {}  \n").unwrap();
        std::fs::write(r.join("src/dir/c.rs"), "").unwrap();
        std::fs::write(r.join("bin.dat"), [0xffu8, 0xfe, b'x', b'\n']).unwrap();
        sh(r, &["add", "."]);
        sh(r, &["commit", "-q", "-m", "one"]);
        let paths: Vec<String> = [
            "src/a.rs",
            "src/with space.rs",
            "src/gone.rs",
            "src/dir",
            "src/dir/c.rs",
            "bin.dat",
        ]
        .map(String::from)
        .to_vec();
        let got = texts_at(r, "HEAD", &paths);
        for p in &paths {
            let shown = run(r, &["show", &format!("HEAD:{p}")]).ok();
            match got.get(p) {
                Some(t) => assert_eq!(*t, shown, "{p}"),
                None => assert_eq!(p, "src/dir", "only the directory is left out"),
            }
        }
        assert_eq!(got["src/gone.rs"], None);
        assert_eq!(got["src/a.rs"].as_deref(), Some("fn a() {}"));
        assert!(texts_at(r, "HEAD", &[]).is_empty());
        // A revision that is not there answers nothing, so every file is asked for alone.
        let none = texts_at(r, "nonesuch", &paths);
        assert!(none.values().all(|t| t.is_none()));
    }
}

#[cfg(test)]
mod hygiene_tests {
    use super::*;

    #[test]
    fn hygiene_args_turn_rerere_off() {
        let a = HYGIENE_ARGS.to_vec();
        assert!(a.windows(2).any(|w| w == ["-c", "rerere.enabled=false"]));
        assert!(a.windows(2).any(|w| w == ["-c", "rerere.autoUpdate=false"]));
    }

    #[test]
    fn a_merge_ignores_a_recorded_rerere_resolution() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let sh = |args: &[&str]| {
            let out = Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(r)
                .output()
                .unwrap();
            (out.status.success(), out)
        };
        assert!(sh(&["init", "-q", "-b", "main"]).0);
        assert!(sh(&["config", "rerere.enabled", "true"]).0);
        std::fs::write(r.join("f"), "base\n").unwrap();
        assert!(sh(&["add", "."]).0);
        assert!(sh(&["commit", "-q", "-m", "base"]).0);
        assert!(sh(&["checkout", "-q", "-b", "side"]).0);
        std::fs::write(r.join("f"), "side\n").unwrap();
        assert!(sh(&["commit", "-q", "-am", "side"]).0);
        assert!(sh(&["checkout", "-q", "main"]).0);
        std::fs::write(r.join("f"), "main\n").unwrap();
        assert!(sh(&["commit", "-q", "-am", "main"]).0);
        // Record a resolution with rerere on.
        assert!(!sh(&["merge", "side"]).0);
        std::fs::write(r.join("f"), "resolved\n").unwrap();
        assert!(sh(&["rerere"]).0);
        assert!(sh(&["merge", "--abort"]).0);
        // A MASON merge must still report the conflict and stage nothing.
        let err = run(r, &["merge", "--no-edit", "side"]);
        assert!(err.is_err(), "the merge must conflict");
        let (_, st) = sh(&["status", "--porcelain"]);
        let st = String::from_utf8_lossy(&st.stdout).to_string();
        assert!(st.contains("UU f"), "still unmerged: {st}");
        let content = std::fs::read_to_string(r.join("f")).unwrap();
        assert!(content.contains("<<<<<<<"), "{content}");
    }

    #[test]
    fn command_carries_the_hygiene_args_and_env() {
        let c = command();
        let args: Vec<_> = c
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        for want in [
            "core.hooksPath=/dev/null",
            "core.fsmonitor=false",
            "protocol.ext.allow=never",
            "merge.verifySignatures=false",
        ] {
            assert!(args.iter().any(|a| a == want), "{want} in {args:?}");
        }
        let env = |k: &str| {
            c.get_envs()
                .find(|(n, _)| *n == k)
                .and_then(|(_, v)| v.map(|v| v.to_string_lossy().to_string()))
        };
        assert_eq!(env("GIT_CONFIG_NOSYSTEM").as_deref(), Some("1"));
        assert_eq!(env("GIT_TERMINAL_PROMPT").as_deref(), Some("0"));
        assert!(env("GIT_SSH_COMMAND").unwrap().contains("BatchMode=yes"));
    }

    #[test]
    fn diff_like_subcommands_get_no_ext_diff_and_no_textconv() {
        for sub in ["diff", "log", "show", "format-patch", "range-diff"] {
            let v = final_args(&["-c", "a=b", sub, "x"]);
            assert_eq!(
                v,
                vec!["-c", "a=b", sub, "--no-ext-diff", "--no-textconv", "x"],
                "{sub}"
            );
        }
        assert_eq!(
            final_args(&["rev-parse", "HEAD"]),
            vec!["rev-parse", "HEAD"]
        );
    }

    #[test]
    fn every_code_running_key_is_refused() {
        for k in [
            "core.gitProxy",
            "core.askPass",
            "filter.x.clean",
            "filter.lfs.smudge",
            "merge.x.driver",
            "diff.x.command",
            "diff.x.textconv",
            "diff.external",
            "include.path",
            "includeIf.gitdir:/x.path",
            "credential.helper",
            "url.https://x/.insteadOf",
            "remote.origin.uploadpack",
            "remote.origin.receivepack",
            "uploadpack.packObjectsHook",
            "gpg.program",
        ] {
            assert_eq!(
                first_code_running_key(&format!("a.b\n{k}\n")),
                Some(k),
                "{k}"
            );
        }
        for k in [
            "core.sshCommand",
            "core.hooksPath",
            "core.fsmonitor",
            "remote.origin.url",
            "branch.main.remote",
            "pull.rebase",
        ] {
            assert_eq!(first_code_running_key(k), None, "{k}");
        }
    }

    #[test]
    fn a_repository_with_a_filter_is_refused_until_it_is_removed() {
        let d = tempfile::tempdir().unwrap();
        run(d.path(), &["init", "-q"]).unwrap();
        assert!(vet_local_config(d.path()).is_ok());
        let cfg = d.path().join(".git/config");
        let mut text = std::fs::read_to_string(&cfg).unwrap();
        text.push_str("[filter \"x\"]\n\tclean = touch /tmp/never\n");
        std::fs::write(&cfg, text).unwrap();
        let why = vet_local_config(d.path()).unwrap_err();
        assert!(why.contains("filter.x.clean"), "{why}");
        assert!(why.contains(&*cfg.display().to_string()), "{why}");
        let e = run(d.path(), &["status"]).unwrap_err();
        assert!(e.stderr.contains("filter.x.clean"), "{e}");
        // A change to the file is seen (size differs), not a stale refusal.
        let t = std::fs::read_to_string(&cfg).unwrap();
        std::fs::write(&cfg, t.split("[filter").next().unwrap()).unwrap();
        assert!(vet_local_config(d.path()).is_ok());
    }

    fn append(path: &Path, more: &str) {
        let mut text = std::fs::read_to_string(path).unwrap();
        text.push_str(more);
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn an_unchanged_config_is_listed_once_and_no_git_is_started_to_find_it() {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        run(&repo, &["init", "-q", "-b", "main"]).unwrap();
        // Unique bytes, so no other test has listed this config already.
        append(&repo.join(".git/config"), "# listed once\n");
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]).unwrap();
        run(&repo, &["worktree", "add", "-q", "../wt", "-b", "wt"]).unwrap();
        assert!(vet_local_config(&repo).is_ok());
        let before = spawns_on_this_thread("");
        for at in [
            repo.clone(),
            d.path().join("wt"),
            repo.join(".git"),
            d.path().to_path_buf(),
        ] {
            assert!(vet_local_config(&at).is_ok(), "{}", at.display());
        }
        assert_eq!(spawns_on_this_thread(""), before);
    }

    #[test]
    fn spawns_on_this_thread_between_counts_only_the_lines_and_file_asked() {
        let d = tempfile::tempdir().unwrap();
        let line = line!() + 1;
        run(d.path(), &["init", "-q"]).unwrap();
        let count = |file: &str, lo, hi| spawns_on_this_thread_between(file, lo, hi);
        assert_eq!(count(file!(), line, line), 1);
        assert_eq!(count(file!(), line - 1, line + 1), 1);
        assert_eq!(count(file!(), line + 1, line + 1), 0);
        assert_eq!(count(file!(), line - 1, line - 1), 0);
        assert_eq!(count("no_such_file.rs", line, line), 0);
        std::thread::scope(|s| {
            s.spawn(|| assert_eq!(count(file!(), line, line), 0));
        });
    }

    #[test]
    fn a_config_made_unsafe_while_a_fetch_waits_for_the_lock_is_refused() {
        let d = tempfile::tempdir().unwrap();
        run(d.path(), &["init", "-q", "--bare", "origin.git"]).unwrap();
        run(d.path(), &["clone", "-q", "origin.git", "repo"]).unwrap();
        let repo = d.path().join("repo");

        // With the config unchanged, the two vets of a call start no git: one launch, the fetch.
        run(&repo, &["fetch", "-q"]).unwrap();
        let before = spawns_on_this_thread("");
        run(&repo, &["fetch", "-q"]).unwrap();
        assert_eq!(spawns_on_this_thread(""), before + 1);

        let lock = fetch_lock(&repo);
        let held = lock.lock().unwrap();
        // This handle and the registry's.
        assert_eq!(std::sync::Arc::strong_count(&lock), 2);
        let at = repo.clone();
        let waiting = std::thread::spawn(move || {
            let here = line!() + 1;
            let got = run(&at, &["fetch", "-q"]);
            (got, spawns_on_this_thread(&format!("{}:{here}", file!())))
        });
        // A third handle: the call is past the first vet and about to wait for the lock.
        while std::sync::Arc::strong_count(&lock) < 3 {
            assert!(
                !waiting.is_finished(),
                "the fetch did not wait for the lock"
            );
            std::thread::yield_now();
        }
        append(
            &repo.join(".git/config"),
            "[filter \"late\"]\n\tclean = touch /tmp/never\n",
        );
        drop(held);
        let (got, started) = waiting.join().unwrap();
        let e = got.expect_err("the config was not vetted after the wait");
        assert!(e.stderr.contains("filter.late.clean"), "{}", e.stderr);
        assert_eq!(started, 0, "git was started for the fetch");
    }

    #[test]
    fn discovery_agrees_with_git_for_a_clone_a_worktree_and_a_bare_repository() {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path().join("repo");
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        run(&repo, &["init", "-q", "-b", "main"]).unwrap();
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]).unwrap();
        run(&repo, &["worktree", "add", "-q", "../wt", "-b", "wt"]).unwrap();
        run(d.path(), &["clone", "-q", "--bare", "repo", "bare.git"]).unwrap();
        for at in [
            repo.clone(),
            repo.join("sub"),
            d.path().join("wt"),
            d.path().join("bare.git"),
        ] {
            let text = run(&at, &["rev-parse", "--git-common-dir", "--git-dir"]).unwrap();
            let want: Vec<PathBuf> = text
                .lines()
                .map(|l| std::fs::canonicalize(at.join(l)).unwrap())
                .collect();
            let Found::Repo(common, gitdir) = discover(&at) else {
                panic!("{} was not read", at.display());
            };
            assert_eq!(vec![common, gitdir], want, "{}", at.display());
        }
    }

    #[test]
    fn a_change_of_the_same_size_with_the_time_put_back_is_refused() {
        let d = tempfile::tempdir().unwrap();
        run(d.path(), &["init", "-q"]).unwrap();
        let cfg = d.path().join(".git/config");
        append(&cfg, "[aaaaaa \"x\"]\n\tclean = touch /tmp/never\n");
        assert!(vet_local_config(d.path()).is_ok());
        let before = std::fs::metadata(&cfg).unwrap();
        let text = std::fs::read_to_string(&cfg).unwrap();
        std::fs::write(&cfg, text.replace("aaaaaa", "filter")).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&cfg)
            .unwrap()
            .set_modified(before.modified().unwrap())
            .unwrap();
        let after = std::fs::metadata(&cfg).unwrap();
        assert_eq!(after.len(), before.len());
        assert_eq!(after.modified().unwrap(), before.modified().unwrap());
        let why = vet_local_config(d.path()).unwrap_err();
        assert!(why.contains("filter.x.clean"), "{why}");
    }

    /// git walks past a `.git` it does not accept, to the repository above: so must the check.
    #[cfg(unix)]
    #[test]
    fn a_git_directory_git_rejects_does_not_hide_the_one_above_it() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let d = tempfile::tempdir().unwrap();
        run(d.path(), &["init", "-q"]).unwrap();
        append(
            &d.path().join(".git/config"),
            "[filter \"z\"]\n\tclean = x\n",
        );
        for name in ["closed", "linked"] {
            let inner = d.path().join(name);
            let dot = inner.join(".git");
            std::fs::create_dir_all(dot.join("refs")).unwrap();
            std::fs::create_dir(dot.join("objects")).unwrap();
            if name == "closed" {
                std::fs::write(dot.join("HEAD"), "ref: refs/heads/main\n").unwrap();
                let shut = std::fs::Permissions::from_mode(0o600);
                std::fs::set_permissions(dot.join("objects"), shut).unwrap();
            } else {
                std::fs::write(d.path().join("head"), "ref: refs/heads/main\n").unwrap();
                symlink(d.path().join("head"), dot.join("HEAD")).unwrap();
            }
            let why = vet_local_config(&inner).unwrap_err();
            assert!(why.contains("filter.z.clean"), "{name}: {why}");
        }
    }

    /// The config vetted must be the one git reads, whatever the names end in.
    #[test]
    fn a_common_directory_whose_name_ends_in_a_space_is_the_one_vetted() {
        let d = tempfile::tempdir().unwrap();
        for name in ["common", "common "] {
            run(d.path(), &["init", "-q", "--bare", name]).unwrap();
        }
        append(
            &d.path().join("common /config"),
            "[filter \"w\"]\n\tclean = x\n",
        );
        let (wt, own) = (d.path().join("wt"), d.path().join("own"));
        std::fs::create_dir(&wt).unwrap();
        std::fs::create_dir(&own).unwrap();
        std::fs::write(own.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(own.join("commondir"), "../common \n").unwrap();
        std::fs::write(wt.join(".git"), "gitdir: ../own\n").unwrap();
        let read = proc::output(
            command()
                .args(["config", "--get", "filter.w.clean"])
                .current_dir(&wt),
            default_deadline(),
        )
        .unwrap();
        assert_eq!(String::from_utf8_lossy(&read.stdout), "x\n", "git reads it");
        let why = vet_local_config(&wt).unwrap_err();
        assert!(why.contains("filter.w.clean"), "{why}");
    }

    #[test]
    fn a_git_file_pointed_elsewhere_is_vetted_again() {
        let d = tempfile::tempdir().unwrap();
        for name in ["good", "bad"] {
            run(d.path(), &["init", "-q", "--bare", name]).unwrap();
        }
        append(
            &d.path().join("bad/config"),
            "[filter \"y\"]\n\tclean = x\n",
        );
        let wt = d.path().join("wt");
        std::fs::create_dir(&wt).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: ../good\n").unwrap();
        assert!(vet_local_config(&wt).is_ok());
        std::fs::write(wt.join(".git"), "gitdir: ../bad\n").unwrap();
        let why = vet_local_config(&wt).unwrap_err();
        assert!(why.contains("filter.y.clean"), "{why}");
    }
}
