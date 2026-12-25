// SPDX-License-Identifier: GPL-3.0-or-later

//! The two coverage maps of a project whose runs prefer this machine.

use mason_daemon::covmap::OnePass;
use mason_daemon::exitcov_job::may_use_github;
use mason_daemon::place::Mode;
use mason_daemon::remote::Executor;

#[test]
fn one_pass_at_a_time_works_in_a_map_directory() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let first = OnePass::take(a.path()).expect("nothing is at work yet");
    assert!(
        OnePass::take(a.path()).is_none(),
        "a second pass would take the checkout from the first"
    );
    assert!(OnePass::take(b.path()).is_some(), "another directory");
    assert!(first.end(), "the pass at work learns one was turned away");
    let next = OnePass::take(a.path()).expect("free again");
    assert!(!next.end(), "nobody was turned away this time");
}

#[test]
fn the_exit_script_map_goes_to_github_when_the_project_only_prefers_this_machine() {
    let node = Executor::Node {
        nid: "n1".into(),
        name: "n".into(),
    };
    for placed in [&Executor::Local, &node] {
        assert!(may_use_github(placed, Mode::FavorLocal));
        assert!(may_use_github(placed, Mode::FavorRemote));
        assert!(!may_use_github(placed, Mode::Local));
    }
}
