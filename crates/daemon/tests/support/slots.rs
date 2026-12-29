// SPDX-License-Identifier: GPL-3.0-or-later
//! A counting lock shared by every process on the machine: `limit` lock files under one
//! directory, each taken with `flock`. A scratch world holds one for as long as it lives.
//! The kernel drops a lock when its process dies, so a killed test run leaves nothing stale.
//!
//! The slots are shared fairly between the runs that want them. A process that holds
//! or waits for a slot also holds a presence lock (`procs/<pid>.lock`), in which it says which
//! run it belongs to ([`identify_from_env`]), how many slots it holds and whether it waits for one. No
//! run takes more than its share: `limit` divided by the runs present, rounded up. A process
//! with no run name, or of an older build (an empty presence file), is a run of its own.
//! A landing batch's run goes first (#4337): while one waits, it takes the free slots up to half
//! of `limit`, and another run takes a new one only when it holds none.
//! Without that, one test binary with many threads re-took every slot the moment it came
//! free (its threads polled far more often than another binary's few), and the other
//! binaries' tests sat idle until their patience ran out, holding their suites' test-suite
//! slots the whole time.
//!
//! In one process only one thread waits to look at the lock files. The [`take`]s queue up, first
//! come first served, and the others sleep on a condvar of their own until they are at the head.
//! On the whole machine only one of those heads looks: the holder of the looker's role, a lock on
//! `looker.lock`. It looks every [`LOOK_EMPTY`] (a process holding nothing) or [`LOOK_HOLDING`].
//! The others sleep in the kernel, each with a helper thread in a blocking `flock` on that file,
//! so their patience still runs out on time, and the kernel hands the role on when the looker
//! gets its slot, gives up or is killed. A looker at its share or yielding passes the role on.
//! Without the role every waiting process looked for itself, and each look opens one file per
//! process present: with a process per test, that filled the machine with system CPU.
//! A blocking `flock` cannot do the looking itself: it waits for one file of the `limit`, not for
//! any of them, and it cannot see this process's share grow when another process goes. A slot
//! this process lets go wakes its head at once.
//!
//! A process that lets go a slot at or above an even split ([`yields`]) leaves it alone for
//! [`YIELD`], longer than other processes' looks are apart, so that when `limit` does not
//! divide evenly the odd slots move round instead of staying with whoever had them first.
//! The slot and presence files are the same as older builds use, and both kinds may run at once
//! (an older build takes no role and looks for itself).

use nix::fcntl::{Flock, FlockArg};
use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How often the looker looks while its process holds no slot, and while it does.
const LOOK_EMPTY: Duration = Duration::from_millis(25);
const LOOK_HOLDING: Duration = Duration::from_millis(50);
/// How long this process leaves a slot it let go to the others (see [`yields`]).
const YIELD: Duration = Duration::from_millis(100);
/// How long a process that found itself at its share leaves the role alone, unless it lets a slot
/// go: it only has to notice that its share grew because another process went.
const PASS: Duration = Duration::from_millis(250);

/// Which run this process belongs to, and whether it is a landing batch's run before the landing.
struct Identity {
    run: String,
    landing: bool,
    cap: usize,
}

static IDENTITY: std::sync::OnceLock<Identity> = std::sync::OnceLock::new();

fn own_run(pid: &str) -> String {
    format!("pid:{pid}")
}

fn identity() -> &'static Identity {
    IDENTITY.get_or_init(|| Identity {
        run: own_run(&std::process::id().to_string()),
        landing: false,
        cap: usize::MAX,
    })
}

/// Only the shared scratch pool uses the suite environment. Isolated slot tests
/// use their own limits and default to a separate run per process.
pub fn identify_from_env(cap: usize) {
    use mason_daemon::testrun::{LANDING_ENV, RUN_ENV};
    IDENTITY.get_or_init(|| Identity {
        run: std::env::var(RUN_ENV)
            .ok()
            .filter(|r| !r.is_empty())
            .map(|r| format!("run:{}", r.replace(['\t', '\n'], " ")))
            .unwrap_or_else(|| own_run(&std::process::id().to_string())),
        landing: std::env::var(LANDING_ENV).is_ok_and(|v| v == "1"),
        cap,
    });
}

/// The most a waiting landing run takes ahead of the others.
fn half(limit: usize) -> usize {
    (limit / 2).max(1)
}

/// What one process present says in its presence file.
struct Record {
    run: String,
    landing: bool,
    held: usize,
    waiting: bool,
    cap: usize,
}

