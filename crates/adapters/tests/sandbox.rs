// SPDX-License-Identifier: GPL-3.0-or-later

//! Sandbox wrappers: argv and profile text are checked everywhere; a live run
//! happens only when the sandbox binary exists on this machine.

use mason_adapters::claude::AgentCommand;
use mason_adapters::sandbox::*;
use std::path::{Path, PathBuf};

fn policy(kind: SandboxKind) -> SandboxPolicy {
    SandboxPolicy {
        kind,
        worktree: "/work/wt".into(),
        state_dir: "/work/state".into(),
        extra: vec![],
        network: NetworkPolicy::Open,
        ..Default::default()
    }
}

fn cmd() -> AgentCommand {
    AgentCommand {
        program: "codex".into(),
        args: vec!["exec".into(), "--json".into()],
        env: vec![("A".into(), "b".into())],
        cwd: "/work/wt".into(),
        stdin: "prompt".into(),
    }
}

#[test]
fn the_sandbox_exec_profile_allows_writes_only_where_named() {
    let p = sandbox_exec_profile(&policy(SandboxKind::SandboxExec)).unwrap();
    assert!(p.contains("(deny file-write*)"));
    assert!(p.contains("(subpath \"/work/wt\")") && p.contains("(subpath \"/work/state\")"));
    assert!(
        !p.contains("(deny network"),
        "the provider must stay reachable"
    );
    let w = wrap(cmd(), &policy(SandboxKind::SandboxExec)).unwrap();
    assert_eq!(w.program, PathBuf::from("sandbox-exec"));
    assert_eq!(&w.args[0], "-p");
    assert_eq!(&w.args[2..], ["codex", "exec", "--json"]);
    assert_eq!((w.env, w.stdin, w.cwd), (cmd().env, cmd().stdin, cmd().cwd));
}

#[test]
fn a_path_cannot_break_out_of_the_profile() {
    let mut p = policy(SandboxKind::SandboxExec);
    p.worktree = "/w\") (allow file-write* (subpath \"/".into();
    let s = sandbox_exec_profile(&p).unwrap();
    assert!(s.contains("\\\""), "{s}");
    p.worktree = "/w\n(allow default)".into();
    assert!(sandbox_exec_profile(&p).is_err());
}

#[test]
fn the_bubblewrap_argv_binds_the_machine_read_only_and_two_dirs_writable() {
    let w = wrap(cmd(), &policy(SandboxKind::Bubblewrap)).unwrap();
    assert_eq!(w.program, PathBuf::from("bwrap"));
    let a = w.args.join(" ");
    assert!(a.starts_with("--ro-bind / / --dev /dev --proc /proc --tmpfs /tmp"));
    assert!(a.contains("--bind /work/wt /work/wt") && a.contains("--bind /work/state /work/state"));
    assert!(a.contains("--die-with-parent") && a.contains("--chdir /work/wt"));
    assert!(!a.contains("--unshare-net"), "the network stays on");
    assert!(a.ends_with("-- codex exec --json"), "{a}");
}

#[test]
fn none_changes_nothing_and_parses_by_name() {
    assert_eq!(wrap(cmd(), &policy(SandboxKind::None)).unwrap(), cmd());
    assert_eq!(
        SandboxKind::parse("bubblewrap").unwrap(),
        SandboxKind::Bubblewrap
    );
    assert!(SandboxKind::parse("docker").is_err());
}

#[test]
fn a_missing_sandbox_binary_is_an_error_not_an_unsandboxed_run() {
    // Whichever of the two is absent here must refuse.
    for k in [SandboxKind::SandboxExec, SandboxKind::Bubblewrap] {
        if !available(k) {
            assert!(apply(cmd(), Some(&policy(k))).is_err());
        }
    }
    assert!(apply(cmd(), None).is_ok());
}

