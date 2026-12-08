// SPDX-License-Identifier: GPL-3.0-or-later

//! The rules behind the Releases and Release views (#1690): what the next safe action is
//! after each outcome, when "Release now" is enabled, and how a train's history groups by
//! version. No I/O: the daemon gathers the facts and draws nothing itself.

/// What the owner should do next after a build ended with `outcome` (the outcome's name, as
/// in docs/releases.md "Outcomes of a build run"). Empty for a build that is fine or running.
pub fn next_action(outcome: &str) -> &'static str {
    match outcome {
        "failed-before-upload" => {
            "Nothing left the building and the tag and draft are gone. Fix the cause, then release again."
        }
        "failed-after-upload" => {
            "A build may have reached a store. The tag and draft stay: re-run the failed jobs, or watch the tag."
        }
        "unconfirmed" => "MASON could not confirm the result. Watch the tag to resume.",
        "cancelled" => "Stopped by the owner. Release again when ready.",
        _ => "",
    }
}

/// Whether "Release now" is on, and why not when it is off.
pub fn release_now(configured: bool, problem: Option<&str>, open_build: bool) -> (bool, String) {
    if !configured {
        return (false, "The project has no releases set up.".into());
    }
    if let Some(p) = problem {
        return (false, p.to_string());
    }
    if open_build {
        return (false, "A build of this train is already running.".into());
    }
    (true, String::new())
}

/// One build, as the history groups it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: u64,
    pub version: String,
    pub build: u64,
    pub public: bool,
}

/// A version with its builds, newest build first, and the public build when one is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub version: String,
    pub builds: Vec<Row>,
    pub public_build: Option<u64>,
}

/// Group `rows` by version. The newest version (by its newest build) comes first.
pub fn group_history(rows: &[Row]) -> Vec<Group> {
    let mut groups: Vec<Group> = vec![];
    let mut sorted: Vec<&Row> = rows.iter().collect();
    sorted.sort_by(|a, b| b.build.cmp(&a.build).then(b.id.cmp(&a.id)));
    for r in sorted {
        match groups.iter_mut().find(|g| g.version == r.version) {
            Some(g) => g.builds.push(r.clone()),
            None => groups.push(Group {
                version: r.version.clone(),
                builds: vec![r.clone()],
                public_build: None,
            }),
        }
    }
    for g in &mut groups {
        g.public_build = g.builds.iter().find(|b| b.public).map(|b| b.build);
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u64, v: &str, build: u64, public: bool) -> Row {
        Row {
            id,
            version: v.into(),
            build,
            public,
        }
    }

    #[test]
    fn history_groups_by_version_and_marks_the_public_build() {
        let g = group_history(&[
            row(1, "1.0.0", 1, false),
            row(2, "1.0.0", 2, true),
            row(3, "1.1.0", 3, false),
        ]);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].version, "1.1.0");
        assert_eq!(g[0].public_build, None);
        assert_eq!(g[1].builds[0].build, 2);
        assert_eq!(g[1].public_build, Some(2));
    }

    #[test]
    fn release_now_says_why_not() {
        assert!(!release_now(false, None, false).0);
        assert!(release_now(true, None, false).0);
        assert!(release_now(true, None, true).1.contains("running"));
        assert_eq!(release_now(true, Some("x"), false).1, "x");
    }

    #[test]
    fn every_failed_outcome_has_a_next_action() {
        for o in [
            "failed-before-upload",
            "failed-after-upload",
            "unconfirmed",
            "cancelled",
        ] {
            assert!(!next_action(o).is_empty(), "{o}");
        }
        assert_eq!(next_action("ready"), "");
    }
}
