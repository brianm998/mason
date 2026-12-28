// SPDX-License-Identifier: GPL-3.0-or-later

//! The OS sandbox is off unless a registration turns it on, the owner is told so, and one that is
//! on fills the read lists (s3643). No timing assertions.

use crate::support::*;
use mason_adapters::sandbox::SandboxKind;
use mason_daemon::sandboxing::{agent_policy, Step};

#[test]
fn a_new_registration_gets_the_chosen_default() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    s.write_project("second", "true", "");
    let (pid, _) = d.register_project("second").unwrap();
    let p = d.project(pid).unwrap();
    assert_eq!(p.agent().sandbox, SandboxKind::None);
    let notice = p.sandbox_off_notice().expect("off is said");
    assert!(
        notice.contains("sandbox: off") && notice.contains("add the line `sandbox = "),
        "{notice}"
    );
    assert!(
        notice.contains("mason project reload --project second"),
        "{notice}"
    );
}

#[test]
fn an_existing_registration_without_the_key_keeps_none() {
    let s = Scratch::new("true", happy_script());
    s.write_project("old", "true", "");
    let before = std::fs::read_to_string(s.config_dir.join("projects/old.toml")).unwrap();
    let d = s.start();
    let pid = d.project_id_by_name("old").expect("registered at start");
    assert_eq!(d.project(pid).unwrap().agent().sandbox, SandboxKind::None);
    let after = std::fs::read_to_string(s.config_dir.join("projects/old.toml")).unwrap();
    assert_eq!(before, after, "the registration is not rewritten");
}

#[test]
fn doctor_and_project_show_report_the_sandbox_state() {
    // `mason doctor` and `mason project show` both print `sandbox_report`.
    let s = Scratch::new("true", happy_script());
    s.write_project("off", "true", "");
    s.write_project("on", "true", "sandbox = \"bubblewrap\"");
    let load = |id| mason_daemon::config::load_project(&s.config_dir, id).unwrap();
    let empty = tempfile::tempdir().unwrap();

    let (bad, line) = load("off").sandbox_report(Some(empty.path().as_os_str()));
    assert!(!bad && line.contains("sandbox: off"), "{line}");

    let on = load("on");
    assert_eq!(on.sandbox_off_notice(), None);
    let (bad, line) = on.sandbox_report(Some(empty.path().as_os_str()));
    assert!(bad && line.contains("`bwrap`"), "{line}");
    std::fs::write(empty.path().join("bwrap"), "").unwrap();
    let (bad, line) = on.sandbox_report(Some(empty.path().as_os_str()));
    assert!(!bad && line.starts_with("sandbox: bubblewrap."), "{line}");
}

#[test]
fn a_sandboxed_agent_policy_fills_the_read_lists() {
    let s = Scratch::new("true", happy_script());
    s.write_project("off", "true", "");
    s.write_project("on", "true", "sandbox = \"sandbox-exec\"");
    let cfg = s.config();
    let load = |id| mason_daemon::config::load_project(&s.config_dir, id).unwrap();
    let wt = cfg.data_dir.join("w/t1");
    let other = s.root.path().join("other-checkout");
    let home = s.root.path().join("home");
    let step = Step {
        task: Some(1),
        home: Some(home.clone()),
        other_checkouts: vec![load("on").path.clone(), other.clone()],
        agent_bin: None,
    };
    assert_eq!(agent_policy(&cfg, &load("off"), &wt, &step), None);
    let p = agent_policy(&cfg, &load("on"), &wt, &step).expect("on");
    for denied in [&home.join(".ssh"), &cfg.data_dir, &cfg.config_dir, &other] {
        assert!(
            p.deny_read.contains(denied),
            "{denied:?}: {:?}",
            p.deny_read
        );
    }
    assert!(
        !p.deny_read.contains(&load("on").path),
        "its own checkout stays readable"
    );
    for allowed in [&wt, &cfg.task_dir(1), &cfg.sockets_dir()] {
        assert!(
            p.allow_read.contains(allowed),
            "{allowed:?}: {:?}",
            p.allow_read
        );
    }
}