#[test]
fn a_missing_sandbox_binary_is_an_error_naming_the_binary() {
    // An empty PATH: neither binary is there, whatever this machine has.
    let empty = tempfile::tempdir().unwrap();
    let path = Some(empty.path().as_os_str());
    for (kind, bin) in [
        (SandboxKind::SandboxExec, "sandbox-exec"),
        (SandboxKind::Bubblewrap, "bwrap"),
    ] {
        assert!(!available_in(kind, path));
        let e = require_in(kind, path).unwrap_err();
        assert!(e.contains(&format!("`{bin}`")), "{e}");
        std::fs::write(empty.path().join(bin), "").unwrap();
        assert!(require_in(kind, path).is_ok());
        std::fs::remove_file(empty.path().join(bin)).unwrap();
    }
    assert!(require_in(SandboxKind::None, None).is_ok());
}

fn allowlist(kind: SandboxKind) -> SandboxPolicy {
    SandboxPolicy {
        network: NetworkPolicy::Proxy {
            port: 4128,
            sockets: vec!["/work/s".into()],
        },
        ..policy(kind)
    }
}

#[test]
fn under_an_allowlist_only_the_proxy_and_the_contract_socket_are_reachable() {
    let p = sandbox_exec_profile(&allowlist(SandboxKind::SandboxExec)).unwrap();
    let deny = p.find("(deny network*)").expect("the network is denied");
    let proxy = p
        .find("(allow network-outbound (remote ip \"localhost:4128\"))")
        .expect("the proxy is allowed");
    assert!(deny < proxy, "the later rule wins: {p}");
    assert!(
        p.contains("(allow network-outbound (remote unix-socket (subpath \"/work/s\")))"),
        "{p}"
    );
    assert_eq!(p.matches("(allow network").count(), 2, "{p}");

    let mut c = cmd();
    c.env.push(("NO_PROXY".into(), "*".into()));
    c.env.push(("HTTPS_PROXY".into(), "http://other:1".into()));
    let w = wrap(c, &allowlist(SandboxKind::SandboxExec)).unwrap();
    let values = |k: &str| -> Vec<&str> {
        let of_k = w.env.iter().filter(|(n, _)| n == k);
        of_k.map(|(_, v)| v.as_str()).collect()
    };
    for k in ["HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy"] {
        assert_eq!(values(k), ["http://127.0.0.1:4128"], "{k}");
    }
    assert_eq!(
        (values("NO_PROXY"), values("no_proxy")),
        (vec![""], vec![""])
    );
    assert_eq!(values("A"), ["b"]);
}

#[test]
fn an_allowlist_that_cannot_be_enforced_runs_nothing() {
    for kind in [SandboxKind::Bubblewrap, SandboxKind::None] {
        let e = wrap(cmd(), &allowlist(kind)).unwrap_err();
        assert!(e.contains("only by sandbox-exec"), "{e}");
        assert!(apply(cmd(), Some(&allowlist(kind))).is_err());
    }
    for kind in [SandboxKind::SandboxExec, SandboxKind::Bubblewrap] {
        let mut p = policy(kind);
        p.network = NetworkPolicy::Unavailable("no proxy".into());
        assert_eq!(wrap(cmd(), &p).unwrap_err(), "no proxy");
        assert!(apply(cmd(), Some(&p)).is_err());
    }
}

/// Run `sh` under a real sandbox: a write inside the worktree works, one outside fails.
fn live(kind: SandboxKind) {
    let wt = tempfile::tempdir_in("/tmp").unwrap();
    let st = tempfile::tempdir_in("/tmp").unwrap();
    // Outside every allowed path (and not scratch space): next to this crate.
    let outside = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let pol = SandboxPolicy::new(kind, wt.path(), st.path());
    let script = format!(
        "echo in > '{}/in.txt' && ! (echo out > '{}/out.txt') 2>/dev/null",
        pol.worktree.display(),
        outside.path().display()
    );
    let c = AgentCommand {
        program: "sh".into(),
        args: vec!["-c".into(), script],
        env: vec![],
        cwd: wt.path().into(),
        stdin: String::new(),
    };
    let w = apply(c, Some(&pol)).unwrap();
    let s = std::process::Command::new(&w.program)
        .args(&w.args)
        .current_dir(Path::new(&w.cwd))
        .status();
    assert!(s.is_ok_and(|s| s.success()), "the sandboxed script failed");
    assert!(wt.path().join("in.txt").exists());
    assert!(!outside.path().join("out.txt").exists());
}

