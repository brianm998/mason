// SPDX-License-Identifier: GPL-3.0-or-later

//! s675: a killed daemon test leaves nothing behind. The scratch root's `owner.lock` is held by
//! its test for life; a sweep stops the hosts of, and removes, roots whose owner is gone, and
//! leaves held roots alone. Waits are on process and file state, never on time.

#![cfg(unix)]

use crate::support::orphans::{
    blocking_loop, claim, is_leaked_fixture, parse_etime, scratch_root_of, sweep_due,
    sweep_leftovers, sweep_these, sweep_wanted,
};
use crate::support::{file_task, happy_script, wait_for, GroupChild, Scratch};
use nix::fcntl::{Flock, FlockArg};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(120);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn fresh_root() -> PathBuf {
    tempfile::Builder::new()
        .prefix("ms")
        .tempdir_in("/tmp")
        .unwrap()
        .keep()
}

/// A stand-in step host: its command line names `root` as `--dir`.
fn fake_host(root: &Path) -> GroupChild {
    GroupChild::spawn(
        Command::new("/bin/sh")
            .args(["-c", "sleep 600; :", "sh", "--dir"])
            .arg(root)
            .stdout(Stdio::null()),
    )
    .unwrap()
}

/// Run by `owner_killed_leaves_nothing` in a child process: own a root until killed.
#[test]
fn child_owner() {
    let Ok(root) = std::env::var("MS_TEST_OWNER_ROOT") else {
        return;
    };
    let root = PathBuf::from(root);
    let _owner = claim(&root);
    std::fs::write(root.join("ready"), "").unwrap();
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[test]
fn owner_killed_leaves_nothing() {
    let root = fresh_root();
    let mut owner = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "orphans::child_owner", "--nocapture"])
        .env("MS_TEST_OWNER_ROOT", &root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the owner to hold its root", || root.join("ready").exists());
    let mut host = fake_host(&root);
    sweep_these(&[&root]);
    assert!(root.exists(), "a held root was removed");
    assert!(
        host.try_wait().unwrap().is_none(),
        "a held root's host was stopped"
    );
    owner.kill().unwrap();
    owner.wait().unwrap();
    sweep_these(&[&root]);
    let status = host.wait().unwrap();
    assert!(!status.success());
    assert!(!root.exists(), "the dead root was not removed");
}

#[test]
fn root_held_by_this_process_is_left_alone() {
    let root = fresh_root();
    let owner = claim(&root);
    let mut host = fake_host(&root);
    sweep_these(&[&root]);
    assert!(root.exists());
    assert!(host.try_wait().unwrap().is_none());
    drop(owner);
    host.kill().unwrap();
    host.wait().unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

/// A root's time set `ago` in the past.
fn aged(root: &Path, ago: Duration) {
    std::fs::File::open(root)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - ago)
        .unwrap();
}

/// What a removal that lost the race with a writer left: no lock, and only what a world holds.
/// Such a root is removed well before the day a lock-less root of another kind is kept.
#[test]
fn what_a_removed_world_left_is_swept_and_nothing_else_is() {
    let hour = Duration::from_secs(3600);
    let marker = |root: &Path| {
        std::fs::create_dir_all(root.join("d/t/1")).unwrap();
        std::fs::write(root.join("d/t/1/worktree-busy"), "1\n").unwrap();
    };
    let left = fresh_root();
    marker(&left);
    let young = fresh_root();
    marker(&young);
    let named = fresh_root();
    marker(&named);
    let mut host = fake_host(&named);
    // A test's own directory, not a world's: another name, or other things in it.
    let gate = tempfile::Builder::new()
        .prefix("msgate")
        .tempdir_in("/tmp")
        .unwrap()
        .keep();
    marker(&gate);
    let other = fresh_root();
    std::fs::write(other.join("started"), "").unwrap();
    for root in [&left, &named, &gate, &other] {
        aged(root, hour);
    }
    sweep_these(&[&left, &young, &named, &gate, &other]);
    assert!(!left.exists(), "the leftover was kept");
    for kept in [&young, &named, &gate, &other] {
        assert!(kept.exists(), "{} was removed", kept.display());
    }
    assert!(
        host.try_wait().unwrap().is_none(),
        "a lock-less root's process was stopped"
    );
    host.kill().unwrap();
    host.wait().unwrap();
    for root in [young, named, gate, other] {
        let _ = std::fs::remove_dir_all(root);
    }
}

