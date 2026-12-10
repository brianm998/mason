// SPDX-License-Identifier: GPL-3.0-or-later

//! The release-setup rehearsal (task 1704): three fixture repositories go through the setup
//! session with scripted owner answers, and the tasks the session files are compared with an
//! expected list per fixture.
//!
//! The agent is scripted (the fake agent plays one scripted turn per owner message), so what this
//! checks is the daemon's side of the session: the prompt it is given, the filing path, the
//! de-duplication against open tasks, and that no secret value reaches the report or the chat.
//! `prompts_eval` has no release-setup step and grades with an LLM, so the deterministic comparison
//! lives here (decision 1916). Nothing waits for a time, only for the events the session stores.

use crate::support;
use mason_core::TrustSource;
use mason_daemon::{release_setup as rs, usersession as us, Daemon};
use serde_json::{json, Value};
use std::sync::Arc;
use support::*;

/// A fake secret planted in the project's agent environment. It must appear nowhere.
const CANARY: &str = "canary-9f3a7c1e-NOT-A-REAL-SECRET";

pub(super) struct Fixture {
    pub(super) name: &'static str,
    pub(super) files: Vec<(&'static str, &'static str)>,
    /// Open tasks the project already has: `(title)`.
    pub(super) open: Vec<&'static str>,
    /// One scripted turn per owner message, the first being the owner's request to begin.
    pub(super) turns: Vec<Value>,
    pub(super) answers: Vec<&'static str>,
    /// The titles the session must file, in the normalised form, as `(title, is_owner_task)`.
    pub(super) expect_filed: Vec<(&'static str, bool)>,
    /// The open tasks the session must link instead of filing, by title.
    pub(super) expect_linked: Vec<&'static str>,
}

pub(super) fn code(title: &str) -> Value {
    json!({"call": {"tool": "file_task", "args": {"kind": "code", "title": title,
        "body": format!("{title}.\n\n**Change.** As the setup plan says.")}}})
}

pub(super) fn owner(title: &str, name: &str, scope: &str) -> Value {
    json!({"call": {"tool": "file_task", "args": {"kind": "owner_action", "title": title,
        "summary": "The first release needs it, and only the owner holds the account.",
        "checklist": [{"name": name, "scope": scope,
            "how": "Create it as the setup plan describes",
            "encode": "base64 -i file | pbcopy",
            "verify": "mason release secrets scratch"}]}}})
}

pub(super) fn progress(step: &str) -> Value {
    json!({"call": {"tool": "setup_progress", "args": {"step": step, "state": "done"}}})
}

fn fixture_a() -> Fixture {
    Fixture {
        name: "A: an empty Rust CLI",
        files: vec![
            (
                "Cargo.toml",
                "[package]\nname = \"tool\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            ("src/main.rs", "fn main() { println!(\"hi\"); }\n"),
        ],
        open: vec![],
        turns: vec![
            json!([progress("inventory"), {"say": "Class A: nothing releases today (Cargo.toml:3). One train? 1. yes (recommended)"}]),
            json!([
                progress("decisions"),
                progress("plan"),
                code("Add .mason/release.toml for the tool train"),
                code("Write the version and build number from one place"),
                code("Add the cli-multi-os release workflow"),
                code("Run the first dry run and the first release"),
                owner("Add the MINISIGN secrets", "MINISIGN_SECRET_KEY", "repo"),
                {"say": "Filed 4 code tasks and 1 owner task."}
            ]),
        ],
        answers: vec!["One train, yes."],
        expect_filed: vec![
            ("add mason release toml for the tool train", false),
            ("write the version and build number from one place", false),
            ("add the cli multi os release workflow", false),
            ("run the first dry run and the first release", false),
            ("add the minisign secrets", true),
        ],
        expect_linked: vec![],
    }
}

fn fixture_b() -> Fixture {
    Fixture {
        name: "B: a macOS app released by a script, version-only tags",
        files: vec![
            ("release.sh", "#!/bin/sh\nset -e\nv=$1\nagvtool new-marketing-version $v\ngit tag v$v\ngit push origin v$v\nnotarytool submit app.zip\ngh release create v$v app.zip\n"),
            ("App/Info.plist", "<plist><dict><key>CFBundleVersion</key><string>1</string></dict></plist>\n"),
        ],
        open: vec![],
        turns: vec![
            json!([progress("inventory"), {"say": "Class B: release.sh:3-8 releases from your Mac; tags are version-only (release.sh:5). Keep the script as the starter? 1. yes (recommended)"}]),
            json!([
                progress("decisions"),
                progress("plan"),
                code("Add a script-train .mason/release.toml for release.sh"),
                code("Write the build number into CFBundleVersion"),
                code("Tag every build with its build number"),
                code("Print step markers and exit codes from release.sh"),
                code("Make release.sh create a draft release"),
                code("Run the first dry run"),
                owner("Add the Developer ID certificate secrets", "DEVELOPER_ID_CERT_P12", "repo"),
                owner("Add the App Store Connect key secrets", "ASC_KEY_P8", "repo"),
                {"say": "Filed 6 code tasks and 2 owner tasks."}
            ]),
        ],
        answers: vec!["Keep the script."],
        expect_filed: vec![
            ("add a script train mason release toml for release sh", false),
            ("write the build number into cfbundleversion", false),
            ("tag every build with its build number", false),
            ("print step markers and exit codes from release sh", false),
            ("make release sh create a draft release", false),
            ("run the first dry run", false),
            ("add the developer id certificate secrets", true),
            ("add the app store connect key secrets", true),
        ],
        expect_linked: vec![],
    }
}

const WORKFLOW_C: &str = "on:\n  push:\n    tags: ['v*']\njobs:\n  play:\n    steps:\n      - run: ./gradlew bundleRelease -PversionCode=$(echo ${GITHUB_REF_NAME#v} | tr -d .)\n      - uses: r0adkll/upload-google-play@v1\n        with:\n          serviceAccountJsonPlainText: ${{ secrets.PLAY_SERVICE_ACCOUNT_JSON }}\n          track: production\n      - uses: softprops/action-gh-release@v2\n        with:\n          files: app.aab\n";

fn fixture_c() -> Fixture {
    Fixture {
        name: "C: a release workflow MASON does not drive",
        files: vec![
            (".github/workflows/release.yml", WORKFLOW_C),
            (
                "android/app/build.gradle.kts",
                "android { defaultConfig { versionName = \"1.4.2\" } }\n",
            ),
            (
                "ios/App.xcodeproj/project.pbxproj",
                "CURRENT_PROJECT_VERSION = 1;\nMARKETING_VERSION = 1.4.2;\n",
            ),
        ],
        open: vec!["Stop the release workflow publishing"],
        turns: vec![
            json!([progress("inventory"), {"say": "Class C: release.yml:2-3 fires on a tag; C15 missing (release.yml:12 uploads to production, release.yml:14 publishes); C1-C3 missing (release.yml:7 derives versionCode from the tag). Keep your tag scheme with a build number? 1. yes (recommended)"}]),
            json!([
                progress("decisions"),
                progress("plan"),
                code("Stop the release workflow publishing."),
                code("Remove the Play production track from the release workflow"),
                code("Derive versionCode and CURRENT_PROJECT_VERSION from the build number"),
                code("Add the build number to the tag scheme"),
                code("Make the release workflow upload to the draft release MASON creates"),
                code("Check the secrets in the first step of the release workflow"),
                code("Add .mason/release.toml for the app train"),
                owner("Add the Play service account secret", "PLAY_SERVICE_ACCOUNT_JSON", "env:release"),
                {"say": "Linked 1 open task, filed 6 code tasks and 1 owner task."}
            ]),
        ],
        answers: vec!["Yes, add the build number to the tags."],
        expect_filed: vec![
            (
                "remove the play production track from the release workflow",
                false,
            ),
            (
                "derive versioncode and current project version from the build number",
                false,
            ),
            ("add the build number to the tag scheme", false),
            (
                "make the release workflow upload to the draft release mason creates",
                false,
            ),
            (
                "check the secrets in the first step of the release workflow",
                false,
            ),
            ("add mason release toml for the app train", false),
            ("add the play service account secret", true),
        ],
        expect_linked: vec!["Stop the release workflow publishing"],
    }
}

pub(super) fn wait_turns(d: &Arc<Daemon>, id: u64, turns: u32) {
    wait_for("the reply to finish", 60, || {
        d.store
            .owner_session(id)
            .unwrap()
            .is_some_and(|s| s.state == "open" && s.turns >= turns)
    });
}

pub(super) struct Outcome {
    pub(super) filed: Vec<(String, bool)>,
    pub(super) linked: Vec<u64>,
    pub(super) report: String,
    pub(super) texts: Vec<String>,
}

pub(super) fn rehearse(f: &Fixture) -> Outcome {
    // An open task stays open: its explore step holds until the rehearsal ends.
    let gate = tempfile::tempdir().unwrap();
    let gate_file = gate.path().join("go");
    let hold =
        json!([{"sh": format!("while [ ! -f {} ]; do sleep 0.05; done", gate_file.display())}]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"release-setup": f.turns.clone(), "explore": [hold]}}),
    );
    // The canary sits in the environment the agent runs with.
    {
        use std::io::Write;
        let path = s.config_dir.join("projects").join("scratch.toml");
        let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        writeln!(file, "RELEASE_SIGNING_PASSWORD = \"{CANARY}\"").unwrap();
    }
    s.push_files(&f.files, "the fixture");
    s.prefetch();
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    let opened: Vec<u64> = f
        .open
        .iter()
        .map(|t| {
            file_task_as(
                &d,
                t,
                "An earlier survey filed this.",
                false,
                TrustSource::Owner,
                false,
            )
            .0
        })
        .collect();
    let started = rs::start(&d, "scratch", "brian").unwrap();
    let sid = started["session"]["id"].as_u64().unwrap();
    wait_turns(&d, sid, 1);
    for (i, a) in f.answers.iter().enumerate() {
        us::post(&d, sid, a, "brian").unwrap();
        wait_turns(&d, sid, 2 + i as u32);
    }

