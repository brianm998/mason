// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! An update that waits for a `compile` slot notices a build that appears meanwhile (#1953): a
//! lease holds the only slot, a finished runtime is placed in `runtimes/<sha>/` by hand, and the
//! update goes on to its self-test without the slot ever being freed and without building. No
//! duration is asserted.

use crate::support;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use support::*;

/// A `mason` command against the scratch's daemon, as `Scratch::mason` builds it (the shared
/// support module is left alone so the change does not run every `it` test).
fn mason_cmd(s: &Scratch, args: &[&str]) -> Command {
    let mut c = Command::new(bin("mason-pipeline", "mason"));
    c.env("MASON_UPDATE_WAIT_S", "8")
        .args(["--data-dir", &s.data_dir.display().to_string()])
        .args(["--config-dir", &s.config_dir.display().to_string()])
        .args(args);
    c
}

fn bindir() -> PathBuf {
    let m = bin("mason-daemon", "masond");
    bin("mason-step-host", "step-host");
    bin("mason-adapters", "mason-mcp");
    bin("mason-adapters", "fake-claude");
    m.parent().unwrap().to_path_buf()
}

fn status(s: &Scratch) -> Value {
    serde_json::from_str(&s.mason_ok(&["update", "status", "--json"])).unwrap()
}

#[test]
fn an_update_waiting_for_compile_uses_a_runtime_that_appears_and_builds_nothing() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let repo = s.root.path().join("source");
    std::fs::create_dir_all(&repo).unwrap();
    sh(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("version"), "c1").unwrap();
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
            "c1",
        ],
    );
    let sha = sh(&repo, &["rev-parse", "HEAD"]);
    // The build must never run: if it does it leaves a marker and fails.
    let marker = s.root.path().join("built");
    std::fs::write(
        s.config_dir.join("update.toml"),
        format!(
            "repo = \"{}\"\nchannel = \"main\"\nbuild = {:?}\nbins = [\"masond\", \"step-host\", \"mason-mcp\"]\n",
            repo.display(),
            format!("touch '{}'; exit 1", marker.display())
        ),
    )
    .unwrap();
    let mut m = s.masond(&["--managed", "--healthy-after-ms", "1500"], &[]);
    s.wait_daemon(&mut m);

    // One compile slot, held by someone else for the whole test: a `mason run` that holds it
    // (and so takes the kernel lock that tells the broker its holder is alive) while it sleeps.
    s.mason_ok(&["resources", "limit", "compile", "1"]);
    let started = s.root.path().join("holder-started");
    let mut holder = mason_cmd(
        &s,
        &[
            "run",
            "--needs",
            "compile",
            "--origin",
            "hook",
            "--",
            "sh",
            "-c",
            &format!("touch '{}'; sleep 600", started.display()),
        ],
    )
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    .unwrap();
    wait_for("the holder to be granted compile", 60, || started.exists());

    // The update waits for the slot.
    let child = mason_cmd(&s, &["update", "--check"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for("the update to wait for its build", 60, || {
        status(&s)["phase"] == "building"
    });
    assert!(!marker.exists(), "nothing is built while it waits");

    // A finished runtime appears, as if built by hand on another machine.
    let dir = s.data_dir.join("runtimes").join(&sha);
    std::fs::create_dir_all(&dir).unwrap();
    for b in ["masond", "step-host", "mason-mcp", "fake-claude"] {
        let to = dir.join(b);
        std::fs::copy(bindir().join(b), &to).unwrap();
        // Signed ad hoc: an unsigned copy deleted while macOS scans it crashes syspolicyd.
        let _ = Command::new("codesign")
            .args(["-s", "-", "-f"])
            .arg(&to)
            .output();
    }
    std::fs::write(dir.join("SHA"), &sha).unwrap();
    std::fs::write(dir.join("READY"), "").unwrap();

    let out = child.wait_with_output().unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success(),
        "the update goes on to its self-test: {said}"
    );
    let v = status(&s);
    let log = v["log"].to_string();
    assert!(log.contains("found a finished build of"), "{log}");
    assert!(
        log.contains("testing") || log.contains("self-test"),
        "{log}"
    );
    assert_eq!(v["build_where"], "found");
    assert!(!marker.exists(), "the build never ran");
    // The slot was never freed for it: the holder runs still.
    assert!(
        holder.try_wait().unwrap().is_none(),
        "the holder still has the slot"
    );
    let _ = holder.kill();
    let _ = holder.wait();
}

// ---- a build handed to a node, with a fake node ------------------------------------------------------

