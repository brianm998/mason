// SPDX-License-Identifier: GPL-3.0-or-later

//! The star-like rehearsal case (task 1708): a fixture synthesized from the hand list of known
//! gaps of a macOS and iOS app that releases from a tag script. Nothing here is copied from, or
//! read from, any real repository. The scripted session must report every gap (H1 to H8) with
//! `path:line` evidence, and each evidence line must exist in the fixture and contain the quoted
//! snippet. Like the other rehearsal cases, the agent is scripted, so this checks the daemon's side
//! and the fixture's evidence, not the model's judgement (decision 1932).

use super::release_setup_rehearsal::{check, code, owner, progress, rehearse, Fixture};
use serde_json::json;

struct Evidence {
    path: &'static str,
    line: usize,
    snippet: &'static str,
}

struct Finding {
    id: &'static str,
    item: &'static str,
    evidence: &'static [Evidence],
}

const FINDINGS: &[Finding] = &[
    Finding {
        id: "H1",
        item: "no bump script: the version is edited by hand in one Swift file",
        evidence: &[
            Evidence {
                path: "Sources/App/AppVersion.swift",
                line: 2,
                snippet: "static let appVersion = \"1.2.3\"",
            },
            Evidence {
                path: "release_github.sh",
                line: 3,
                snippet: "edit Sources/App/AppVersion.swift by hand",
            },
        ],
    },
    Finding {
        id: "H2",
        item: "tags carry no build number, so two builds of one version cannot coexist",
        evidence: &[Evidence {
            path: "release_github.sh",
            line: 6,
            snippet: "git tag -a \"release/$v\"",
        }],
    },
    Finding {
        id: "H3",
        item: "two workflows can each create a draft",
        evidence: &[
            Evidence {
                path: ".github/workflows/mac-release.yml",
                line: 17,
                snippet: "draft: true",
            },
            Evidence {
                path: ".github/workflows/ios-release.yml",
                line: 15,
                snippet: "draft: true",
            },
        ],
    },
    Finding {
        id: "H4",
        item: "generated notes are empty (direct-ci, no PRs), yet the app shows the published body",
        evidence: &[
            Evidence {
                path: ".github/workflows/mac-release.yml",
                line: 18,
                snippet: "generate_release_notes: true",
            },
            Evidence {
                path: "Sources/App/UpdateSheet.swift",
                line: 2,
                snippet: "shows the body of the latest published release",
            },
        ],
    },
    Finding {
        id: "H5",
        item: "a manual dispatch uploads to TestFlight: there is no safe dry run",
        evidence: &[
            Evidence {
                path: ".github/workflows/ios-release.yml",
                line: 3,
                snippet: "workflow_dispatch:",
            },
            Evidence {
                path: ".github/workflows/ios-release.yml",
                line: 12,
                snippet: "altool --upload-app",
            },
        ],
    },
    Finding {
        id: "H6",
        item: "a retry moves the tag",
        evidence: &[
            Evidence {
                path: "release_github.sh",
                line: 9,
                snippet: "git tag -f -a",
            },
            Evidence {
                path: "release_github.sh",
                line: 10,
                snippet: "git push -f",
            },
        ],
    },
    Finding {
        id: "H7",
        item: "local tags are stale against the remote",
        evidence: &[
            Evidence {
                path: "release_github.sh",
                line: 5,
                snippet: "git describe --tags",
            },
            Evidence {
                path: "ci/tag-snapshot.txt",
                line: 5,
                snippet: "refs/tags/release/1.2.3",
            },
        ],
    },
    Finding {
        id: "H8",
        item: "MARKETING_VERSION in the Xcode project is rewritten only at build time",
        evidence: &[
            Evidence {
                path: "App/App.xcodeproj/project.pbxproj",
                line: 2,
                snippet: "MARKETING_VERSION = 1.2.2;",
            },
            Evidence {
                path: "scripts/build-app.sh",
                line: 4,
                snippet: "MARKETING_VERSION = $v",
            },
        ],
    },
];