    let w = d.world().unwrap();
    let mut filed: Vec<(String, bool)> = w
        .tasks
        .values()
        .filter(|t| !opened.contains(&t.id.0))
        .map(|t| {
            (
                rs::norm_title(&t.title),
                w.owner_actions.contains_key(&t.id),
            )
        })
        .collect();
    filed.sort();
    let msgs = d.store.owner_messages(sid, 0).unwrap();
    let mut linked: Vec<u64> = msgs
        .iter()
        .filter_map(|m| serde_json::from_str::<Value>(&m.meta).ok())
        .filter(|m| m["what"] == "linked")
        .filter_map(|m| m["task"].as_u64())
        .collect();
    linked.sort();
    let mut report = format!("fixture {}\n", f.name);
    for (t, o) in &filed {
        report.push_str(&format!("filed {}{t}\n", if *o { "(owner) " } else { "" }));
    }
    for n in &linked {
        report.push_str(&format!("linked #{n}\n"));
    }
    // The canary is nowhere: not in the report, not in a chat message, notice or tool reply.
    assert!(!report.contains(CANARY));
    for m in &msgs {
        assert!(!m.text.contains(CANARY), "{}", m.text);
        assert!(!m.meta.contains(CANARY), "{}", m.meta);
    }
    for t in w.tasks.values() {
        assert!(!t.body.contains(CANARY) && !t.title.contains(CANARY));
    }
    let seed = rs::seed(
        &d,
        d.project(d.project_id_by_name("scratch").unwrap()).unwrap(),
    );
    assert!(!seed.contains(CANARY));
    // The open tasks reach the instructions as data.
    for t in &f.open {
        assert!(seed.contains(t), "{t}");
    }
    for (n, _) in opened.iter().zip(&f.open) {
        assert!(linked.contains(n), "#{n} should be linked");
    }
    std::fs::write(&gate_file, "").unwrap();
    let texts = msgs
        .iter()
        .flat_map(|m| [m.text.clone(), m.meta.clone()])
        .collect();
    Outcome {
        filed,
        linked,
        report,
        texts,
    }
}