mod fake_node {
    use super::*;
    use mason_daemon::node_build::{
        build_runtime_on_node, lease_would_wait, BuildJob, BuiltFile, Need, Product,
    };
    use mason_daemon::node_fleet::FleetIo;
    use mason_daemon::update::{Runtimes, UpdateCfg};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use support::lw::*;

    /// A node that answers with `reply`, counting how often it was asked.
    struct Fake {
        asked: AtomicU32,
        reply: Mutex<Result<Vec<BuiltFile>, String>>,
    }

    impl FleetIo for Fake {
        fn package(
            &self,
            _: &Arc<mason_daemon::daemon::Daemon>,
            _: &UpdateCfg,
            _: &str,
            _: &str,
            _: bool,
        ) -> Result<Vec<u8>, String> {
            Err("no".into())
        }
        fn send(
            &self,
            _: &Arc<mason_daemon::daemon::Daemon>,
            _: &str,
            _: &[u8],
        ) -> Result<(), String> {
            Err("no".into())
        }
        fn pick_builder(
            &self,
            _: &Arc<mason_daemon::daemon::Daemon>,
            _: &Need,
        ) -> Option<(String, String)> {
            Some(("n1".into(), "marmot".into()))
        }
        fn node_build(
            &self,
            _: &Arc<mason_daemon::daemon::Daemon>,
            _: &str,
            _: &BuildJob,
        ) -> Result<Vec<BuiltFile>, String> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            self.reply.lock().unwrap().clone()
        }
    }

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    /// A Mach-O header for the other architecture than this machine's.
    fn wrong_arch_files(cfg: &UpdateCfg) -> Vec<BuiltFile> {
        let triple = match mason_daemon::node_runtime::host_arch() {
            "arm64" => "aarch64-apple-darwin",
            _ => "x86_64-apple-darwin",
        };
        let other = if triple.starts_with("aarch64") {
            0x0100_0007u32
        } else {
            0x0100_000Cu32
        };
        let mut b = vec![0xCF, 0xFA, 0xED, 0xFE];
        b.extend_from_slice(&other.to_le_bytes());
        let out = mason_daemon::node_runtime::cross_out_dir(&cfg.out_dir, triple).unwrap();
        ["masond", "step-host", "mason-mcp"]
            .iter()
            .map(|n| BuiltFile {
                path: format!("{out}/{n}"),
                bytes: b.clone(),
            })
            .collect()
    }

    fn setup(mode: &str, reply: Result<Vec<BuiltFile>, String>) -> (W, Arc<Fake>, UpdateCfg) {
        let w = world("window = \"20m\"\n", &[]);
        let cfg =
            UpdateCfg::parse(&format!("repo = \"x\"\nbuild_on_nodes = \"{mode}\"\n")).unwrap();
        let fake = Arc::new(Fake {
            asked: AtomicU32::new(0),
            reply: Mutex::new(reply),
        });
        w.d.nodes.set_io(fake.clone());
        std::fs::create_dir_all(&w.d.cfg.data_dir).unwrap();
        (w, fake, cfg)
    }

    /// The compile slot, held by someone else until the returned lease is dropped.
    fn hold_compile(w: &W) -> mason_daemon::sched::Lease {
        w.d.broker.set_limit("compile", 1).unwrap();
        let uses = std::collections::BTreeMap::from([("compile".to_string(), 1u32)]);
        mason_daemon::remote::fallback_lease(&w.d, "scratch", None, &uses, "holder")
            .unwrap()
            .expect("a lease")
    }

    fn go(w: &W, cfg: &UpdateCfg, would_wait: bool) -> Option<String> {
        let rt = Runtimes::new(&w.d.cfg.data_dir);
        build_runtime_on_node(&w.d, cfg, &rt, SHA, &Product::Coordinator, &|| would_wait)
    }

    #[test]
    fn never_asks_a_node_and_when_held_asks_only_when_the_lease_would_wait() {
        let (w, fake, cfg) = setup("never", Err("unreachable".into()));
        assert!(go(&w, &cfg, true).is_none());
        assert_eq!(fake.asked.load(Ordering::SeqCst), 0, "never");

        let (w, fake, cfg) = setup("when-held", Err("unreachable".into()));
        assert!(go(&w, &cfg, false).is_none());
        assert_eq!(
            fake.asked.load(Ordering::SeqCst),
            0,
            "a free slot is used here"
        );
        assert!(go(&w, &cfg, true).is_none());
        assert_eq!(
            fake.asked.load(Ordering::SeqCst),
            1,
            "held: the node is asked"
        );

        // The probe reads the broker: free, then held.
        assert!(!lease_would_wait(&w.d.broker, "probe", false));
        let _id = hold_compile(&w);
        assert!(lease_would_wait(&w.d.broker, "probe", false));

        let (_w, fake, cfg) = setup("always", Err("unreachable".into()));
        assert!(go(&_w, &cfg, false).is_none());
        assert_eq!(fake.asked.load(Ordering::SeqCst), 1, "always asks");
    }

    #[test]
    fn an_unreachable_node_or_the_wrong_architecture_leaves_the_local_build() {
        let (w, fake, cfg) = setup("always", Err("node marmot stopped answering".into()));
        assert!(go(&w, &cfg, true).is_none());
        let log = w.d.update_status.lock().unwrap().log.join("\n");
        assert!(
            log.contains("could not build") && log.contains("building here"),
            "{log}"
        );

        let (w, fake2, cfg) = setup(
            "always",
            Ok(wrong_arch_files(
                &UpdateCfg::parse("repo = \"x\"\n").unwrap(),
            )),
        );
        assert!(
            go(&w, &cfg, true).is_none(),
            "the wrong architecture is refused"
        );
        let rt = Runtimes::new(&w.d.cfg.data_dir);
        assert!(!rt.is_ready(SHA), "nothing was installed");
        assert_eq!(fake2.asked.load(Ordering::SeqCst), 1);
        let _ = fake;
    }

    #[test]
    fn a_runtime_that_appears_while_the_build_waits_is_used_and_nothing_is_built() {
        let w = world("window = \"20m\"\n", &[]);
        let marker = w.s.root.path().join("built");
        let cfg = UpdateCfg::parse(&format!(
            "repo = \"x\"\nbuild_on_nodes = \"never\"\nbuild = {:?}\n",
            format!("touch '{}'; exit 1", marker.display())
        ))
        .unwrap();
        let rt = Runtimes::new(&w.d.cfg.data_dir);
        std::fs::create_dir_all(&rt.root).unwrap();
        let _holder = hold_compile(&w);
        let h = {
            let (d, cfg, rt) = (w.d.clone(), cfg.clone(), rt.clone());
            std::thread::spawn(move || mason_daemon::update::build_leased(&d, &cfg, &rt, SHA, true))
        };
        // The update has asked for its slot and waits.
        wait_for("the build to wait for compile", 30, || {
            w.d.update_status
                .lock()
                .unwrap()
                .log
                .iter()
                .any(|l| l == mason_daemon::sched::OWNER_UPDATE_NOTE)
        });
        std::fs::create_dir_all(rt.dir(SHA)).unwrap();
        std::fs::write(rt.dir(SHA).join("READY"), "").unwrap();
        h.join().unwrap().expect("a finished build is a success");
        assert!(!marker.exists(), "nothing was built");
        let s = w.d.update_status.lock().unwrap().clone();
        assert!(
            s.log
                .iter()
                .any(|l| l.contains("found a finished build of 0123456789; not building")),
            "{:?}",
            s.log
        );
        assert_eq!(s.build_where.as_deref(), Some("found"));
        // The slot is still the holder's, and the update's request is gone.
        assert_eq!(w.d.broker.compile_holders().len(), 1);
    }

    #[test]
    fn a_finished_node_runtime_opens_no_compile_lease() {
        let w = world("window = \"20m\"\n", &[]);
        let cfg = UpdateCfg::parse("repo = \"x\"\nsign_identity = \"Test\"\n").unwrap();
        // The other architecture than this machine's, so that it is a cross build.
        let (arch, triple) = match mason_daemon::node_runtime::host_arch() {
            "arm64" => ("x86_64", "x86_64-apple-darwin"),
            _ => ("arm64", "aarch64-apple-darwin"),
        };
        let rt = Runtimes::new(&w.d.cfg.data_dir);
        let dir = rt.root.join("node").join(triple).join(SHA);
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["masond", "step-host", "SHA", "READY"] {
            std::fs::write(dir.join(f), f).unwrap();
        }
        // The only slot is held: a build that asked for a lease would wait for ever.
        let _holder = hold_compile(&w);
        let bytes = mason_daemon::node_fleet::RealIo
            .package(&w.d, &cfg, SHA, arch, true)
            .expect("the finished build is packed");
        assert!(!bytes.is_empty());
        assert_eq!(w.d.broker.compile_holders().len(), 1, "only the holder");
    }
}
