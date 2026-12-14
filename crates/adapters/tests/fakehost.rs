// SPDX-License-Identifier: GPL-3.0-or-later

use mason_adapter_api::service::{Checks, GitHostAdapter, PrState, Review};
use mason_adapters::fakehost::FakeHost;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Barrier;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@localhost"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[test]
fn concurrent_prs_have_independent_state_and_leave_existing_numbers_intact() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let remote = tmp.path().join("host.git");
    let state = tmp.path().join("state");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["commit", "--allow-empty", "-m", "base"]);
    git(&repo, &["checkout", "-b", "clean"]);
    git(&repo, &["commit", "--allow-empty", "-m", "clean"]);
    let clean_sha = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["checkout", "-b", "red", "main"]);
    fs::write(repo.join("red"), "").unwrap();
    git(&repo, &["add", "red"]);
    git(&repo, &["commit", "-m", "red"]);
    let red_sha = git(&repo, &["rev-parse", "HEAD"]);
    git(tmp.path(), &["clone", "--bare", "repo", "host.git"]);

    let host = || FakeHost {
        dir: state.clone(),
        remote: remote.clone(),
        checks_cmd: Some("test ! -f red || { echo 'FAILED: red'; exit 1; }".into()),
        require_approval: true,
        merge_queue: false,
    };
    let existing = host().open_pr("main", "main", "existing", "").unwrap();
    assert_eq!(existing.number, 1);
    let prs = state.join("prs");
    fs::rename(prs.join("1.json"), prs.join("2.json")).unwrap();
    let original = fs::read(prs.join("2.json")).unwrap();
    fs::write(prs.join("100.counts"), "").unwrap();
    fs::write(prs.join("101.approved"), "").unwrap();

    let barrier = Barrier::new(2);
    let [clean, red] = std::thread::scope(|scope| {
        ["clean", "red"]
            .map(|head| {
                let barrier = &barrier;
                let host = host();
                scope.spawn(move || {
                    barrier.wait();
                    host.open_pr("main", head, head, "").unwrap().number
                })
            })
            .map(|handle| handle.join().unwrap())
    });
    assert_eq!(fs::read(prs.join("2.json")).unwrap(), original);
    let mut numbers = [clean, red];
    numbers.sort_unstable();
    assert_eq!(numbers, [3, 4]);

    let host = host();
    let status = host.pr_status(clean).unwrap();
    assert_eq!(status.head, clean_sha);
    assert_eq!(status.checks, Checks::Green);
    assert_eq!(status.state, PrState::Open);
    assert_eq!(status.review, Review::Required);
    let status = host.pr_status(red).unwrap();
    assert_eq!(status.head, red_sha);
    assert_eq!(status.checks, Checks::Red);
    assert_eq!(status.failed, ["red"]);
    assert_eq!(status.state, PrState::Open);
    assert_eq!(status.review, Review::Required);

    FakeHost::approve(&state, clean);
    assert_eq!(host.pr_status(clean).unwrap().review, Review::Satisfied);
    assert_eq!(host.pr_status(red).unwrap().review, Review::Required);
    host.close_pr(red).unwrap();
    assert_eq!(host.pr_status(red).unwrap().state, PrState::Closed);
    assert_eq!(host.pr_status(clean).unwrap().state, PrState::Open);
}