impl Record {
    fn encode(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\n",
            self.run,
            u8::from(self.landing),
            self.held,
            u8::from(self.waiting),
            self.cap
        )
    }

    fn decode(text: &str) -> Option<Record> {
        let mut it = text.lines().next()?.split('\t');
        Some(Record {
            run: it.next().filter(|r| !r.is_empty())?.to_string(),
            landing: it.next()? == "1",
            held: it.next()?.parse().ok()?,
            waiting: it.next()? == "1",
            cap: it.next()?.parse().ok()?,
        })
    }
}

/// How one run stands among those present.
struct Standing {
    runs: usize,
    /// Slots the run holds, over all its processes.
    held: usize,
    /// Another run that is a landing's waits and holds less than [`half`].
    landing_waits: bool,
}

fn standing(records: &[Record], run: &str, limit: usize) -> Standing {
    // Per run: total held, landing flag, priority target of waiting processes.
    let mut runs: HashMap<&str, (usize, bool, usize)> = HashMap::new();
    for r in records {
        let e = runs.entry(&r.run).or_default();
        e.0 += r.held;
        e.1 |= r.landing;
        if r.waiting {
            e.2 = e.2.max(r.cap.min(half(limit)));
        }
    }
    Standing {
        runs: runs.len().max(1),
        held: runs.get(run).map_or(0, |e| e.0),
        landing_waits: runs
            .iter()
            .any(|(name, (held, landing, waiting))| *name != run && *landing && *held < *waiting),
    }
}

/// Whether a run that now holds `own` of `limit` slots, one just let go, leaves it to the
/// other runs for a moment: only if others are present and it already has an even
/// split, rounded down.
pub fn yields(own: usize, limit: usize, procs: usize) -> bool {
    procs > 1 && own >= limit / procs
}

/// One held slot; dropping it releases the lock and this process's claim on it.
pub struct Held {
    dir: PathBuf,
    id: u64,
    limit: usize,
    lock: Option<Flock<File>>,
}

impl Held {
    /// Take this slot out of the hang watchdog's sight, for a slot a whole test process holds
    /// on purpose for as long as it runs.
    pub fn unwatch(&self) {
        let id = self.id;
        watched().retain(|w| w.id != id);
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.unwatch();
        // Unlock before the head of the queue is woken, so that it finds the slot free.
        drop(self.lock.take());
        let mut st = state();
        let s = entry(&mut st, &self.dir);
        s.own = s.own.saturating_sub(1);
        s.released += 1;
        s.pass_until = None;
        publish(s);
        let held = s.siblings_hold + s.own;
        let landing_short = identity().landing && held < half(self.limit);
        if !landing_short && yields(held, self.limit, s.runs_seen) {
            s.yield_until = Some(Instant::now() + YIELD);
        }
        s.wake_head();
        drop(st);
        leave(&self.dir);
    }
}

/// Open a lock file for `flock`, which needs no write access: another user's file (the
/// pipeline's node jobs and an interactive session share this directory on one machine under
/// different accounts) opens read-only. A file that does not exist yet is created writable
/// by everybody, so whoever comes first does not lock the rest out.
fn open_lock(path: &Path) -> Option<File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    // Writable when we may, so a slot taken through it can record its holder.
    if let Ok(f) = OpenOptions::new().read(true).write(true).open(path) {
        return Some(f);
    }
    if let Ok(f) = OpenOptions::new().read(true).open(path) {
        return Some(f);
    }
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o666)
        .open(path)
        .ok()?;
    // The creating process's umask may have narrowed the mode.
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666));
    Some(f)
}

/// Create `dir` (and parents) open to every user, for the same reason.
fn make_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let fresh = !dir.exists();
    std::fs::create_dir_all(dir)?;
    if fresh {
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o777));
    }
    Ok(())
}

/// This process's standing in one slot directory.
#[derive(Default)]
struct DirState {
    /// Slots this process holds.
    own: usize,
    /// Held slots, waiting `take`s and `Presence` guards. The presence lock is held while
    /// this is above zero.
    users: usize,
    presence: Option<Flock<File>>,
    /// The `take`s waiting here, oldest first, each with the condvar it sleeps on.
    queue: VecDeque<(u64, Arc<Condvar>)>,
    /// Slots this process has let go, ever: a head that sees it move looks again at once.
    released: u64,
    yield_until: Option<Instant>,
    /// Runs present at the last look.
    runs_seen: usize,
    /// Slots the other processes of this run held at the last look.
    siblings_hold: usize,
    /// The looker's role, held by the head of the queue only.
    role: Option<Flock<File>>,
    /// A helper thread of this process is blocked waiting for the role.
    asking: bool,
    /// Until when this process, at its share, leaves the role to the others.
    pass_until: Option<Instant>,
}

