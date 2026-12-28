// SPDX-License-Identifier: GPL-3.0-or-later

//! #3461: a node with room may take a suite whose runner label is not macOS. Data only; no
//! clocks are read.

use mason_daemon::nodes::Os;
use mason_daemon::place::{decide, Facts, Mode, NodeRoom, Place};

fn node(name: &str, os: Os, free: u32) -> NodeRoom {
    NodeRoom {
        nid: format!("id-{name}"),
        name: name.into(),
        free,
        os,
        ..Default::default()
    }
}

fn facts(suite_runs_on: Option<&str>, project: &str, nodes: Vec<NodeRoom>) -> Facts {
    Facts {
        project_runs_on: Some(project.into()),
        suite_runs_on: suite_runs_on.map(String::from),
        nodes,
        host_os: Os::Macos,
        ..Facts::plain(Mode::Remote)
    }
}

fn on(p: &Place, name: &str) -> bool {
    matches!(p, Place::Node { name: n, .. } if n == name)
}

#[test]
fn a_linux_label_from_the_project_default_goes_to_a_macos_node_with_room() {
    let f = facts(None, "ubuntu-latest", vec![node("marmot", Os::Macos, 2)]);
    assert!(on(&decide(&f), "marmot"), "{:?}", decide(&f));
}

#[test]
fn a_suite_that_names_ubuntu_goes_to_a_linux_node_and_not_to_a_macos_one() {
    let mac = facts(
        Some("ubuntu-latest"),
        "macos-14",
        vec![node("marmot", Os::Macos, 2)],
    );
    assert!(decide(&mac).is_github(), "{:?}", decide(&mac));
    let both = facts(
        Some("ubuntu-latest"),
        "macos-14",
        vec![node("marmot", Os::Macos, 9), node("vm", Os::Linux, 1)],
    );
    assert!(on(&decide(&both), "vm"), "{:?}", decide(&both));
}

#[test]
fn a_windows_label_goes_to_github_unless_a_windows_node_has_room() {
    let others = facts(
        Some("windows-2022"),
        "ubuntu-latest",
        vec![node("marmot", Os::Macos, 2), node("vm", Os::Linux, 2)],
    );
    assert!(decide(&others).is_github(), "{:?}", decide(&others));
    let win = facts(
        Some("windows-2022"),
        "ubuntu-latest",
        vec![node("marmot", Os::Macos, 2), node("pc", Os::Windows, 1)],
    );
    assert!(on(&decide(&win), "pc"), "{:?}", decide(&win));
}

#[test]
fn a_node_with_no_room_leaves_a_linux_suite_on_github() {
    // A node with no room is not in `nodes` at all (`rooms_for` leaves it out).
    let f = facts(None, "ubuntu-latest", vec![]);
    assert!(decide(&f).is_github(), "{:?}", decide(&f));
    let own = facts(Some("ubuntu-latest"), "ubuntu-latest", vec![]);
    assert!(decide(&own).is_github(), "{:?}", decide(&own));
}
