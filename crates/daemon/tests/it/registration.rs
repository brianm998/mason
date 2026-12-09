// SPDX-License-Identifier: GPL-3.0-or-later

//! Registering a project while masond runs (`mason init` does this, so its first task needs no
//! restart).

use crate::support;
use support::*;

#[test]
fn a_new_project_is_registered_without_a_restart() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    assert!(d.project_id_by_name("second").is_none());

    // No file, or a file that does not load: refused, and nothing changes.
    assert!(d.register_project("second").is_err());
    std::fs::write(s.config_dir.join("projects/second.toml"), "= = nope").unwrap();
    assert!(d.register_project("second").is_err());
    assert!(d.project_id_by_name("second").is_none());

    s.write_project("second", "true", "");
    let (pid, new) = d.register_project("second").unwrap();
    assert!(new);
    assert_eq!(d.project_id_by_name("second"), Some(pid));
    assert!(d
        .world()
        .unwrap()
        .projects
        .values()
        .any(|p| p.name == "second"));
    let _ = d.current_def(pid);

    // Registering again answers with the same id and changes nothing.
    let (again, new) = d.register_project("second").unwrap();
    assert_eq!(again, pid);
    assert!(!new);
}

/// #2136: an edit only inside `[schedule.<name>]` is a change: reload lists `schedule`, installs
/// the file, and the next run of the schedule uses the new command.
#[test]
fn an_edit_inside_a_schedule_table_is_reloaded_and_the_next_run_uses_it() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let sched = |word: &str| {
        format!(
            "\n[schedule.cmd]\nkind = \"command\"\nevery = \"1h\"\ncommand = \"echo {word} >> {}\"\n",
            log.display()
        )
    };
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    s.write_project("scratch", "true", &sched("old"));
    let d = s.start();
    s.write_project("scratch", "true", &sched("new"));
    let changed = d.reload_registration("scratch").unwrap();
    assert!(changed.contains(&"schedule".to_string()), "{changed:?}");
    assert!(d.reload_registration("scratch").unwrap().is_empty());
    let pc = d.project(d.project_id_by_name("scratch").unwrap()).unwrap();
    let spec = pc
        .schedules()
        .into_iter()
        .find(|x| x.name == "cmd")
        .unwrap();
    mason_daemon::schedule::run_at(&d, pc, &spec, 1_800_000_000_000);
    let got = std::fs::read_to_string(&log).unwrap();
    assert_eq!(got.trim(), "new");
}