impl DirState {
    fn wake_head(&self) {
        if let Some((_, cv)) = self.queue.front() {
            cv.notify_one();
        }
    }
}

/// Write what this process holds and waits for into its presence file. Best effort: without it
/// the others count this process as a run of its own holding nothing.
fn publish(s: &DirState) {
    use std::os::unix::fs::FileExt;
    let Some(lock) = &s.presence else {
        return;
    };
    let me = identity();
    let text = Record {
        run: me.run.clone(),
        cap: me.cap,
        landing: me.landing,
        held: s.own,
        waiting: !s.queue.is_empty(),
    }
    .encode();
    let f: &File = lock;
    // Written over and then cut, so a reader never finds the file empty.
    let _ = f.write_all_at(text.as_bytes(), 0);
    let _ = f.set_len(text.len() as u64);
}

static STATE: Mutex<Option<HashMap<PathBuf, DirState>>> = Mutex::new(None);

fn state() -> MutexGuard<'static, Option<HashMap<PathBuf, DirState>>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn entry<'a>(st: &'a mut Option<HashMap<PathBuf, DirState>>, dir: &Path) -> &'a mut DirState {
    st.get_or_insert_with(HashMap::new)
        .entry(dir.to_path_buf())
        .or_default()
}

/// Counts this process as present in a slot directory until it is dropped, even while it
/// holds no slot, so the processes that do hold them leave it its share.
pub struct Presence {
    dir: PathBuf,
}

impl Drop for Presence {
    fn drop(&mut self) {
        leave(&self.dir);
    }
}

/// Be present in `dir` (see [`Presence`]).
pub fn join(dir: &Path) -> Presence {
    enter(dir);
    Presence {
        dir: dir.to_path_buf(),
    }
}

fn enter(dir: &Path) {
    let mut st = state();
    let s = entry(&mut st, dir);
    s.users += 1;
    if s.presence.is_none() {
        s.presence = take_presence(dir);
        publish(s);
    }
}

fn leave(dir: &Path) {
    let mut st = state();
    let s = entry(&mut st, dir);
    s.users = s.users.saturating_sub(1);
    if s.users == 0 && s.presence.take().is_some() {
        let _ = std::fs::remove_file(presence_path(dir));
    }
}

fn procs_dir(dir: &Path) -> PathBuf {
    dir.join("procs")
}

fn presence_path(dir: &Path) -> PathBuf {
    procs_dir(dir).join(format!("{}.lock", std::process::id()))
}

/// Lock this process's presence file. Another process sweeping stale files may unlink it
/// between our open and our lock, so the lock counts only if the path still names the file
/// we locked; otherwise open it again. `None` only if the directory is unusable, and then
/// this process is not counted: it still gets slots, others just keep no share for it.
fn take_presence(dir: &Path) -> Option<Flock<File>> {
    make_dir(&procs_dir(dir)).ok()?;
    let path = presence_path(dir);
    for _ in 0..8 {
        let file = open_lock(&path)?;
        let lock = Flock::lock(file, FlockArg::LockExclusiveNonblock).ok()?;
        let ours = lock.metadata().ok().map(|m| m.ino());
        let named = std::fs::metadata(&path).ok().map(|m| m.ino());
        if ours.is_some() && ours == named {
            return Some(lock);
        }
    }
    None
}

/// How many processes are present in `dir`, this one included when it is. A presence file
/// nobody holds belongs to a process that has gone, and is removed.
pub fn present(dir: &Path) -> usize {
    census(dir).len()
}

/// What each process present in `dir` says of itself.
fn census(dir: &Path) -> Vec<Record> {
    let mut live = vec![];
    let Ok(entries) = std::fs::read_dir(procs_dir(dir)) else {
        return live;
    };
    for e in entries.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some("lock") {
            continue;
        }
        let Ok(f) = OpenOptions::new().read(true).open(&path) else {
            continue;
        };
        // flock locks belong to the open file, so this process's own presence is busy to
        // the probe too.
        match Flock::lock(f, FlockArg::LockExclusiveNonblock) {
            Err(_) => {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                let pid = path.file_stem().and_then(|x| x.to_str()).unwrap_or("?");
                live.push(Record::decode(&text).unwrap_or_else(|| Record {
                    run: own_run(pid),
                    landing: false,
                    held: 0,
                    waiting: false,
                    cap: usize::MAX,
                }));
            }
            Ok(stale) => {
                let _ = std::fs::remove_file(&path);
                drop(stale);
            }
        }
    }
    live
}

