// SPDX-License-Identifier: GPL-3.0-or-later

//! The pure runner transitions (task 1695): every gate refuses with its own reason, cleanup per
//! outcome, retry, resume and the lock key.

use mason_releases::release_run::*;
use mason_releases::*;

const MASON: &str = include_str!("fixtures/valid-mason.toml");

fn train() -> Train {
    parse(MASON).unwrap().trains.remove(0)
}

fn facts() -> GateFacts {
    GateFacts {
        pinned_on_base: None,
        base_red: false,
        local_sha: "a".repeat(40),
        remote_sha: Some("a".repeat(40)),
        running: None,
        ci: Ci::Green,
        ci_override: None,
    }
}

fn refused(f: &GateFacts) -> Gate {
    gate(f).unwrap_err().gate
}

#[test]
fn a_clean_base_passes_the_gate() {
    assert_eq!(gate(&facts()).unwrap(), Vec::<String>::new());
}

#[test]
fn each_gate_refuses_with_its_own_name_and_reason() {
    let mut seen = vec![];
    let mut f = facts();
    f.base_red = true;
    seen.push(refused(&f));

    let mut f = facts();
    f.remote_sha = Some("b".repeat(40));
    let r = gate(&f).unwrap_err();
    assert!(
        r.reason.contains("aaaaaaaaaa") && r.reason.contains("bbbbbbbbbb"),
        "{r}"
    );
    seen.push(r.gate);
    f.remote_sha = None;
    assert_eq!(refused(&f), Gate::BaseNotRemote);

    let mut f = facts();
    f.running = Some(4);
    let r = gate(&f).unwrap_err();
    assert!(r.reason.contains("build 4"), "{r}");
    seen.push(r.gate);

    let mut f = facts();
    f.ci = Ci::Red;
    seen.push(refused(&f));
    f.ci = Ci::Unknown;
    assert_eq!(refused(&f), Gate::CiNotGreen);

    let kinds = vec!["testflight".to_string()];
    let r = releasable(
        &kinds,
        Some("secret `X` is missing: see owner-action task #9"),
    )
    .unwrap_err();
    assert!(r.reason.contains("task #9"));
    seen.push(r.gate);

    let kinds = vec!["app-store".to_string()];
    seen.push(releasable(&kinds, None).unwrap_err().gate);

    let p = plan(&train(), &Facts::default());
    seen.push(version_gate(&p, Some("x.y")).unwrap_err().gate);

    for g in Gate::ALL {
        assert_eq!(seen.iter().filter(|s| **s == g).count(), 1, "{}", g.name());
    }
}

#[test]
fn the_trains_own_destinations_are_private() {
    assert!(releasable(&destination_kinds(&train()), None).is_ok());
}

#[test]
fn an_override_needs_a_reason_and_is_logged() {
    let mut f = facts();
    f.ci = Ci::Red;
    f.ci_override = Some("  ".into());
    assert_eq!(refused(&f), Gate::CiNotGreen);
    f.ci_override = Some("the flaky lint job".into());
    let log = gate(&f).unwrap();
    assert_eq!(log.len(), 1);
    assert!(log[0].contains("owner override") && log[0].contains("flaky lint job"));
    // An override does not excuse a red base.
    f.base_red = true;
    assert_eq!(refused(&f), Gate::BaseRed);
}

#[test]
fn the_version_gate_names_the_rule() {
    let p = plan(&train(), &Facts::default());
    let v = version_gate(&p, None).unwrap();
    assert_eq!(v.build, 1);
    let r = version_gate(&p, Some("not a version")).unwrap_err();
    assert!(r.reason.starts_with("well-formed"), "{r}");
}

#[test]
fn cleanup_by_outcome() {
    assert_eq!(cleanup(None), None, "no decision while the run is going");
    let before = cleanup(Some(Ended::FailedBeforeUpload)).unwrap();
    assert!(before.delete_tag && before.delete_draft && before.revert_bump);
    assert!(!before.mark_draft_failed);
    let after = cleanup(Some(Ended::FailedAfterUpload)).unwrap();
    assert!(!after.delete_tag && !after.delete_draft && !after.revert_bump);
    assert!(after.mark_draft_failed);
    assert_eq!(cleanup(Some(Ended::Ready)), Some(Cleanup::default()));
    assert_eq!(cleanup(Some(Ended::Unconfirmed)), Some(Cleanup::default()));
    assert_eq!(
        cleanup(Some(Ended::Cancelled { uploaded: false })),
        Some(before)
    );
    assert_eq!(
        cleanup(Some(Ended::Cancelled { uploaded: true })),
        Some(Cleanup::default())
    );
}

#[test]
fn retry_never_moves_a_tag() {
    let new = Retry::NewBuild {
        version: "3.0.4".into(),
        build: 8,
    };
    assert_eq!(
        retry(Ended::FailedAfterUpload, true, "3.0.4", 8),
        Retry::RerunSameTag
    );
    assert_eq!(retry(Ended::FailedAfterUpload, false, "3.0.4", 8), new);
    assert_eq!(retry(Ended::FailedBeforeUpload, true, "3.0.4", 8), new);
    assert!(matches!(
        retry(Ended::Ready, true, "3.0.4", 8),
        Retry::Refused(_)
    ));
    assert!(matches!(
        retry(Ended::Unconfirmed, true, "3.0.4", 8),
        Retry::Refused(_)
    ));
}

#[test]
fn resume_picks_up_at_the_first_step_not_done() {
    let s = |n: &str, d| (n.to_string(), d);
    assert_eq!(resume_from(&[]), Resume::At("releasable"));
    let steps = vec![
        s("releasable", Done::Done),
        s("gate", Done::Done),
        s("version", Done::Started),
    ];
    assert_eq!(resume_from(&steps), Resume::At("version"));
    let steps = vec![
        s("releasable", Done::Done),
        s("gate", Done::Done),
        s("version", Done::Done),
        s("bump", Done::Skipped),
        s("push", Done::Done),
    ];
    assert_eq!(resume_from(&steps), Resume::At("build"));
    let steps = vec![s("releasable", Done::Done), s("gate", Done::Failed)];
    assert_eq!(resume_from(&steps), Resume::Failed("gate"));
    let all: Vec<_> = STEPS.iter().map(|n| s(n, Done::Done)).collect();
    assert_eq!(resume_from(&all), Resume::Complete);
    assert_eq!(next_step("draft"), None);
    assert_eq!(next_step("bump"), Some("push"));
}

#[test]
fn trains_that_bump_one_branch_share_a_lock() {
    assert_eq!(
        lock_key(1, Some("develop"), "a"),
        lock_key(1, Some("develop"), "b")
    );
    assert_ne!(
        lock_key(1, Some("develop"), "a"),
        lock_key(2, Some("develop"), "a")
    );
    assert_ne!(lock_key(1, None, "a"), lock_key(1, None, "b"));
}

#[test]
fn a_pinned_commit_is_judged_on_itself_not_on_the_tip() {
    let mut f = GateFacts {
        base_red: true,
        remote_sha: None,
        pinned_on_base: Some(true),
        ..facts()
    };
    assert!(gate(&f).is_ok());
    f.pinned_on_base = Some(false);
    assert_eq!(gate(&f).unwrap_err().gate, Gate::BaseNotRemote);
    f.pinned_on_base = Some(true);
    f.ci = Ci::Red;
    assert_eq!(gate(&f).unwrap_err().gate, Gate::CiNotGreen);
}