const FILES: &[(&str, &str)] = &[
    (
        "release_github.sh",
        "#!/bin/sh\nset -e\n# bump: edit Sources/App/AppVersion.swift by hand, then run this\nv=$1\ngit describe --tags --abbrev=0 >/dev/null\ngit tag -a \"release/$v\" -m \"release $v\"\ngit push origin \"release/$v\"\n# a retry after a failed push:\ngit tag -f -a \"release/$v\" -m \"release $v\"\ngit push -f origin \"release/$v\"\n",
    ),
    (
        "Sources/App/AppVersion.swift",
        "// The version is edited here by hand before each release.\nenum AppVersion { static let appVersion = \"1.2.3\" }\n",
    ),
    (
        "Sources/App/UpdateSheet.swift",
        "// The update sheet.\n// It shows the body of the latest published release.\n",
    ),
    (
        ".github/workflows/mac-release.yml",
        "name: mac-release\non:\n  push:\n    tags: ['release/*']\njobs:\n  build:\n    runs-on: macos-latest\n    steps:\n      - uses: actions/checkout@v4\n      - run: scripts/build-app.sh\n      - run: xcodebuild -scheme App archive\n      - uses: softprops/action-gh-release@v2\n        with:\n          files: App.zip\n          name: App ${{ github.ref_name }}\n          tag_name: ${{ github.ref_name }}\n          draft: true\n          generate_release_notes: true\n",
    ),
    (
        ".github/workflows/ios-release.yml",
        "name: ios-release\non:\n  workflow_dispatch:\n  push:\n    tags: ['release/*']\njobs:\n  build:\n    runs-on: macos-latest\n    steps:\n      - uses: actions/checkout@v4\n      - run: xcodebuild -scheme App-iOS archive\n      - run: xcrun altool --upload-app -f App.ipa\n      - uses: softprops/action-gh-release@v2\n        with:\n          files: App.ipa\n          draft: true\n",
    ),
    (
        "ci/tag-snapshot.txt",
        "# git ls-remote --tags origin, taken at the survey\n# the local clone's tags stop at release/1.2.1\nrefs/tags/release/1.2.1\nrefs/tags/release/1.2.2\nrefs/tags/release/1.2.3\n",
    ),
    (
        "App/App.xcodeproj/project.pbxproj",
        "// !$*UTF8*$!\nMARKETING_VERSION = 1.2.2;\n",
    ),
    (
        "scripts/build-app.sh",
        "#!/bin/sh\nset -e\nv=$(sed -n 's/.*appVersion = \"\\(.*\\)\".*/\\1/p' Sources/App/AppVersion.swift)\nsed -i '' \"s/MARKETING_VERSION = .*;/MARKETING_VERSION = $v;/\" App/App.xcodeproj/project.pbxproj\n",
    ),
];

/// The tasks the session files, with the gap each one closes (none for the first two).
const CODE_TASKS: &[&str] = &[
    "Add a bump script that writes the version in one place",
    "Add the build number to the release tag",
    "Make one workflow create the draft release",
    "Write release notes into the draft body",
    "Add a dry run that does not upload to TestFlight",
    "Never move a published tag on retry",
    "Fetch the remote tags before each release",
    "Write MARKETING_VERSION from the bump script",
    "Add .mason/release.toml for the app train",
    "Run the first dry run",
];

fn fixture_star_like() -> Fixture {
    let mut said = String::from("Class C: a tag script and two workflows. Gaps found:");
    for f in FINDINGS {
        said.push_str(&format!(" [{}] {}:", f.id, f.item));
        for e in f.evidence {
            said.push_str(&format!(" {}:{}", e.path, e.line));
        }
        said.push(';');
    }
    said.push_str(" One train? 1. yes (recommended)");
    let mut second = vec![progress("decisions"), progress("plan")];
    second.extend(CODE_TASKS.iter().map(|t| code(t)));
    second.push(owner(
        "Add the Developer ID certificate secret",
        "DEVELOPER_ID_CERT_P12",
        "repo",
    ));
    second.push(owner(
        "Add the App Store Connect key secret",
        "ASC_KEY_P8",
        "repo",
    ));
    second.push(json!({"say": "Filed 10 code tasks and 2 owner tasks."}));
    Fixture {
        name: "star-like: a tag script, two draft workflows, a Swift app",
        files: FILES.to_vec(),
        open: vec![],
        turns: vec![json!([progress("inventory"), {"say": said}]), json!(second)],
        answers: vec!["One train, yes."],
        expect_filed: vec![
            (
                "add a bump script that writes the version in one place",
                false,
            ),
            ("add the build number to the release tag", false),
            ("make one workflow create the draft release", false),
            ("write release notes into the draft body", false),
            ("add a dry run that does not upload to testflight", false),
            ("never move a published tag on retry", false),
            ("fetch the remote tags before each release", false),
            ("write marketing version from the bump script", false),
            ("add mason release toml for the app train", false),
            ("run the first dry run", false),
            ("add the developer id certificate secret", true),
            ("add the app store connect key secret", true),
        ],
        expect_linked: vec![],
    }
}

#[test]
fn star_like_rehearsal_finds_every_hand_list_item() {
    assert_eq!(FINDINGS.len(), 8);
    // The evidence resolves into the fixture: the file exists and the line holds the snippet.
    for f in FINDINGS {
        assert!(!f.evidence.is_empty(), "{}", f.id);
        for e in f.evidence {
            let (_, text) = FILES
                .iter()
                .find(|(p, _)| *p == e.path)
                .unwrap_or_else(|| panic!("{}: {} is not a fixture file", f.id, e.path));
            let line = text
                .lines()
                .nth(e.line - 1)
                .unwrap_or_else(|| panic!("{}: {}:{} is past the end", f.id, e.path, e.line));
            assert!(
                line.contains(e.snippet),
                "{}: {}:{} is {line:?}, not {:?}",
                f.id,
                e.path,
                e.line,
                e.snippet
            );
        }
    }
    // The session's posted text cites each finding with its evidence.
    let out = rehearse(&fixture_star_like());
    let all = out.texts.join("\n");
    for f in FINDINGS {
        assert!(all.contains(&format!("[{}]", f.id)), "{} missing", f.id);
        for e in f.evidence {
            let cite = format!("{}:{}", e.path, e.line);
            assert!(all.contains(&cite), "{}: {cite} not cited", f.id);
        }
    }
}

#[test]
fn star_like_rehearsal_files_the_expected_tasks() {
    check(fixture_star_like());
}