/// The most slots one run may hold out of `limit` while `procs` runs want them.
pub fn share(limit: usize, procs: usize) -> usize {
    limit.div_ceil(procs.max(1)).max(1)
}

/// The directory every test binary on this machine shares. `/tmp`, not `$TMPDIR`: the
/// scratch worlds themselves live there, and a per-task TMPDIR would split the count.
pub fn shared_dir() -> PathBuf {
    PathBuf::from("/tmp/mason-test-worlds")
}

/// Take a free slot of `limit` in `dir` without waiting, or `None` when all are held, this
/// process's run already holds its share, or a landing run waits and this run holds one.
pub fn try_take(dir: &Path, limit: usize) -> Option<Held> {
    match look(dir, limit) {
        Look::Got(h) => Some(h),
        Look::Full | Look::NotOurs => None,
    }
}

/// What one look at the lock files found.
enum Look {
    Got(Held),
    Full,
    /// This run may not take a slot now, free or not.
    NotOurs,
}

fn look(dir: &Path, limit: usize) -> Look {
    LOOKS.with(|n| n.set(n.get() + 1));
    PROCESS_LOOKS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if make_dir(dir).is_err() {
        return Look::Full;
    }
    // A nonblocking try (including a nested world) can race the queue's
    // looker. Serialize the census through publication of the new count.
    let Some(_admission) = open_lock(&dir.join("admission.lock"))
        .and_then(|f| Flock::lock(f, FlockArg::LockExclusiveNonblock).ok())
    else {
        return Look::Full;
    };
    enter(dir);
    let me = identity();
    let records = census(dir);
    let at = standing(&records, &me.run, limit);
    let mut st = state();
    let s = entry(&mut st, dir);
    let held = at.held.max(s.own);
    s.runs_seen = at.runs;
    s.siblings_hold = held - s.own;
    let mut cap = share(limit, at.runs);
    if me.landing {
        cap = cap.max(half(limit));
    }
    // Leave room for a first slot each, where the machine can fit them.
    cap = cap.min(limit.saturating_sub(at.runs - 1).max(1));
    let waits_for_landing = at.landing_waits && held > 0 && (!me.landing || held >= half(limit));
    let found = if held >= cap.min(me.cap) || waits_for_landing {
        Look::NotOurs
    } else if let Some(lock) = lock_free_slot(dir, limit) {
        record_holder(&lock);
        s.own += 1;
        publish(s);
        let id = watch_new();
        // The `enter` above stays counted for as long as the slot is held.
        return Look::Got(Held {
            dir: dir.to_path_buf(),
            id,
            limit,
            lock: Some(lock),
        });
    } else {
        Look::Full
    };
    drop(st);
    leave(dir);
    found
}

fn lock_free_slot(dir: &Path, limit: usize) -> Option<Flock<File>> {
    for i in 0..limit {
        let Some(file) = open_lock(&dir.join(format!("slot-{i}.lock"))) else {
            continue;
        };
        if let Ok(lock) = Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            return Some(lock);
        }
    }
    None
}

/// Who holds a slot: the process, the test (thread) and since when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    pub pid: u32,
    pub name: String,
    /// Milliseconds since the Unix epoch when it took the slot.
    pub since_ms: u128,
}

impl Holder {
    /// The lock file's text: `pid TAB since_ms TAB name`.
    fn encode(&self) -> String {
        format!("{}\t{}\t{}\n", self.pid, self.since_ms, self.name)
    }