#[test]
fn sandbox_exec_really_confines_writes_when_it_is_installed() {
    if !available(SandboxKind::SandboxExec) {
        eprintln!("sandbox-exec not installed: live run skipped");
        return;
    }
    eprintln!("sandbox-exec: live run");
    live(SandboxKind::SandboxExec);
}

#[test]
fn bubblewrap_really_confines_writes_when_it_is_installed() {
    if !available(SandboxKind::Bubblewrap) {
        eprintln!("bwrap not installed: live run skipped");
        return;
    }
    eprintln!("bwrap: live run");
    live(SandboxKind::Bubblewrap);
}

/// Under the real sandbox the proxy answers and another loopback port does not.
#[test]
fn sandbox_exec_really_confines_the_network_when_it_is_installed() {
    if !available(SandboxKind::SandboxExec) {
        eprintln!("sandbox-exec not installed: live network run skipped");
        return;
    }
    eprintln!("sandbox-exec: live network run");
    let wt = tempfile::tempdir_in("/tmp").unwrap();
    let st = tempfile::tempdir_in("/tmp").unwrap();
    let log = st.path().join("egress.jsonl");
    let proxy = mason_adapters::egress::Proxy::start(vec![], &log, "develop", None).unwrap();
    // Listening, so only the sandbox keeps it from being reached.
    let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let other = other.local_addr().map(|a| (a.port(), other)).unwrap();
    let mut pol = SandboxPolicy::new(SandboxKind::SandboxExec, wt.path(), st.path());
    pol.network = NetworkPolicy::Proxy {
        port: proxy.port(),
        sockets: vec![],
    };
    // `curl` fails on the proxy's 403; the refusal in the log shows it got there.
    let script = format!(
        "! curl -s -m 20 https://blocked.example/ && ! curl -s -m 20 --noproxy '*' http://127.0.0.1:{}/",
        other.0
    );
    let c = AgentCommand {
        program: "sh".into(),
        args: vec!["-c".into(), script],
        env: vec![],
        cwd: wt.path().into(),
        stdin: String::new(),
    };
    let w = apply(c, Some(&pol)).unwrap();
    let s = std::process::Command::new(&w.program)
        .args(&w.args)
        .envs(w.env.iter().cloned())
        .current_dir(Path::new(&w.cwd))
        .status();
    assert!(s.is_ok_and(|s| s.success()), "the sandboxed script failed");
    assert_eq!(
        mason_adapters::egress::blocked(&log),
        ["blocked: blocked.example:443 (develop)"]
    );
    other.1.set_nonblocking(true).unwrap();
    assert!(other.1.accept().is_err(), "the other port was reached");
}

fn reading(kind: SandboxKind) -> SandboxPolicy {
    SandboxPolicy {
        deny_read: vec!["/data".into(), "/home/o/.ssh".into()],
        allow_read: vec!["/data/w/t1".into()],
        ..policy(kind)
    }
}

#[test]
fn the_sandbox_exec_profile_denies_reads_then_allows_carve_outs() {
    let p = sandbox_exec_profile(&reading(SandboxKind::SandboxExec)).unwrap();
    let last_deny = p.rfind("(deny file-read*").expect("a read denial");
    let first_allow = p.find("(allow file-read*").expect("a carve-out");
    assert!(last_deny < first_allow, "the later rule wins: {p}");
    assert!(p.contains("(deny file-read* (subpath \"/data\"))"), "{p}");
    assert!(
        p.contains("(deny file-read* (subpath \"/home/o/.ssh\"))"),
        "{p}"
    );
    assert!(
        p.contains("(allow file-read* (subpath \"/data/w/t1\"))"),
        "a worktree under the denied data directory is readable: {p}"
    );
    // The denied directories above a carve-out give their metadata, not their contents.
    for above in ["/data", "/data/w"] {
        let rule = format!("(allow file-read-metadata (literal \"{above}\"))");
        assert!(p.contains(&rule), "{p}");
    }
    // No denial, no read rule at all.
    let open = sandbox_exec_profile(&policy(SandboxKind::SandboxExec)).unwrap();
    assert!(!open.contains("file-read"), "{open}");
    // Quotes and control characters stay contained.
    let mut q = reading(SandboxKind::SandboxExec);
    q.deny_read = vec!["/d\") (allow file-read* (subpath \"/".into()];
    assert!(sandbox_exec_profile(&q).unwrap().contains("\\\""));
    q.deny_read = vec!["/d\n(allow default)".into()];
    assert!(sandbox_exec_profile(&q).is_err());
}