/// A dead root that cannot be emptied keeps its lock, so it is still known to be dead.
#[test]
fn a_removal_that_fails_keeps_the_lock_for_the_next_sweep() {
    use std::os::unix::fs::PermissionsExt;
    // Not in `/tmp`: another run's sweep, of an older build, would take the lock with it.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    drop(claim(&root));
    let stuck = root.join("stuck");
    std::fs::create_dir(&stuck).unwrap();
    std::fs::write(stuck.join("file"), "").unwrap();
    let mode = |m| std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o500);
    // With a fresh mark, only the dead root can ask for a sweep: once, not until it is gone.
    let stamp = dir.path().join("stamp");
    let hour = Duration::from_secs(3600);
    let roots = [root.clone()];
    assert!(sweep_due(&stamp, hour), "never swept");
    let before = sweep_wanted(&stamp, hour, &roots);
    sweep_these(&[&root]);
    let again = sweep_wanted(&stamp, hour, &roots);
    let kept = root.join("owner.lock").exists();
    mode(0o700);
    assert!(before, "a dead root was left");
    assert!(kept, "the lock went before the rest did");
    assert!(!again, "a swept root asked for another early sweep");
    sweep_these(&[&root]);
    assert!(!root.exists(), "the dead root was not removed");
}

#[test]
fn a_sweep_is_due_once_in_each_interval() {
    let dir = tempfile::tempdir().unwrap();
    let stamp = dir.path().join("stamp");
    let hour = Duration::from_secs(3600);
    assert!(sweep_due(&stamp, hour), "never swept");
    assert!(!sweep_due(&stamp, hour), "swept a moment ago");
    std::fs::File::options()
        .write(true)
        .open(&stamp)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - 2 * hour)
        .unwrap();
    assert!(sweep_due(&stamp, hour), "the last sweep is old");

    // The mark is fresh again. A held root does not ask for a sweep, nor does one still
    // taking its lock; one whose owner has gone since does (s675).
    let root = dir.path().join("root");
    let starting = dir.path().join("starting");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&starting).unwrap();
    std::fs::write(starting.join("owner.lock"), "").unwrap();
    let roots = [root.clone(), starting];
    let owner = claim(&root);
    assert!(!sweep_wanted(&stamp, hour, &roots), "no owner has gone");
    drop(owner);
    assert!(sweep_wanted(&stamp, hour, &roots), "a dead root was left");
}

/// A world's end waits for its daemon's threads and then removes the root: a job still
/// running would otherwise write into it (`d/t/<task>/worktree-busy`) after it had gone.
#[test]
fn a_world_with_a_step_running_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let release = dir.path().join("release");
    let started = dir.path().join("started");
    let gate = blocking_loop(dir.path(), &release, std::process::id(), "0.05");
    let s = Scratch::new(
        &format!("touch '{}'; {gate}", started.display()),
        happy_script(),
    );
    let d = s.start();
    file_task(&d, "hold");
    wait_for("the test step to start", 600, || started.exists());
    let threads = d.thread_probe();
    let root = s.root.path().to_path_buf();
    drop(d);
    drop(s);
    let jobs: Vec<String> = threads()
        .into_iter()
        .filter(|n| n.starts_with("job-"))
        .collect();
    assert!(jobs.is_empty(), "jobs outlived their world: {jobs:?}");
    assert!(!root.exists(), "the world's root was left behind");
}

