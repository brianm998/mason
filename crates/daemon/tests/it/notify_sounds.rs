// SPDX-License-Identifier: GPL-3.0-or-later

// The sound-player test is unix-only (shell scripts, file modes); on Windows its helpers are idle.
#![cfg_attr(not(unix), allow(unused_imports, dead_code))]

#[cfg_attr(not(unix), allow(unused_imports))]
use crate::support::{wait_for, Scratch};
use mason_core::{Entry, Event, EventKind, Priority, Route, State, TaskId, Timestamp, TrustSource};
#[cfg_attr(not(unix), allow(unused_imports))]
use mason_daemon::{attention, daemon::now_ms, notify, Daemon};
use mason_store::Appended;
use serde_json::json;
#[cfg_attr(not(unix), allow(unused_imports))]
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

fn append(d: &Daemon, kind: EventKind) -> Appended {
    d.store
        .append(Event {
            at: Timestamp(now_ms()),
            kind,
        })
        .unwrap()
}

fn file(d: &Daemon, project: &str, title: &str) -> TaskId {
    let event = append(
        d,
        EventKind::TaskFiled {
            project: d.project_id_by_name(project).unwrap(),
            title: title.into(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: true,
            proposed: false,
            blockers: vec![],
            not_before: None,
        },
    );
    event
        .effects
        .iter()
        .find_map(|effect| match effect {
            mason_core::Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap()
}

#[cfg(unix)]
fn enter(d: &Daemon, task: TaskId, state: State, step: &str) {
    append(
        d,
        EventKind::Admitted {
            task,
            entry: Some(Entry {
                def: String::new(),
                step: step.into(),
                state,
                route: Route::Flag,
            }),
        },
    );
}

fn world() -> Scratch {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("star", "true", "");
    s
}

#[test]
fn a_minority_failure_sets_the_summary_sound() {
    let s = world();
    let d = s.start_with(|c| c.attention_interval = Duration::from_secs(3600));
    let now = now_ms();
    for project in ["scratch", "scratch", "scratch", "scratch", "star", "star"] {
        let task = file(&d, project, "Landed task");
        d.store
            .enqueue_announcement(
                &format!("landed:{task}"),
                "landed",
                "Landed.",
                true,
                true,
                now,
            )
            .unwrap();
    }
    let failed = file(&d, "star", "Failed task");
    d.store
        .enqueue_announcement(
            &format!("alert:failed:{failed}:{now}:initial:11"),
            "failed",
            "Failed.",
            true,
            true,
            now,
        )
        .unwrap();

    let got = notify::claim_at(&d, "monitor", false, now);
    let rows = got["announcements"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{got}");
    assert_eq!(rows[0]["sound_name"], "broke");
    assert_eq!(rows[0]["sound"], true);
    assert_eq!(
        rows[0]["sentence"],
        "7 tasks need you: 4 scratch and 2 star landed, 1 star failed; come have a look."
    );
}

#[cfg(unix)]
#[test]
fn the_daemon_plays_the_type_sound_before_speaking() {
    let s = world();
    let root = s.root.path();
    let log = root.join("played");
    let sound = root.join("fake-afplay");
    let say = root.join("fake-say");
    for (command, label) in [(&sound, "sound"), (&say, "speech")] {
        fs::write(command, format!(
            "#!/bin/sh\n# SPDX-License-Identifier: GPL-3.0-or-later\n[ \"$#\" -eq 1 ] || exit 1\nprintf '%s\\n' \"{label}:$1\" >> \"{}\"\n",
            log.display()
        )).unwrap();
        fs::set_permissions(command, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(
        s.config_dir.join("notify.toml"),
        format!("[speech]\ndaemon = true\ncommand = [{}]\n", json!(say)),
    )
    .unwrap();
    let d = s.start_with(|c| {
        c.attention_interval = Duration::from_secs(3600);
        c.reload_interval = Duration::from_secs(3600);
        c.speech_sound_player = Some(sound);
    });
    // The first pass establishes which tasks had landed before announcements began.
    notify::tick(&d);
    for project in ["scratch", "scratch", "star"] {
        let task = file(&d, project, "Landed task");
        enter(&d, task, State::Landing, "land");
        append(&d, EventKind::StepSucceeded { task, next: None });
    }

    let played = || fs::read_to_string(&log).unwrap_or_default();
    let wait_for_lines = |count| {
        wait_for("the speaker to log its commands", 30, || {
            notify::tick(&d);
            played().lines().count() >= count
        });
    };
    let landing = [
        "sound:/System/Library/Sounds/Glass.aiff",
        "speech:2 scratch tasks and 1 star task have landed; come have a look.",
    ];
    wait_for_lines(2);
    assert_eq!(played().lines().collect::<Vec<_>>(), landing);

    let failed = file(&d, "star", "Failure");
    enter(&d, failed, State::Testing, "test");
    append(
        &d,
        EventKind::StepFailed {
            task: failed,
            reason: "the test failed".into(),
            class: None,
            cause: None,
        },
    );
    attention::sync_alerts(&d);
    wait_for_lines(4);
    let after_failure = played();
    let lines: Vec<_> = after_failure.lines().collect();
    assert_eq!(lines.len(), 4, "{after_failure}");
    assert_eq!(&lines[..2], &landing);
    assert_eq!(lines[2], "sound:/System/Library/Sounds/Basso.aiff");
    assert!(
        lines[3].starts_with(&format!(
            "speech:star issue {failed}, Failure, failed because"
        )),
        "{after_failure}"
    );

    d.store
        .enqueue_announcement(
            "speech-only",
            "landed",
            "Speech only.",
            false,
            true,
            now_ms(),
        )
        .unwrap();
    wait_for_lines(5);
    let after_speech_only = played();
    assert_eq!(
        after_speech_only.lines().collect::<Vec<_>>(),
        [lines.as_slice(), &["speech:Speech only."]].concat()
    );
}