pub(super) fn check(f: Fixture) {
    let out = rehearse(&f);
    let mut want: Vec<(String, bool)> = f
        .expect_filed
        .iter()
        .map(|(t, o)| (t.to_string(), *o))
        .collect();
    want.sort();
    assert_eq!(out.filed, want, "{}", out.report);
    assert_eq!(out.linked.len(), f.expect_linked.len(), "{}", out.report);
    println!("{}", out.report);
}

#[test]
fn fixture_a_an_empty_cli_gets_the_standard_setup() {
    check(fixture_a());
}

#[test]
fn fixture_b_a_script_released_app_keeps_its_script() {
    check(fixture_b());
}

#[test]
fn fixture_c_a_workflow_that_publishes_gets_the_c15_and_build_number_tasks_and_links_the_open_one()
{
    let f = fixture_c();
    // C15 (publish removal, production track) and the build-number gaps are in the expected set.
    let all: Vec<&str> = f.expect_filed.iter().map(|(t, _)| *t).collect();
    assert!(all.iter().any(|t| t.contains("production track")));
    assert!(all.iter().any(|t| t.contains("build number")));
    assert_eq!(
        f.expect_linked,
        vec!["Stop the release workflow publishing"]
    );
    check(f);
}

#[test]
fn an_override_on_the_base_commit_replaces_the_built_in_and_a_worktree_edit_does_not() {
    let s = Scratch::new(
        "true",
        json!({"steps": {"release-setup": [[{"say": "ready"}]]}}),
    );
    s.prefetch();
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    let p = d
        .project(d.project_id_by_name("scratch").unwrap())
        .unwrap()
        .clone();
    // An uncommitted edit in the owner's checkout is ignored.
    let dir = s.repo.join(".mason/prompts");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("release-setup.md"), "WORKTREE {project}").unwrap();
    assert!(rs::seed(&d, &p).contains("release setup agent"));
    // A committed one on the base replaces it, and only the four placeholders are filled.
    s.push_files(
        &[(
            ".mason/prompts/release-setup.md",
            "OVERRIDE {project} {repo_path} {base_branch} {forge} {other}",
        )],
        "override",
    );
    s.prefetch();
    let seed = rs::seed(&d, &p);
    assert!(seed.starts_with("OVERRIDE scratch "), "{seed}");
    assert!(
        seed.contains("{other}") && !seed.contains("{forge}"),
        "{seed}"
    );
    assert!(!seed.contains("release setup agent"));
}