#[test]
fn young_root_without_lock_is_left_alone() {
    let root = fresh_root();
    let mut host = fake_host(&root);
    sweep_these(&[&root]);
    assert!(root.exists());
    assert!(host.try_wait().unwrap().is_none());
    host.kill().unwrap();
    host.wait().unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

/// A test daemon runs in its job's process group. When its root is gone, another job's sweep
/// stops that daemon alone, not the job (`sh -c 'cargo test ...'`) that leads the group.
#[test]
fn a_sweep_spares_the_job_whose_group_an_orphan_is_in() {
    let root = fresh_root();
    let notes = tempfile::tempdir().unwrap();
    let pid_file = notes.path().join("pid");
    // The root reaches the job by environment, so only the orphan's command line names it.
    let mut job = GroupChild::spawn(
        Command::new("/bin/sh")
            .args([
                "-c",
                "/bin/sh -c 'sleep 600; :' sh --data-dir \"$ORPHAN_ROOT\" & \
                 echo $! > \"$PID_FILE.tmp\"; mv \"$PID_FILE.tmp\" \"$PID_FILE\"; \
                 wait; touch \"$PID_FILE.gone\"; sleep 600; :",
            ])
            .env("ORPHAN_ROOT", &root)
            .env("PID_FILE", &pid_file)
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    )
    .unwrap();
    wait_until("the orphan to start", || pid_file.exists());
    std::fs::remove_dir_all(&root).unwrap();
    sweep_these(&[&root]);
    let gone = notes.path().join("pid.gone");
    wait_until("the orphan to be stopped", || {
        gone.exists() || job.try_wait().unwrap().is_some()
    });
    assert!(
        job.try_wait().unwrap().is_none(),
        "the sweep killed the job that leads the orphan's group"
    );
    job.kill_group();
}

#[test]
fn blocking_loop_ends_when_its_test_is_gone() {
    let dir = fresh_root();
    let mut owner =
        GroupChild::spawn(Command::new("/bin/sh").args(["-c", "sleep 600; :"])).unwrap();
    let script = format!(
        "touch '{}/started'; {}",
        dir.display(),
        blocking_loop(&dir, &dir.join("release"), owner.id(), "0.05")
    );
    let mut looper = GroupChild::spawn(Command::new("/bin/sh").args(["-c", &script])).unwrap();
    wait_until("the loop to start", || dir.join("started").exists());
    assert!(looper.try_wait().unwrap().is_none(), "the loop ended early");
    owner.kill().unwrap();
    owner.wait().unwrap();
    wait_until("the loop to end", || looper.try_wait().unwrap().is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_tmp_ms_roots_match() {
    let m = |c: &str| scratch_root_of(c);
    assert_eq!(
        m("step-host --dir /tmp/msAb12/d/h/x"),
        Some(PathBuf::from("/tmp/msAb12"))
    );
    assert_eq!(
        m("masond --data-dir /private/tmp/msZ9/d"),
        Some(PathBuf::from("/tmp/msZ9"))
    );
    assert_eq!(m("step-host --dir /Users/x/.local/share/mason/h/1"), None);
    assert_eq!(m("step-host --dir /tmp/ms"), None);
    assert_eq!(m("step-host --dir /tmp/other/ms1"), None);
    assert_eq!(m("step-host --dir /var/tmp/ms1"), None);
}

#[test]
fn a_group_child_kills_its_whole_group_when_a_panic_drops_it() {
    let dir = fresh_root();
    let pidfile = dir.join("sleeper");
    let script = format!("sleep 600 & echo $! > '{}'; wait", pidfile.display());
    let guard = GroupChild::spawn(Command::new("/bin/sh").args(["-c", &script])).unwrap();
    wait_until("the sleeper's pid", || {
        std::fs::read_to_string(&pidfile).is_ok_and(|t| t.trim().parse::<i32>().is_ok())
    });
    let pid: i32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _held = guard;
        panic!("a failing test");
    }));
    assert!(r.is_err());
    wait_until("the sleeper to be gone", || {
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_err()
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_leaked_command_lines_are_recognised() {
    for c in [
        "sh -c while [ ! -f /var/folders/x/T/.tmpAb12/go ]; do sleep 0.05; done; test -f hello.txt",
        "sh -c case ${MASON_STEP+set} in set) ;; *) touch '/tmp/msgate1/started'; while [ ! -e '/tmp/msgate1/release' ] && [ -d '/tmp/msgate1' ]; do sleep 0.1; done;; esac; test -f hello.txt",
        "sh -c touch '/tmp/pmr1/started'; while [ ! -f '/tmp/pmr1/release' ]; do sleep 0.1; done",
        "/var/folders/x/T/.tmpXy/wt/target/covmap/debug/deps/it-7a501cd9443dc469 hangs --exact",
        "sh checks.sh",
        "sh checks.sh integration",
        "sh wait.sh",
        "git -c core.hooksPath=/dev/null -c core.fsmonitor=false status",
    ] {
        assert!(is_leaked_fixture(c), "not recognised: {c}");
    }
    for c in [
        "/Volumes/rp/mn/runtimes/abc/step-host --dir /Volumes/rp/mn/h/1",
        "cargo build --tests",
        "sh build.sh a",
        "git status",
        "/usr/bin/sleep 5",
    ] {
        assert!(!is_leaked_fixture(c), "taken for a fixture: {c}");
    }
}

#[test]
fn etime_parses_every_ps_shape() {
    let s = |n| Some(Duration::from_secs(n));
    assert_eq!(parse_etime("00:07"), s(7));
    assert_eq!(parse_etime("12:34"), s(754));
    assert_eq!(parse_etime("3:04:05"), s(3 * 3600 + 4 * 60 + 5));
    assert_eq!(parse_etime("6-18:00:00"), s(6 * 86_400 + 18 * 3600));
    assert_eq!(parse_etime("x"), None);
}

/// The leak itself: a gate loop whose parent has died is re-parented to launchd, names no
/// scratch root, and used to run (spawning a `sleep` every 50 ms) for ever. A sweep stops it.
#[test]
fn an_orphaned_gate_loop_is_swept_and_a_live_one_is_not() {
    // The sweep at zero age stops every orphaned loop of this user, so a second run of this
    // test (another worktree's) would stop this one's young orphan: one run at a time.
    let lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open("/tmp/.mason-test-orphan-loop.lock")
        .unwrap();
    let _one_run = Flock::lock(lock, FlockArg::LockExclusive).unwrap();
    let dir = fresh_root();
    let looper = format!(
        "while [ ! -f {} ]; do sleep 0.05; done; test -f hello.txt",
        dir.join("go").display()
    );
    // Orphaned: the middle shell writes the loop's pid and exits, leaving it to launchd.
    let pidfile = dir.join("orphan.pid");
    let status = Command::new("/bin/sh")
        .args([
            "-c",
            &format!(
                "/bin/sh -c '{looper}' >/dev/null 2>&1 & echo $! > {}",
                pidfile.display()
            ),
        ])
        .status()
        .unwrap();
    assert!(status.success());
    let orphan: i32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    wait_until("the orphaned loop to be re-parented", || {
        running_parent(orphan) == Some(1)
    });
    // A live one, whose parent is this test: never touched, however old the bar.
    let mut live = Command::new("/bin/sh")
        .args(["-c", &looper])
        .spawn()
        .unwrap();
    // Younger than the bar: left alone.
    sweep_leftovers(Duration::from_secs(3600));
    assert_eq!(
        running_parent(orphan),
        Some(1),
        "a young orphan was stopped"
    );
    sweep_leftovers(Duration::ZERO);
    wait_until("the orphan to be gone", || {
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(orphan), None).is_err()
    });
    assert!(
        live.try_wait().unwrap().is_none(),
        "a loop with a live parent was stopped"
    );
    live.kill().unwrap();
    live.wait().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The parent of `pid`, or `None` if it has ended (a zombie included).
fn running_parent(pid: i32) -> Option<i32> {
    let out = Command::new("/bin/ps")
        .args(["-o", "stat=,ppid=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let mut words = text.split_whitespace();
    let stat = words.next()?;
    if stat.starts_with('Z') {
        return None;
    }
    words.next()?.parse().ok()
}