    fn decode(text: &str) -> Option<Holder> {
        let mut it = text.trim_end().splitn(3, '\t');
        Some(Holder {
            pid: it.next()?.parse().ok()?,
            since_ms: it.next()?.parse().ok()?,
            name: it.next()?.to_string(),
        })
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

thread_local! {
    /// Dropped when the thread ends (a forgotten `Claim` does not hold it), so its `Weak` in
    /// [`LIVE`] says whether the test that took a slot is still running.
    static ALIVE: Arc<()> = Arc::new(());
}

static LIVE: Mutex<Option<HashMap<String, std::sync::Weak<()>>>> = Mutex::new(None);

fn thread_name() -> String {
    std::thread::current().name().unwrap_or("?").to_string()
}

/// Write this thread and process into the lock file just taken, and note the thread as live.
/// Best effort: a lock file opened read-only (another user's) keeps no record.
fn record_holder(lock: &Flock<File>) {
    use std::io::Write;
    let name = thread_name();
    let weak = ALIVE.with(Arc::downgrade);
    LIVE.lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(name.clone(), weak);
    let h = Holder {
        pid: std::process::id(),
        name,
        since_ms: now_ms(),
    };
    let f: &File = lock;
    let _ = f.set_len(0);
    let _ = (&*f).write_all(h.encode().as_bytes());
}

/// Is the test thread `name` of this process still running?
fn thread_running(name: &str) -> bool {
    LIVE.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(name))
        .is_some_and(|w| w.strong_count() > 0)
}

/// The holders of the slots held right now. A slot held with no readable record shows as `?`.
pub fn holders(dir: &Path, limit: usize) -> Vec<Holder> {
    let mut out = vec![];
    for i in 0..limit {
        let path = dir.join(format!("slot-{i}.lock"));
        let Ok(f) = OpenOptions::new().read(true).open(&path) else {
            continue;
        };
        if Flock::lock(f, FlockArg::LockExclusiveNonblock).is_ok() {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        out.push(Holder::decode(&text).unwrap_or(Holder {
            pid: 0,
            name: "?".into(),
            since_ms: 0,
        }));
    }
    out
}

/// `mason-world-timeout <ms> <test> held by: <test> (<s> s), ...`
pub fn timeout_line(ms: u128, test: &str, holders: &[Holder], now_ms: u128) -> String {
    let who = if holders.is_empty() {
        "unknown".to_string()
    } else {
        holders
            .iter()
            .map(|h| {
                if h.since_ms == 0 {
                    format!("{} (? s)", h.name)
                } else {
                    format!(
                        "{} ({} s)",
                        h.name,
                        now_ms.saturating_sub(h.since_ms) / 1000
                    )
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!("mason-world-timeout {ms} {test} held by: {who}")
}

/// The tests that leaked: when all `limit` slots are held by threads of this process that have
/// finished, their names; otherwise none.
pub fn leakers(holders: &[Holder], limit: usize) -> Vec<String> {
    let me = std::process::id();
    let leaked = |h: &Holder| h.pid == me && h.name != "?" && !thread_running(&h.name);
    if holders.len() < limit || !holders.iter().all(leaked) {
        return vec![];
    }
    let mut names: Vec<String> = holders.iter().map(|h| h.name.clone()).collect();
    names.sort();
    names.dedup();
    names
}

static LEAK_REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Say in the log, on stderr itself (libtest swallows a passing test's own), why a wait ran
/// out of patience: who holds the slots, and the first time in this binary, who leaked them.
fn report_timeout(dir: &Path, limit: usize, ms: u128) {
    use std::io::Write;
    let hs = holders(dir, limit);
    let mut err = std::io::stderr();
    let _ = writeln!(err, "{}", timeout_line(ms, &thread_name(), &hs, now_ms()));
    let names = leakers(&hs, limit);
    if !names.is_empty() && !LEAK_REPORTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        for n in names {
            let _ = writeln!(err, "mason-world-leak {n}");
        }
    }
}

/// A held slot the hang watchdog looks at: which test took it, since when, and the scratch
/// daemons that test started while it held it.
struct Watched {
    id: u64,
    test: String,
    since: Instant,
    pids: Vec<u32>,
    /// The data directories of those daemons, whose step hosts a hang is explained by.
    dirs: Vec<PathBuf>,
    killed: bool,
    /// What the test is waiting for right now (see [`waiting`]).
    waiting: Option<String>,
    /// Its `mason-world-slow` line was written.
    said_slow: bool,
}

static WATCHED: Mutex<Vec<Watched>> = Mutex::new(Vec::new());
static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn watched() -> MutexGuard<'static, Vec<Watched>> {
    WATCHED.lock().unwrap_or_else(|e| e.into_inner())
}

/// How long a test may hold a world before the watchdog kills its daemons:
/// `MASON_TEST_WORLD_MAX_S` seconds, 600 by default.
pub fn max_hold() -> Duration {
    let s = std::env::var("MASON_TEST_WORLD_MAX_S")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(600);
    Duration::from_secs(s)
}

/// How long a test waits for a world: `margin` on top of the longest a holder may hold one,
/// so a hung holder is killed (and its slot freed) before its waiters give up.
pub fn patience(margin: Duration, max_hold: Duration) -> Duration {
    max_hold + margin
}

fn watch_new() -> u64 {
    use std::sync::atomic::Ordering;
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("world-watchdog".into())
            .spawn(|| loop {
                std::thread::sleep(Duration::from_secs(2));
                report_slow(max_hold() / 2);
                kill_hung(max_hold());
            });
    });
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    watched().push(Watched {
        id,
        test: thread_name(),
        since: Instant::now(),
        pids: vec![],
        dirs: vec![],
        killed: false,
        waiting: None,
        said_slow: false,
    });
    id
}

/// Record that the current test thread started the scratch daemon `pid`, so the watchdog can
/// kill it if the test hangs holding its world.
pub fn note_child(pid: u32) {
    let me = thread_name();
    for w in watched().iter_mut().filter(|w| w.test == me) {
        w.pids.push(pid);
    }
}

/// Record that the current test thread's daemons keep their step hosts under `data_dir`.
pub fn note_dir(data_dir: &Path) {
    let me = thread_name();
    for w in watched().iter_mut().filter(|w| w.test == me) {
        if !w.dirs.iter().any(|d| d == data_dir) {
            w.dirs.push(data_dir.to_path_buf());
        }
    }
}

/// One line for each step host under `data_dir`: whether its command still runs, how long ago
/// it last beat, and the last request to stop it.
pub fn host_lines(data_dir: &Path) -> Vec<String> {
    use mason_step_host::registry::{now_ms, status_of, HostState};
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(data_dir.join("h"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    dirs.sort();
    dirs.iter()
        .filter_map(|d| {
            let s = status_of(d).ok()?;
            let state = match &s.state {
                HostState::Running => "running".to_string(),
                HostState::Exited(e) => format!("exited code {} signal {}", e.code, e.signal),
                HostState::Lost => "lost (no exit record)".to_string(),
            };
            let beat = s.last_heartbeat_ms.map_or("no heartbeat".to_string(), |b| {
                format!("heartbeat {} s ago", now_ms().saturating_sub(b) / 1000)
            });
            let stop = std::fs::read_to_string(d.join("stops"))
                .ok()
                .and_then(|t| t.lines().last().map(str::to_string))
                .map_or("no stop sent".to_string(), |l| format!("last stop: {l}"));
            Some(format!(
                "host {} (child {}): {state}, {beat}, {stop}",
                s.info.id, s.info.child_pid
            ))
        })
        .collect()
}

/// The daemon `pid` is gone (stopped or dropped): the watchdog must not signal it any more.
pub fn forget_child(pid: u32) {
    for w in watched().iter_mut() {
        w.pids.retain(|p| *p != pid);
    }
}

/// The current thread's test is waiting for something until this is dropped.
pub struct Waiting(());

impl Drop for Waiting {
    fn drop(&mut self) {
        set_waiting(None);
    }
}

/// Record what the current test thread is waiting for, for [`slow_lines`].
pub fn waiting(what: &str) -> Waiting {
    set_waiting(Some(what));
    Waiting(())
}

fn set_waiting(what: Option<&str>) {
    let me = thread_name();
    for w in watched().iter_mut().filter(|w| w.test == me) {
        w.waiting = what.map(str::to_string);
    }
}

/// One `mason-world-slow <held_ms> <test> waiting for: <what>` line for each test (only `test`,
/// when given) that has held a world for `after` or longer, once per world. A test stuck in
/// its own code, and not in a wait, reads `not in a wait`.
///
/// A wait's floor can be as long as the limit of the script that runs the test, so a stuck
/// wait is killed before it can fail and say what it waited for (s546, #3873).
pub fn slow_lines(after: Duration, test: Option<&str>) -> Vec<String> {
    let mut out = vec![];
    for w in watched().iter_mut() {
        let held = w.since.elapsed();
        if w.said_slow || held < after || test.is_some_and(|t| t != w.test) {
            continue;
        }
        w.said_slow = true;
        let what = match &w.waiting {
            Some(what) => format!("waiting for: {what}"),
            None => "not in a wait".to_string(),
        };
        out.push(format!(
            "mason-world-slow {} {} {what}",
            held.as_millis(),
            w.test
        ));
    }
    out
}

/// Write the [`slow_lines`] to the process's stderr, past libtest's capture.
fn report_slow(after: Duration) {
    use std::io::Write;
    // Collected first: the lock is not held while writing.
    let lines = slow_lines(after, None);
    let mut err = std::io::stderr();
    for line in lines {
        let _ = writeln!(err, "{line}");
    }
}

/// Kill the daemons (and their process groups) of every test that has held a world for longer
/// than `max`, so its own waits fail quickly and its slot is released. Says so once per test
/// on stderr: `mason-world-hung <held_ms> <test> killed after <s> s`, followed by
/// `mason-world-hung-detail <test> <text>` lines ([`Hung::details`]). Returns how many tests
/// it killed. A holder with no daemon recorded has nothing to kill and is left alone.
pub fn kill_hung(max: Duration) -> usize {
    use std::io::Write;
    let hung = kill_hung_quietly(max);
    let mut err = std::io::stderr();
    for h in &hung {
        let _ = writeln!(
            err,
            "{}",
            hung_line(h.held.as_millis(), &h.test, h.held.as_secs())
        );
        for d in &h.details {
            let _ = writeln!(err, "mason-world-hung-detail {} {d}", h.test);
        }
    }
    hung.len()
}

/// A test the watchdog killed.
pub struct Hung {
    pub held: Duration,
    pub test: String,
    /// What it was waiting for, its step hosts as they were before the kill, and how the
    /// kill of its daemons went.
    pub details: Vec<String>,
}

/// [`kill_hung`] without the stderr lines: each killed test.
/// For a test of the killing itself, run inside the suite: a real `mason-world-hung` line in
/// the suite's output names a hung test and turns the whole run red.
pub fn kill_hung_quietly(max: Duration) -> Vec<Hung> {
    use nix::sys::signal::{kill, killpg, Signal};
    use nix::unistd::Pid;
    let mut hung = vec![];
    for w in watched().iter_mut() {
        let held = w.since.elapsed();
        if w.killed || held < max || w.pids.is_empty() {
            continue;
        }
        w.killed = true;
        let mut details = vec![match &w.waiting {
            Some(what) => format!("waiting for: {what}"),
            None => "not in a wait".to_string(),
        }];
        details.extend(w.dirs.iter().flat_map(|d| host_lines(d)));
        for pid in &w.pids {
            let id = Pid::from_raw(*pid as i32);
            let group = killpg(id, Signal::SIGKILL);
            let one = kill(id, Signal::SIGKILL);
            details.push(match group.or(one) {
                Ok(()) => format!("daemon {pid}: SIGKILL sent"),
                Err(e) => format!("daemon {pid}: SIGKILL not delivered ({e})"),
            });
        }
        hung.push(Hung {
            held,
            test: w.test.clone(),
            details,
        });
    }
    hung
}

/// `mason-world-hung <held_ms> <test> killed after <s> s`
pub fn hung_line(held_ms: u128, test: &str, secs: u64) -> String {
    format!("mason-world-hung {held_ms} {test} killed after {secs} s")
}

thread_local! {
    static LOOKS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

static PROCESS_LOOKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How many times the calling thread has looked at the lock files for a slot.
pub fn looks_on_this_thread() -> u64 {
    LOOKS.with(std::cell::Cell::get)
}

/// How many times any thread of this process has looked at the lock files for a slot.
pub fn looks_in_process() -> u64 {
    PROCESS_LOOKS.load(std::sync::atomic::Ordering::SeqCst)
}

/// Whether this process is waiting in the kernel for the looker's role in `dir`.
pub fn asking(dir: &Path) -> bool {
    entry(&mut state(), dir).asking
}

/// Take the looker's role for this process if it is free. Otherwise have a helper thread block
/// until it is, unless one already does; that thread wakes the head of the queue with the role.
fn take_role(s: &mut DirState, dir: &Path) -> bool {
    if s.role.is_some() {
        return true;
    }
    if s.asking {
        return false;
    }
    // An unusable directory has no role to take: the look then finds no slot either.
    let _ = make_dir(dir);
    let Some(file) = open_lock(&dir.join("looker.lock")) else {
        return true;
    };
    match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
        Ok(lock) => {
            s.role = Some(lock);
            true
        }
        Err((file, _)) => {
            let dir = dir.to_path_buf();
            s.asking = std::thread::Builder::new()
                .name("world-looker".into())
                .spawn(move || await_role(&dir, file))
                .is_ok();
            // Without a helper, look as if the role were ours rather than sleep unwoken.
            !s.asking
        }
    }
}

/// Block until the role's lock is ours and give it to the head of the queue, or let it go at once
/// when nobody waits any more.
fn await_role(dir: &Path, mut file: File) {
    let lock = loop {
        match Flock::lock(file, FlockArg::LockExclusive) {
            Ok(lock) => break Some(lock),
            Err((back, nix::errno::Errno::EINTR)) => file = back,
            Err(_) => break None,
        }
    };
    let mut st = state();
    let s = entry(&mut st, dir);
    s.asking = false;
    if !s.queue.is_empty() {
        s.role = lock;
        s.wake_head();
    }
}

/// How many `take`s of this process are waiting in `dir`.
pub fn queued(dir: &Path) -> usize {
    entry(&mut state(), dir).queue.len()
}

/// One `take`'s place in the queue; leaving it wakes whoever is then at the head.
struct Turn {
    dir: PathBuf,
    id: u64,
    wake: Arc<Condvar>,
}

impl Turn {
    fn join(dir: &Path) -> Turn {
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let wake = Arc::new(Condvar::new());
        {
            let mut st = state();
            let s = entry(&mut st, dir);
            s.queue.push_back((id, wake.clone()));
            publish(s);
        }
        Turn {
            dir: dir.to_path_buf(),
            id,
            wake,
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut st = state();
        let s = entry(&mut st, &self.dir);
        // The role goes with the head: it got its slot or gave up.
        if s.queue.front().is_some_and(|(id, _)| *id == self.id) {
            s.role = None;
        }
        s.queue.retain(|(id, _)| *id != self.id);
        publish(s);
        s.wake_head();
    }
}

/// Wait up to `patience` for a slot, counted as present the whole time so the processes
/// holding slots leave this one its share. `None` after that: a test that holds one world
/// and makes another could wait for ever if every slot were held that way, so it goes ahead.
///
/// The waits of one process are served in the order they came, and only the oldest looks at
/// the lock files, and only while its process has the looker's role. The queue, the role and the
/// count of slots let go are read under the same mutex the condvars wait on, so no wakeup is lost
/// between a look and the sleep after it.
pub fn take(dir: &Path, limit: usize, patience: Duration) -> Option<Held> {
    let _waiting = join(dir);
    let end = Instant::now() + patience;
    let turn = Turn::join(dir);
    // Declared after `turn`, so dropped (unlocked) before it.
    let mut st = state();
    loop {
        let now = Instant::now();
        let s = entry(&mut st, dir);
        let head = s.queue.front().is_some_and(|(id, _)| *id == turn.id);
        let hold_off = s
            .yield_until
            .max(s.pass_until)
            .filter(|u| *u > now && now < end);
        let pause = if let (true, Some(until)) = (head, hold_off) {
            s.role = None;
            until.min(end) - now
        } else if !head || !take_role(s, dir) {
            // Woken at the head of the queue, or with the role.
            if now >= end {
                return None;
            }
            end - now
        } else {
            let released = s.released;
            drop(st);
            let not_ours = match look(dir, limit) {
                Look::Got(h) => return Some(h),
                Look::Full => false,
                Look::NotOurs => true,
            };
            let now = Instant::now();
            st = state();
            if now >= end {
                return None;
            }
            let s = entry(&mut st, dir);
            if s.released != released {
                continue;
            }
            let look = if not_ours {
                s.role = None;
                s.pass_until = Some(now + PASS);
                PASS
            } else if s.own == 0 {
                LOOK_EMPTY
            } else {
                LOOK_HOLDING
            };
            look.min(end - now)
        };
        st = turn
            .wake
            .wait_timeout(st, pause)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

thread_local! {
    /// Cloned into every [`Claim`] this thread makes, so its count says whether one lives.
    static CLAIMING: Arc<()> = Arc::new(());
}

/// One scratch world's claim: a slot, or none when it went ahead without one.
pub struct Claim {
    pub held: Option<Held>,
    _mark: Arc<()>,
}

/// [`take`] for a thread's first live claim. A thread (a test) that already has one takes a
/// free slot or goes ahead at once: waiting could not end any other way if every slot were
/// held by tests wanting another, and the machine ends up no more loaded than after the wait.
pub fn claim(dir: &Path, limit: usize, patience: Duration) -> Claim {
    let mark = CLAIMING.with(Arc::clone);
    // The thread's own reference and `mark`; any more belong to live claims.
    let held = if Arc::strong_count(&mark) > 2 {
        try_take(dir, limit)
    } else {
        let t = Instant::now();
        let h = take(dir, limit, patience);
        if h.is_none() {
            report_timeout(dir, limit, t.elapsed().as_millis());
        }
        h
    };
    Claim { held, _mark: mark }
}

/// How many of the `limit` slots in `dir` are held right now, by anybody.
pub fn held_count(dir: &Path, limit: usize) -> usize {
    (0..limit)
        .filter(|i| {
            let Ok(f) = OpenOptions::new()
                .read(true)
                .open(dir.join(format!("slot-{i}.lock")))
            else {
                return false;
            };
            Flock::lock(f, FlockArg::LockExclusiveNonblock).is_err()
        })
        .count()
}