#[test]
fn bwrap_args_tmpfs_before_rebinds() {
    let dir = tempfile::tempdir().unwrap();
    let denied = dir.path().join("data");
    let keep = denied.join("w");
    std::fs::create_dir_all(&keep).unwrap();
    let mut p = policy(SandboxKind::Bubblewrap);
    p.deny_read = vec![denied.clone(), dir.path().join("absent")];
    p.allow_read = vec![keep.clone()];
    let a = bwrap_args(&p).join(" ");
    let tmpfs = a
        .find(&format!("--tmpfs {}", denied.display()))
        .expect("tmpfs");
    let bind = a
        .find(&format!("--ro-bind {0} {0}", keep.display()))
        .expect("re-bind");
    assert!(tmpfs < bind, "{a}");
    assert!(!a.contains("absent"), "a missing path is skipped: {a}");
}

#[test]
fn default_deny_lists_secrets_and_carves_out_the_step() {
    let home = Path::new("/Users/o");
    let d = default_deny(
        home,
        Path::new("/data"),
        Path::new("/Users/o/.config/mason"),
        &[PathBuf::from("/git/other")],
    );
    for want in [
        "/Users/o/.ssh",
        "/Users/o/.config/gh",
        "/Users/o/.aws",
        "/Users/o/.gnupg",
        "/Users/o/Library/Keychains",
        "/Users/o/.netrc",
        "/Users/o/.git-credentials",
        "/data",
        "/Users/o/.config/mason",
        "/git/other",
    ] {
        assert!(d.contains(&PathBuf::from(want)), "{want} in {d:?}");
    }
    let c = step_carve_outs(
        Path::new("/data/w/1"),
        Path::new("/data/s/1.sock"),
        Path::new("/data/a/1"),
        Path::new("/data/c/1"),
        Path::new("/git/p/.git"),
        Path::new("/Users/o/.config/mason/bin/mason"),
    );
    assert_eq!(c.len(), 6);
    assert!(c.contains(&PathBuf::from("/Users/o/.config/mason/bin/mason")));
}

#[test]
fn wrap_argv_puts_the_sandbox_first_and_none_changes_nothing() {
    let argv = vec!["sh".to_string(), "-c".into(), "true".into()];
    assert_eq!(
        wrap_argv(argv.clone(), &policy(SandboxKind::None)).unwrap(),
        argv
    );
    let w = wrap_argv(argv.clone(), &policy(SandboxKind::SandboxExec)).unwrap();
    assert_eq!((w[0].as_str(), w[1].as_str()), ("sandbox-exec", "-p"));
    assert_eq!(&w[3..], argv.as_slice());
    assert!(wrap_argv(argv, &allowlist(SandboxKind::Bubblewrap)).is_err());
}

#[cfg(target_os = "macos")]
#[test]
fn a_denied_file_cannot_be_read_and_the_worktree_can() {
    if !available(SandboxKind::SandboxExec) {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let root = canon(root.path());
    let home = root.join("home");
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".ssh/id_test"), "k").unwrap();
    let wt = root.join("wt");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(wt.join("file"), "x").unwrap();
    let mut p = SandboxPolicy::new(SandboxKind::SandboxExec, &wt, &root.join("state"));
    p.deny_read = default_deny(&home, &root.join("data"), &root.join("cfg"), &[]);
    p.allow_read = vec![wt.clone()];
    let run = |f: &Path| {
        let argv = wrap_argv(vec!["/bin/cat".into(), f.display().to_string()], &p).unwrap();
        std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(!run(&home.join(".ssh/id_test")));
    assert!(run(&wt.join("file")));
}
