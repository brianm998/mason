// SPDX-License-Identifier: GPL-3.0-or-later

use mason_core::*;
use mason_store::{migrations, Store, StoreError};
use rusqlite::Connection;
use std::path::PathBuf;

fn db() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("mason.db");
    (d, p)
}

fn ev(at: u64, kind: EventKind) -> Event {
    Event {
        at: Timestamp(at),
        kind,
    }
}

fn file(project: u64, title: &str) -> EventKind {
    EventKind::TaskFiled {
        project: ProjectId(project),
        title: title.into(),
        body: String::new(),
        priority: Priority::Normal,
        trust: TrustSource::Owner,
        explored: false,
        proposed: false,
        blockers: vec![],
        not_before: None,
    }
}

fn register(s: &Store) {
    s.append(ev(
        1,
        EventKind::ProjectRegistered {
            project: ProjectId(1),
            name: "p".into(),
        },
    ))
    .unwrap();
}

#[test]
fn sequence_numbers_are_contiguous_and_clients_resume() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    register(&s);
    for i in 0..9 {
        let a = s.append(ev(10 + i, file(1, "t"))).unwrap();
        assert_eq!(a.seq, i + 2);
    }
    assert_eq!(s.last_seq().unwrap(), 10);
    let all = s.read_since(0, 100).unwrap();
    assert_eq!(
        all.iter().map(|e| e.seq).collect::<Vec<_>>(),
        (1..=10).collect::<Vec<_>>()
    );
    // A client that saw up to 7 gets only 8, 9, 10.
    let missed = s.read_since(7, 100).unwrap();
    assert_eq!(
        missed.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![8, 9, 10]
    );
    assert_eq!(s.read_since(10, 100).unwrap(), vec![]);
    assert_eq!(s.read_since(0, 3).unwrap().len(), 3, "limit applies");
    s.verify().unwrap();
}

#[test]
fn refused_events_write_nothing() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    register(&s);
    let before = (
        s.last_seq().unwrap(),
        s.projection_dump().unwrap(),
        s.world().unwrap(),
    );
    let r = s.append(ev(5, EventKind::Approved { task: TaskId(99) }));
    assert!(matches!(r, Err(StoreError::Rejected(_))), "{r:?}");
    let r = s.append(ev(6, file(42, "no such project")));
    assert!(matches!(r, Err(StoreError::Rejected(_))));
    let after = (
        s.last_seq().unwrap(),
        s.projection_dump().unwrap(),
        s.world().unwrap(),
    );
    assert_eq!(before, after);
}

#[test]
fn effects_come_back_with_the_append() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    register(&s);
    let a = s.append(ev(2, file(1, "t"))).unwrap();
    assert_eq!(
        a.effects,
        vec![
            Effect::TaskCreated { task: TaskId(0) },
            Effect::WakeScheduler { task: TaskId(0) }
        ]
    );
}

/// A long, mixed scenario driven by a fixed pseudo-random sequence; refused
/// events are simply skipped, as a real caller would.
fn run_scenario(s: &Store, attempts: u64) -> u64 {
    let mut seed = 0x9E3779B97F4A7C15u64;
    let mut rnd = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    register(s);
    let mut accepted = 0;
    for i in 0..attempts {
        let task = TaskId(rnd(12));
        let kind = match rnd(14) {
            0..=2 => file(1, &format!("task\t{i}\nline")),
            3 => EventKind::Approved { task },
            4..=5 => EventKind::Admitted { task, entry: None },
            6..=8 => EventKind::StepSucceeded { task, next: None },
            9 => EventKind::SentBack {
                task,
                reason: "red".into(),
                to_step: String::new(),
            },
            10 => EventKind::QuestionAsked {
                task,
                question: "which?".into(),
            },
            11 => EventKind::Answered {
                task,
                decision: DecisionId(rnd(4)),
                answer: "yes".into(),
                step: String::new(),
            },
            12 => EventKind::StepFailed {
                task,
                reason: "x".into(),
                class: None,
                cause: None,
            },
            _ => match rnd(3) {
                0 => EventKind::Retried {
                    task,
                    to: State::Testing,
                    step: String::new(),
                    auto: false,
                },
                1 => EventKind::Canceled {
                    task,
                    delete_branch: false,
                },
                _ => EventKind::Paused { task },
            },
        };
        if s.append(ev(100 + i, kind)).is_ok() {
            accepted += 1;
        }
    }
    accepted
}

#[test]
fn projections_live_equal_rebuilt_equal_reopened() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let accepted = run_scenario(&s, 1500);
    assert!(
        accepted > 300,
        "scenario should exercise the store, got {accepted}"
    );
    s.verify().unwrap();
    let live_dump = s.projection_dump().unwrap();
    let live_world = s.world().unwrap();
    assert!(live_dump.len() > 10);

    // Rebuilding from the log gives the same projections and world.
    let rebuilt = s.rebuild_projections().unwrap();
    assert_eq!(rebuilt, live_world);
    assert_eq!(s.projection_dump().unwrap(), live_dump);
    s.verify().unwrap();
    drop(s);

    // And so does reopening.
    let s = Store::open(&p).unwrap();
    assert_eq!(s.world().unwrap(), live_world);
    assert_eq!(s.projection_dump().unwrap(), live_dump);
    s.verify().unwrap();
}

#[test]
fn log_is_append_only() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    register(&s);
    let raw = Connection::open(&p).unwrap();
    assert!(raw.execute("UPDATE events SET kind = 'tick'", []).is_err());
    assert!(raw.execute("DELETE FROM events", []).is_err());
    assert_eq!(s.last_seq().unwrap(), 1);
}

/// Keeps the text of every error-level event.
#[derive(Clone, Default)]
struct Errors(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

impl tracing::Subscriber for Errors {
    fn enabled(&self, m: &tracing::Metadata<'_>) -> bool {
        *m.level() == tracing::Level::ERROR
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, e: &tracing::Event<'_>) {
        struct Text(String);
        impl tracing::field::Visit for Text {
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                self.0.push_str(&format!("{}={v:?} ", f.name()));
            }
        }
        let mut t = Text(String::new());
        e.record(&mut t);
        self.0.lock().unwrap().push(t.0);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

fn meta(s: &Store, key: &'static str) -> Option<String> {
    s.read(move |c| {
        c.query_row("SELECT max(value) FROM meta WHERE key = ?1", [key], |r| {
            r.get(0)
        })
    })
    .unwrap()
}

#[test]
fn a_write_that_fails_half_way_changes_nothing() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let errors = Errors::default();
    let r = tracing::subscriber::with_default(errors.clone(), || {
        s.write(|c| {
            c.execute("INSERT INTO meta(key, value) VALUES ('half', '1')", [])?;
            c.execute("INSERT INTO no_such_table VALUES (1)", [])
        })
    });
    assert!(matches!(r, Err(StoreError::Sqlite(_))), "{r:?}");
    assert_eq!(meta(&s, "half"), None);

    let logged = errors.0.lock().unwrap().clone();
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(logged[0].contains("store.rs:"), "{logged:?}");
    assert!(logged[0].contains("no_such_table"), "{logged:?}");

    // The writer is left outside any transaction, so the next write lands.
    s.edit_meta("half", |_| Some("2".into())).unwrap();
    assert_eq!(meta(&s, "half").as_deref(), Some("2"));
}

#[test]
fn a_write_closure_with_its_own_transaction_still_commits() {
    let (_d, p) = db();
    {
        let s = Store::open(&p).unwrap();
        s.write(|c| {
            c.execute_batch(
                "SAVEPOINT own;
                 INSERT INTO meta(key, value) VALUES ('own', '1');
                 RELEASE own",
            )
        })
        .unwrap();
        // Store methods that used to open a transaction or a savepoint themselves.
        s.edit_meta("edited", |_| Some("1".into())).unwrap();
        s.note_passing("suite", &["a".into()], 1).unwrap();
        assert!(s.reserve_number(1, "decision", 0, 9, 1).unwrap().is_some());
        let card = |id| Some(format!("card {id}"));
        s.add_diagnosis_with_card(1, "v", "", "open", (1, 1), card)
            .unwrap();
        s.put_conflict_predictions("tip", vec![("a".into(), "b".into(), vec![])], 1)
            .unwrap();
        s.rename_project("p", "q").unwrap();
    }
    // Committed, not only visible to the connection that wrote it.
    let raw = Connection::open(&p).unwrap();
    for table in [
        "seen_passing",
        "number_reservations",
        "diagnoses",
        "conflict_predictions",
    ] {
        let n: i64 = raw
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "{table}");
    }
    let n: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM meta WHERE key IN ('own', 'edited')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 2);
}

#[test]
fn a_write_that_never_committed_is_gone_after_reopen() {
    let (_d, p) = db();
    {
        let s = Store::open(&p).unwrap();
        register(&s);
        s.append(ev(2, file(1, "kept"))).unwrap();
    }
    {
        // A writer that dies mid-transaction: log row and projection row
        // written, never committed.
        let mut raw = Connection::open(&p).unwrap();
        let tx = raw.transaction().unwrap();
        tx.execute(
            "INSERT INTO events(at, kind, payload) VALUES (3, 'tick', '')",
            [],
        )
        .unwrap();
        tx.execute(
            "UPDATE meta SET value = '3' WHERE key = 'projected_seq'",
            [],
        )
        .unwrap();
        std::mem::forget(tx); // no commit, no rollback call: like a killed process
        drop(raw);
    }
    let s = Store::open(&p).unwrap();
    assert_eq!(s.last_seq().unwrap(), 2);
    s.verify().unwrap();
}

#[test]
fn half_applied_projections_are_detected_and_repaired() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    register(&s);
    s.append(ev(2, file(1, "a"))).unwrap();
    s.append(ev(
        3,
        EventKind::Admitted {
            task: TaskId(0),
            entry: None,
        },
    ))
    .unwrap();
    s.verify().unwrap();
    // Damage a projection behind the store's back.
    let raw = Connection::open(&p).unwrap();
    raw.execute("UPDATE tasks SET state = 'landed'", [])
        .unwrap();
    assert!(matches!(s.verify(), Err(StoreError::Inconsistent(_))));
    s.rebuild_projections().unwrap();
    s.verify().unwrap();
}

#[test]
fn stale_projections_are_rebuilt_on_open() {
    let (_d, p) = db();
    {
        let s = Store::open(&p).unwrap();
        register(&s);
        s.append(ev(2, file(1, "a"))).unwrap();
    }
    let raw = Connection::open(&p).unwrap();
    raw.execute_batch("DELETE FROM tasks; DELETE FROM projects; UPDATE meta SET value='0' WHERE key='projected_seq';").unwrap();
    drop(raw);
    let s = Store::open(&p).unwrap();
    s.verify().unwrap();
    assert_eq!(s.projection_dump().unwrap().len(), 2);
}

#[test]
fn an_older_database_copy_migrates_and_the_original_is_untouched() {
    let (d, old_path) = db();
    // Build a genuine version-1 database (log only) holding events in the
    // on-disk text format. These literals also pin that format.
    {
        let mut c = Connection::open(&old_path).unwrap();
        migrations::migrate_to(&mut c, 1).unwrap();
        for (at, kind, payload) in [
            (1, "project_registered", "1\tdemo"),
            (2, "task_filed", "1\tfirst\\ttask\tnormal\towner\t0\t0\t\t-"),
            (3, "task_filed", "1\tsecond\thigh\toutside\t1\t1\t0\t-"),
            (4, "admitted", "0"),
        ] {
            c.execute(
                "INSERT INTO events(at, kind, payload) VALUES (?1, ?2, ?3)",
                rusqlite::params![at, kind, payload],
            )
            .unwrap();
        }
        assert_eq!(migrations::version(&c).unwrap(), 1);
    }
    let copy = d.path().join("copy.db");
    std::fs::copy(&old_path, &copy).unwrap();

    let s = Store::open(&copy).unwrap();
    assert_eq!(s.last_seq().unwrap(), 4);
    s.verify().unwrap();
    let dump = s.projection_dump().unwrap().join("\n");
    assert!(
        dump.contains("task 0|1|first\ttask|exploring|running"),
        "{dump}"
    );
    assert!(dump.contains("task 1|1|second|proposed|idle"), "{dump}");
    // New appends keep working after migration.
    s.append(ev(5, EventKind::Approved { task: TaskId(1) }))
        .unwrap();
    drop(s);

    let c = Connection::open(&copy).unwrap();
    assert_eq!(migrations::version(&c).unwrap(), migrations::SCHEMA_VERSION);
    let c = Connection::open(&old_path).unwrap();
    assert_eq!(
        migrations::version(&c).unwrap(),
        1,
        "the original stays at v1"
    );
}

#[test]
fn readers_see_consistent_progress_while_the_writer_works() {
    let (_d, p) = db();
    let s = std::sync::Arc::new(Store::open(&p).unwrap());
    register(&s);
    let r = {
        let s = s.clone();
        std::thread::spawn(move || {
            let mut seen = 0;
            while seen < 150 {
                for e in s.read_since(seen, 50).unwrap() {
                    assert_eq!(e.seq, seen + 1, "no gaps, no repeats");
                    seen = e.seq;
                }
            }
        })
    };
    for i in 0..149 {
        s.append(ev(2 + i, file(1, "t"))).unwrap();
    }
    r.join().unwrap();
}

#[test]
fn bugs_are_filed_and_listed_and_survive_reopen() {
    let (_d, p) = db();
    {
        let s = Store::open(&p).unwrap();
        register(&s);
        s.record_bug(10, "missed_job", "task 3 had no job").unwrap();
        s.record_bug(20, "missed_admit", "task 4").unwrap();
        assert_eq!(s.bugs().unwrap().len(), 2);
        s.verify().unwrap(); // bugs are not part of the log or the projections
    }
    let s = Store::open(&p).unwrap();
    assert_eq!(
        s.bugs().unwrap()[1],
        (20, "missed_admit".to_string(), "task 4".to_string())
    );
}

#[test]
fn definitions_are_remembered_by_hash() {
    let (_d, p) = db();
    {
        let s = Store::open(&p).unwrap();
        assert_eq!(s.definition("abc").unwrap(), None);
        s.put_definition("abc", "schema = 1\n", 5).unwrap();
        s.put_definition("abc", "something else", 6).unwrap(); // the first one wins: a hash names its text
        assert_eq!(
            s.definition("abc").unwrap().as_deref(),
            Some("schema = 1\n")
        );
    }
    let s = Store::open(&p).unwrap();
    assert_eq!(
        s.definition("abc").unwrap().as_deref(),
        Some("schema = 1\n")
    );
}

#[test]
fn runtime_overrides_need_an_owner_and_expire() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    assert!(
        s.add_override("web", "step.develop.model", "opus", "", 100, 200)
            .is_err(),
        "no owner"
    );
    assert!(
        s.add_override("web", "step.develop.model", "opus", "brian", 100, 100)
            .is_err(),
        "no expiry in the future"
    );
    assert!(s
        .add_override("web", "step.develop.model", "opus", "brian", 100, 50)
        .is_err());
    s.add_override("web", "step.develop.model", "opus", "brian", 100, 200)
        .unwrap();
    s.add_override("web", "step.test.max_rounds", "5", "brian", 100, 400)
        .unwrap();
    s.add_override("other", "step.develop.model", "x", "brian", 100, 400)
        .unwrap();
    // Setting the same key again replaces it.
    s.add_override("web", "step.develop.model", "sonnet", "brian", 150, 300)
        .unwrap();

    let at = |now| {
        s.overrides("web", now)
            .unwrap()
            .into_iter()
            .map(|o| (o.key, o.value, o.owner))
            .collect::<Vec<_>>()
    };
    assert_eq!(at(160).len(), 2);
    assert!(at(160).contains(&(
        "step.develop.model".to_string(),
        "sonnet".to_string(),
        "brian".to_string()
    )));
    // After the first expires only the other remains; expired ones are not in force even before cleanup.
    assert_eq!(
        at(350),
        vec![(
            "step.test.max_rounds".to_string(),
            "5".to_string(),
            "brian".to_string()
        )]
    );
    // Only the one that expired at 300 is gone; the two expiring at 400 are still in force.
    assert_eq!(s.expire_overrides(350).unwrap(), 1);
    assert_eq!(s.overrides("web", 350).unwrap().len(), 1);
    assert_eq!(s.overrides("other", 350).unwrap().len(), 1);
}

#[test]
fn task_overrides_are_per_task() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    s.set_task_override(3, "step.develop.model", "opus", "brian", 1)
        .unwrap();
    s.set_task_override(3, "skip", "test", "brian", 1).unwrap();
    s.set_task_override(4, "step.develop.model", "haiku", "brian", 1)
        .unwrap();
    assert_eq!(s.task_overrides(3).unwrap().len(), 2);
    assert_eq!(
        s.task_overrides(4).unwrap(),
        vec![("step.develop.model".to_string(), "haiku".to_string())]
    );
    assert_eq!(s.clear_task_override(3, "skip").unwrap(), 1);
    assert_eq!(s.task_overrides(3).unwrap().len(), 1);
}

#[test]
fn old_task_payloads_without_the_new_fields_still_replay() {
    // A v3-era database: the task events carry no step names, entries or pins.
    let (d, old_path) = db();
    {
        let mut c = Connection::open(&old_path).unwrap();
        migrations::migrate_to(&mut c, 3).unwrap();
        for (at, kind, payload) in [
            (1, "project_registered", "1\tdemo"),
            (2, "task_filed", "1\tt\tnormal\towner\t1\t0\t\t-\tbody"),
            (3, "admitted", "0"),
            (4, "step_succeeded", "0"),
            (5, "sent_back", "0\tred"),
            (6, "step_succeeded", "0"),
        ] {
            c.execute(
                "INSERT INTO events(at, kind, payload) VALUES (?1, ?2, ?3)",
                rusqlite::params![at, kind, payload],
            )
            .unwrap();
        }
    }
    let copy = d.path().join("copy.db");
    std::fs::copy(&old_path, &copy).unwrap();
    let s = Store::open(&copy).unwrap();
    s.verify().unwrap();
    let w = s.world().unwrap();
    let t = &w.tasks[&TaskId(0)];
    assert_eq!(t.state, State::Testing);
    assert_eq!(
        t.route,
        Some(Route::Flag),
        "explored + owner: the legacy rule"
    );
    let dump = s.projection_dump().unwrap().join("\n");
    assert!(
        dump.contains("|flag|"),
        "the projection has the route: {dump}"
    );
}

#[test]
fn reserved_numbers_start_above_the_floor_and_above_every_reservation() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    // Above the base's highest (42), then above the other task's reservation.
    let a = s.reserve_number(1, "exit", 42, 99, 10).unwrap().unwrap();
    let b = s.reserve_number(2, "exit", 42, 99, 11).unwrap().unwrap();
    assert_eq!((a.number, b.number), (43, 44));
    // A floor above every reservation wins.
    let c = s.reserve_number(3, "exit", 60, 99, 12).unwrap().unwrap();
    assert_eq!(c.number, 61);
    // Kinds count separately.
    let d = s
        .reserve_number(1, "decision", 20, 9999, 13)
        .unwrap()
        .unwrap();
    assert_eq!(d.number, 21);
}

#[test]
fn a_task_keeps_its_number_and_a_released_number_is_never_reused() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let a = s.reserve_number(1, "exit", 42, 99, 10).unwrap().unwrap();
    // Asking again (a retry, a restart) returns the same row, even with a higher floor.
    let again = s.reserve_number(1, "exit", 70, 99, 20).unwrap().unwrap();
    assert_eq!(a, again);
    assert_eq!(s.release_numbers(1).unwrap(), 1);
    assert!(s.reservations(1).unwrap()[0].released);
    // The next task does not get the released number.
    let b = s.reserve_number(2, "exit", 42, 99, 30).unwrap().unwrap();
    assert_eq!(b.number, a.number + 1);
    // The ceiling is a refusal, not an overflow.
    assert_eq!(
        s.reserve_number(3, "exit", 98, 99, 40)
            .unwrap()
            .unwrap()
            .number,
        99
    );
    assert_eq!(s.reserve_number(4, "exit", 42, 99, 41).unwrap(), None);
}

#[test]
fn reservations_survive_a_restart_and_the_counter_goes_on_from_them() {
    let (_d, p) = db();
    {
        let s = Store::open(&p).unwrap();
        s.reserve_number(1, "exit", 42, 99, 10).unwrap();
        s.reserve_number(2, "exit", 42, 99, 11).unwrap();
        s.release_numbers(2).unwrap();
    }
    let s = Store::open(&p).unwrap();
    assert_eq!(s.all_reservations().unwrap().len(), 2);
    let c = s.reserve_number(3, "exit", 42, 99, 12).unwrap().unwrap();
    assert_eq!(c.number, 45);
}

#[test]
fn two_tasks_claimed_at_once_never_share_a_number() {
    let (_d, p) = db();
    let s = std::sync::Arc::new(Store::open(&p).unwrap());
    let hs: Vec<_> = (1..=8u64)
        .map(|t| {
            let s = s.clone();
            std::thread::spawn(move || {
                s.reserve_number(t, "exit", 42, 99, t)
                    .unwrap()
                    .unwrap()
                    .number
            })
        })
        .collect();
    let mut got: Vec<u32> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    got.sort();
    got.dedup();
    assert_eq!(got.len(), 8);
}

#[test]
fn migration_12_applies_to_an_existing_database() {
    let (_d, p) = db();
    {
        let mut c = Connection::open(&p).unwrap();
        migrations::migrate_to(&mut c, 11).unwrap();
        assert_eq!(migrations::version(&c).unwrap(), 11);
    }
    let s = Store::open(&p).unwrap();
    s.verify().unwrap();
    assert!(s.progress_rows(None).unwrap().is_empty());
    drop(s);
    let c = Connection::open(&p).unwrap();
    assert_eq!(migrations::version(&c).unwrap(), migrations::SCHEMA_VERSION);
}

#[test]
fn live_progress_is_kept_per_run_and_dropped_when_not_open() {
    use mason_core::progress::{Figure, Progress, SubProgress};
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let mut a = Progress::new(7, "work", 100);
    a.output("t0r7-cmd", 0, b"x\ny\n", 150);
    a.offer_history_total(Some((0, 9)), 0);
    a.subs.push(SubProgress {
        name: "unit".into(),
        unit: "tests".into(),
        done: Figure::reported(3),
        total: Figure::reported(8),
        ..Default::default()
    });
    a.report_tokens(
        "t0r7-agent-1",
        mason_core::progress::Tokens {
            input: Some(4),
            output: Some(988),
            cache_read: Some(7664),
            cache_write: None,
            cost_nano_usd: Some(12_300_000),
        },
        160,
    );
    s.put_progress(0, &a).unwrap();
    // The log lines waiting to be pushed, the unfinished line and the line scan are not stored.
    a.pending_log.clear();
    a.partial.clear();
    a.scans.clear();
    s.put_progress(1, &Progress::new(8, "work", 100)).unwrap();
    let rows = s.progress_rows(Some(0)).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].1, a,
        "what was written comes back, marks and subs included"
    );
    // Written again, it is replaced, not added.
    a.output("t0r7-cmd", 4, b"z\n", 200);
    s.put_progress(0, &a).unwrap();
    assert_eq!(s.progress_rows(None).unwrap().len(), 2);
    assert_eq!(s.progress_rows(Some(0)).unwrap()[0].1.output.lines, 3);
    // At daemon start only the open runs keep theirs.
    assert_eq!(s.drop_progress_except(vec![8]).unwrap(), 1);
    let left = s.progress_rows(None).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].1.run, 8);
    s.drop_progress(8).unwrap();
    assert!(s.progress_rows(None).unwrap().is_empty());
}

#[test]
fn history_keeps_final_counts_per_project_and_step() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    for (run, done) in [(1u64, 10u64), (2, 20), (3, 30)] {
        s.record_history("web", 0, run, "work", done, done + 1, run * 1000, 5)
            .unwrap();
    }
    s.record_history("api", 1, 4, "work", 99, 99, 0, 6).unwrap();
    s.record_history("web", 0, 5, "check", 7, 7, 0, 7).unwrap();
    assert_eq!(
        s.history_samples("web", "work").unwrap(),
        vec![(10, 11), (20, 21), (30, 31)]
    );
    assert_eq!(s.history_samples("api", "work").unwrap(), vec![(99, 99)]);
    assert_eq!(
        s.history_gaps("web", "work").unwrap(),
        vec![1000, 2000, 3000]
    );
    // A run recorded twice counts once.
    s.record_history("web", 0, 1, "work", 10, 11, 0, 9).unwrap();
    assert_eq!(s.history_samples("web", "work").unwrap().len(), 3);
}

#[test]
fn migration_14_applies_to_an_existing_database() {
    let (_d, p) = db();
    {
        let mut c = Connection::open(&p).unwrap();
        migrations::migrate_to(&mut c, 13).unwrap();
        assert_eq!(migrations::version(&c).unwrap(), 13);
    }
    let s = Store::open(&p).unwrap();
    assert!(s.launches(1).unwrap().is_empty());
    drop(s);
    let c = Connection::open(&p).unwrap();
    assert_eq!(migrations::version(&c).unwrap(), migrations::SCHEMA_VERSION);
}

#[test]
fn launches_are_kept_per_run_in_order_and_survive_reopen() {
    use mason_store::LaunchRow;
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let row = |run, task, kind: &str, model: &str| LaunchRow {
        run,
        task,
        step: "develop".into(),
        kind: kind.into(),
        tier: "deep".into(),
        level: "medium".into(),
        model: model.into(),
        provider: "claude".into(),
        ..Default::default()
    };
    assert_eq!(s.record_launch(row(7, 1, "launch", "opus")).unwrap(), 1);
    assert_eq!(s.record_launch(row(7, 1, "retry", "fable")).unwrap(), 2);
    assert_eq!(s.record_launch(row(8, 2, "launch", "haiku")).unwrap(), 1);
    s.set_reported_model(7, "claude-fable-5-1").unwrap();
    drop(s);
    let s = Store::open(&p).unwrap();
    let l = s.launches(7).unwrap();
    assert_eq!(
        l.iter()
            .map(|r| (r.seq, r.kind.as_str(), r.model.as_str()))
            .collect::<Vec<_>>(),
        vec![(1, "launch", "opus"), (2, "retry", "fable")]
    );
    assert_eq!(l[0].reported_model, "");
    assert_eq!(l[1].reported_model, "claude-fable-5-1");
    assert_eq!(s.launches_for_task(2).unwrap().len(), 1);
    assert_eq!(s.launches_for_task(1).unwrap().len(), 2);
    s.verify().unwrap();
}

#[test]
fn host_losses_are_kept_per_task_and_survive_reopen() {
    use mason_store::HostLossRow;
    let (_d, p) = db();
    {
        let mut c = Connection::open(&p).unwrap();
        migrations::migrate_to(&mut c, 19).unwrap();
    }
    let s = Store::open(&p).unwrap();
    let row = |id: &str, task, at| HostLossRow {
        host_id: id.into(),
        task,
        run: 3,
        step: "test".into(),
        lost_at_ms: at,
        detail: "host pid 1 gone".into(),
        retried: true,
    };
    s.record_host_loss(row("t1r3-test", 1, 100)).unwrap();
    s.record_host_loss(row("t2r3-test", 2, 200)).unwrap();
    s.set_host_loss_retried("t2r3-test", false).unwrap();
    drop(s);
    let s = Store::open(&p).unwrap();
    assert_eq!(s.host_losses_for_task(1).unwrap().len(), 1);
    assert!(!s.host_losses_for_task(2).unwrap()[0].retried);
    assert_eq!(s.host_losses_since(150).unwrap().len(), 1);
    assert_eq!(s.host_losses_since(0).unwrap().len(), 2);
}

#[test]
fn migration_16_applies_on_15_and_usage_survives_reopening() {
    let (_d, p) = db();
    {
        let mut c = Connection::open(&p).unwrap();
        migrations::migrate_to(&mut c, 15).unwrap();
        assert_eq!(migrations::version(&c).unwrap(), 15);
    }
    let s = Store::open(&p).unwrap();
    s.put_usage_latest("main", 1000, "{\"a\":1}").unwrap();
    drop(s);
    let s = Store::open(&p).unwrap();
    assert_eq!(
        s.usage_latest().unwrap(),
        vec![("main".to_string(), 1000, "{\"a\":1}".to_string())]
    );
    drop(s);
    let c = Connection::open(&p).unwrap();
    assert_eq!(migrations::version(&c).unwrap(), migrations::SCHEMA_VERSION);
}

#[test]
fn migration_18_applies_on_17_and_holds_survive_reopening() {
    let (_d, p) = db();
    {
        let mut c = Connection::open(&p).unwrap();
        migrations::migrate_to(&mut c, 17).unwrap();
        assert_eq!(migrations::version(&c).unwrap(), 17);
    }
    let s = Store::open(&p).unwrap();
    let h = mason_store::AccountHold {
        account: "main".into(),
        kind: "limit".into(),
        why: "weekly limit".into(),
        since_ms: 5,
        until_ms: Some(900),
        backoff_ms: 0,
        probe_ms: 0,
        by: "pipeline".into(),
    };
    s.put_account_hold(h.clone()).unwrap();
    assert!(s.note_warning("main", "week", 900, 6).unwrap());
    assert!(!s.note_warning("main", "week", 900, 7).unwrap());
    assert!(s.note_warning("main", "week", 901, 8).unwrap());
    drop(s);
    let s = Store::open(&p).unwrap();
    assert_eq!(s.account_holds().unwrap(), vec![h]);
    assert_eq!(s.warnings().unwrap().len(), 2);
    assert!(s.clear_account_hold("main").unwrap());
    assert!(!s.clear_account_hold("main").unwrap());
    assert!(s.account_holds().unwrap().is_empty());
}

fn reading(at: u64, u: Option<f64>, resets: u64, state: &str) -> mason_store::UsageReading {
    mason_store::UsageReading {
        account: "main".into(),
        window: "5h".into(),
        at,
        utilization: u,
        resets_at: Some(resets),
        state: state.into(),
    }
}

#[test]
fn readings_are_thinned_to_one_per_five_minutes_and_pruned_after_eight_days() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let t0 = 10_000_000u64;
    assert!(s.record_reading(reading(t0, Some(0.1), 5, "ok")).unwrap());
    // Within five minutes, same state and reset: dropped.
    assert!(!s
        .record_reading(reading(t0 + 60, Some(0.2), 5, "ok"))
        .unwrap());
    // A changed state or reset is kept at once.
    assert!(s
        .record_reading(reading(t0 + 70, Some(0.2), 5, "warning"))
        .unwrap());
    assert!(s
        .record_reading(reading(t0 + 80, Some(0.0), 99, "warning"))
        .unwrap());
    // Five minutes after the last kept one.
    assert!(s
        .record_reading(reading(t0 + 80 + 300, Some(0.3), 99, "warning"))
        .unwrap());
    assert_eq!(s.readings_since(0).unwrap().len(), 4);
    // A write more than 8 days later drops the old ones.
    let late = t0 + 9 * 86400;
    assert!(s.record_reading(reading(late, None, 7, "ok")).unwrap());
    let left = s.readings_since(0).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].utilization, None);
}

#[test]
fn usage_runs_keep_only_reported_figures_and_each_attempt_apart() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let run = |attempt: &str, input: Option<u64>| mason_store::UsageRun {
        attempt: attempt.into(),
        task: 3,
        project: "demo".into(),
        step: "develop".into(),
        account: "main".into(),
        model: Some("opus".into()),
        input,
        at: 50,
        ..Default::default()
    };
    s.record_usage_run(run("k", Some(10))).unwrap();
    s.record_usage_run(run("ku1", None)).unwrap();
    let rows = s.usage_runs_since(0).unwrap();
    assert_eq!(rows.len(), 2);
    let ku1 = rows.iter().find(|r| r.attempt == "ku1").unwrap();
    assert_eq!(ku1.input, None);
    assert_eq!(ku1.cost_usd, None);
    assert_eq!(
        rows.iter().find(|r| r.attempt == "k").unwrap().input,
        Some(10)
    );
}

/// Task 2182: every CLI run of one attempt counts, and a run stored again replaces only itself.
#[test]
fn usage_parts_of_one_attempt_sum_and_a_replayed_part_does_not_double() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let run = |cost: f64, out: Option<u64>, ms: u64, at: u64| mason_store::UsageRun {
        attempt: "t9r4".into(),
        task: 9,
        project: "demo".into(),
        step: "develop".into(),
        account: "prepaid".into(),
        model: Some("opus".into()),
        output: out,
        cost_usd: Some(cost),
        at,
        adapter: "claude".into(),
        duration_ms: ms,
        ..Default::default()
    };
    s.record_usage_part("t9r4-1", run(0.708, Some(18_463), 600_000, 10))
        .unwrap();
    s.record_usage_part("t9r4-2", run(0.0696, Some(636), 60_000, 20))
        .unwrap();
    // Run 2 followed again from its start after a restart: the same figures, stored again.
    s.record_usage_part("t9r4-2", run(0.0696, Some(636), 60_000, 30))
        .unwrap();
    let rows = s.usage_runs_of_task(9).unwrap();
    assert_eq!(rows.len(), 1, "one row per attempt: {rows:?}");
    let r = &rows[0];
    assert!((r.cost_usd.unwrap() - 0.7776).abs() < 1e-9, "{r:?}");
    assert_eq!(r.output, Some(19_099));
    assert_eq!(r.input, None, "no run reported input");
    assert_eq!(r.duration_ms, 660_000);
    assert_eq!(r.at, 30);
    assert_eq!(s.usage_runs_since(0).unwrap(), rows);
    // A row from before parts existed is carried over as one part and still counts.
    drop(s);
    let (_d2, p2) = db();
    {
        let mut c = Connection::open(&p2).unwrap();
        let before = migrations::step_containing("CREATE TABLE usage_run_parts").unwrap();
        migrations::migrate_to(&mut c, before).unwrap();
        c.execute(
            "INSERT INTO usage_runs(attempt, task, project, step, account, cost_usd, at) \
             VALUES ('t9r4', 9, 'demo', 'develop', 'prepaid', 0.5, 5)",
            [],
        )
        .unwrap();
    }
    let s = Store::open(&p2).unwrap();
    s.record_usage_part("t9r4-3", run(0.25, Some(10), 1_000, 40))
        .unwrap();
    let rows = s.usage_runs_of_task(9).unwrap();
    assert_eq!(rows.len(), 1);
    assert!((rows[0].cost_usd.unwrap() - 0.75).abs() < 1e-9);
}

#[test]
fn migration_17_applies_to_a_version_16_database() {
    use mason_core::introspect::{signature, Attempt};
    let (_d, p) = db();
    {
        let mut c = Connection::open(&p).unwrap();
        migrations::migrate_to(&mut c, 16).unwrap();
        assert_eq!(migrations::version(&c).unwrap(), 16);
    }
    let s = Store::open(&p).unwrap();
    assert!(s.findings().unwrap().is_empty());
    assert!(s.schedules().unwrap().is_empty());
    assert!(s.triage().unwrap().is_empty());
    let at = |reason: &str, retry_n, at| Attempt {
        task: 3,
        project: "web".into(),
        step: "develop".into(),
        outcome: "fail".into(),
        reason: reason.into(),
        signature: signature(reason),
        retry_n,
        at,
    };
    s.record_attempt(&at("unknown model m-1", 1, 100)).unwrap();
    s.record_attempt(&at("unknown model m-2", 2, 200)).unwrap();
    let mut other = at("x", 1, 300);
    other.project = "api".into();
    s.record_attempt(&other).unwrap();
    drop(s);
    let s = Store::open(&p).unwrap();
    // the window is half open, and the project limits it
    assert_eq!(s.attempts_between(Some("web"), 0, 200).unwrap().len(), 1);
    assert_eq!(s.attempts_between(Some("web"), 0, 201).unwrap().len(), 2);
    assert_eq!(s.attempts_between(None, 0, 1000).unwrap().len(), 3);
    // `u64::MAX` means no upper end, not the -1 a plain cast gives
    assert_eq!(s.attempts_between(None, 0, u64::MAX).unwrap().len(), 3);
    let both = s.attempts_between(Some("web"), 0, 1000).unwrap();
    assert_eq!(both[0].signature, both[1].signature);
    assert_eq!(s.attempt_projects().unwrap(), vec!["api", "web"]);
    s.verify().unwrap();
    drop(s);
    let c = Connection::open(&p).unwrap();
    assert_eq!(migrations::version(&c).unwrap(), migrations::SCHEMA_VERSION);
}

#[test]
fn findings_take_one_verdict_and_keep_it() {
    use mason_store::FindingRow;
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let id = s
        .add_finding(&FindingRow {
            rule: "retry_loop".into(),
            subject: "sig".into(),
            project: "web".into(),
            metric: "retry_loop_rate".into(),
            title: "t".into(),
            task: 9,
            before_num: 4.0,
            before_den: 5.0,
            before_n: 5,
            at: 10,
            ..Default::default()
        })
        .unwrap();
    assert!(s
        .close_finding(id, "worked", "this fix worked", (0.0, 8.0, 8), 50, 60)
        .unwrap());
    // a second verdict does not replace the first
    assert!(!s
        .close_finding(id, "didnt_help", "later", (4.0, 8.0, 8), 50, 70)
        .unwrap());
    let f = &s.findings().unwrap()[0];
    assert_eq!(
        (f.verdict.as_str(), f.after_n, f.landed_at, f.closed_at),
        ("worked", 8, 50, 60)
    );
    assert_eq!((f.before_num, f.before_den), (4.0, 5.0));
}

#[test]
fn schedules_remember_their_baseline_and_triage_waits_for_review() {
    use mason_store::{ScheduleRow, TriageRow};
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let mut row = ScheduleRow {
        name: "base".into(),
        project: "web".into(),
        kind: "base-health".into(),
        every_ms: 1000,
        ..Default::default()
    };
    s.put_schedule(&row).unwrap();
    assert_eq!(s.schedule("base").unwrap().unwrap().baseline, None);
    row.baseline = Some(vec![]);
    row.runs = 1;
    s.put_schedule(&row).unwrap();
    assert_eq!(s.schedule("base").unwrap().unwrap().baseline, Some(vec![]));
    row.baseline = Some(vec!["a::b".into(), "c".into()]);
    s.put_schedule(&row).unwrap();
    assert_eq!(
        s.schedule("base").unwrap().unwrap().baseline,
        Some(vec!["a::b".to_string(), "c".to_string()])
    );
    assert!(s.schedule("nope").unwrap().is_none());
    // The followed CI run is kept with the row (s175).
    assert_eq!(s.schedule("base").unwrap().unwrap().follow, "");
    row.follow = "{\"run\":7}".into();
    s.put_schedule(&row).unwrap();
    assert_eq!(s.schedule("base").unwrap().unwrap().follow, "{\"run\":7}");

    let id = s
        .add_triage(&TriageRow {
            task: 1,
            question: "q".into(),
            action: "answer".into(),
            answer: "a".into(),
            evidence: "e".into(),
            status: "queued".into(),
            at: 5,
            ..Default::default()
        })
        .unwrap();
    assert!(s.review_triage(id, false).unwrap());
    assert!(!s.review_triage(id, true).unwrap(), "reviewed once");
    let t = &s.triage().unwrap()[0];
    assert_eq!(
        (t.status.as_str(), t.verdict.as_str()),
        ("reviewed", "disagree")
    );
}

#[test]
fn force_skips_and_expired_switches_are_read_from_what_is_recorded() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    s.add_debt(1, "web", "suite:slow", "late", "me", false, 100)
        .unwrap();
    s.add_debt(2, "web", "suite:slow", "late", "me", false, 200)
        .unwrap();
    s.add_debt(3, "web", "step:review", "late", "me", false, 200)
        .unwrap();
    s.add_debt(4, "api", "suite:slow", "late", "me", false, 200)
        .unwrap();
    assert_eq!(
        s.force_skips_since("web", 150).unwrap(),
        vec![("slow".to_string(), 1)]
    );
    assert_eq!(
        s.force_skips_since("web", 0).unwrap(),
        vec![("slow".to_string(), 2)]
    );
    assert_eq!(s.debts_between(0, 150).unwrap().len(), 1);
    s.add_override("web", "step.develop.model", "sonnet", "brian", 10, 20)
        .unwrap();
    assert_eq!(s.expired_switches(15).unwrap().len(), 0);
    assert_eq!(s.expired_switches(25).unwrap().len(), 1);
}

#[test]
fn expired_switches_ignores_quarantine_rows() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    s.put_quarantine("unit", "t::slow", "brian", 20, "flaky", 10)
        .unwrap();
    assert_eq!(s.expired_switches(25).unwrap().len(), 0);
    assert_eq!(s.ledger().unwrap().len(), 1);
}

#[test]
fn tracker_overrides_and_the_relationship_are_kept_and_dropped() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    assert_eq!(s.tracker_relationship("p", 7).unwrap(), None);
    s.set_tracker_relationship("p", 7, &[]).unwrap();
    assert_eq!(
        s.tracker_relationship("p", 7).unwrap(),
        Some(Default::default())
    );
    s.set_tracker_relationship("p", 7, &[3, 4]).unwrap();
    assert_eq!(
        s.tracker_relationship("p", 7)
            .unwrap()
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>(),
        vec![3, 4]
    );
    s.put_tracker_override("p", 7, 30, "release", 1).unwrap();
    s.put_tracker_override("p", 7, 90, "add", 2).unwrap();
    assert_eq!(s.tracker_overrides("p").unwrap().len(), 2);
    s.drop_tracker_overrides("p", 7, Some("release"), None)
        .unwrap();
    assert_eq!(
        s.tracker_overrides("p").unwrap(),
        vec![(7, 90, "add".to_string())]
    );
    s.drop_tracker_overrides("p", 7, None, Some(90)).unwrap();
    assert!(s.tracker_overrides("p").unwrap().is_empty());
}

#[test]
fn a_poisoned_reader_lock_does_not_poison_later_reads() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = s.read(|_| -> rusqlite::Result<()> { panic!("injected panic while reading") });
    }));
    assert!(r.is_err());
    assert!(s.last_seq().is_ok(), "reads still work");
    assert!(s.bugs().is_ok());
}

/// Re-run this binary with `MASON_TEST_WRITER_PANIC=<db>`: the child panics on the writer
/// thread and must leave with status 70, not live on with a dead writer.
#[test]
fn a_panic_on_the_writer_thread_exits_the_process() {
    if let Ok(path) = std::env::var("MASON_TEST_WRITER_PANIC") {
        let s = Store::open(&path).unwrap();
        let _ = s.write(|_| -> rusqlite::Result<()> { panic!("injected writer panic") });
        std::thread::sleep(std::time::Duration::from_secs(20));
        std::process::exit(0); // not reached: the writer's panic ends the process first
    }
    let (_d, p) = db();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "a_panic_on_the_writer_thread_exits_the_process",
            "--exact",
            "--nocapture",
        ])
        .env("MASON_TEST_WRITER_PANIC", &p)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(mason_store::WRITER_PANIC_EXIT));
}

#[test]
fn a_tracker_item_keeps_whether_it_was_labelled_and_not_looked_at_is_null() {
    use mason_store::TrackerItemRow;
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let row = |n: u64, labelled: Option<bool>| TrackerItemRow {
        project: "p".into(),
        number: n,
        task: n,
        title: "t".into(),
        body: "b".into(),
        priority: "normal".into(),
        open: true,
        mirrored: String::new(),
        labelled,
    };
    for (n, l) in [(1, None), (2, Some(false)), (3, Some(true))] {
        s.put_tracker_item(&row(n, l)).unwrap();
    }
    drop(s);
    let s = Store::open(&p).unwrap();
    let got: Vec<Option<bool>> = s
        .tracker_items("p")
        .unwrap()
        .iter()
        .map(|r| r.labelled)
        .collect();
    assert_eq!(got, vec![None, Some(false), Some(true)]);
    drop(s);
    let c = Connection::open(&p).unwrap();
    assert_eq!(migrations::version(&c).unwrap(), migrations::SCHEMA_VERSION);
}

#[test]
fn a_freeze_is_cleared_only_by_who_set_it() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    // The CI watch's freeze survives the post-land tier going green.
    s.set_ci_freeze("p", "gate red", Some(7), 100).unwrap();
    assert!(!s.clear_freeze("p").unwrap());
    let f = s.freezes().unwrap();
    assert_eq!(
        (f.len(), f[0].source.as_str(), f[0].fix_task),
        (1, "ci", Some(7))
    );
    // A post-land freeze does not replace it.
    s.set_freeze("p", "post-land red", Some(8), 200).unwrap();
    let f = s.freezes().unwrap();
    assert_eq!(
        (f[0].source.as_str(), f[0].fix_task, f[0].since),
        ("ci", Some(7), 100)
    );
    // The CI freeze keeps when it began as its reason is refreshed.
    s.set_ci_freeze("p", "gate still red", Some(9), 300)
        .unwrap();
    let f = s.freezes().unwrap();
    assert_eq!((f[0].fix_task, f[0].since), (Some(9), 100));
    assert!(s.clear_ci_freeze("p").unwrap());
    assert!(s.freezes().unwrap().is_empty());
    // And the other way round.
    s.set_freeze("p", "post-land red", Some(8), 400).unwrap();
    s.set_ci_freeze("p", "gate red", Some(7), 500).unwrap();
    assert!(!s.clear_ci_freeze("p").unwrap());
    assert_eq!(s.freezes().unwrap()[0].source, "post-land");
    assert!(s.clear_freeze("p").unwrap());
}

#[test]
fn the_ci_watch_state_is_kept_per_project() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    assert_eq!(s.ci_watch_state("p").unwrap(), None);
    s.put_ci_watch_state("p", "a", 1).unwrap();
    s.put_ci_watch_state("p", "b", 2).unwrap();
    assert_eq!(s.ci_watch_state("p").unwrap().as_deref(), Some("b"));
    assert_eq!(s.ci_watch_state("q").unwrap(), None);
}

#[test]
fn the_first_landing_submission_of_a_run_is_remembered() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    assert_eq!(s.first_landing_submit(7, 3, 1_000).unwrap(), 1_000);
    assert_eq!(s.first_landing_submit(7, 3, 9_000).unwrap(), 1_000);
    // Another run of the same task, and another task, have their own.
    assert_eq!(s.first_landing_submit(7, 4, 9_000).unwrap(), 9_000);
    assert_eq!(s.first_landing_submit(8, 3, 5_000).unwrap(), 5_000);
}

#[test]
fn a_base_red_entry_keeps_its_error_and_expires_once() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    // First sighting: error, project and a real expiry.
    assert!(s
        .ledger_seen_red_with("unit", "a::b", "base", "b1", 10, "boom 1", "proj", 1_000)
        .unwrap());
    // A later sighting refreshes last-seen only: the expiry is not pushed out, and an error
    // already recorded is kept.
    assert!(!s
        .ledger_seen_red_with("unit", "a::b", "base", "b2", 900, "other", "proj", 99_000)
        .unwrap());
    let r = &s.ledger().unwrap()[0];
    assert_eq!(
        (r.first_error.as_str(), r.project.as_str()),
        ("boom 1", "proj")
    );
    assert_eq!((r.expires_at, r.last_seen_ms), (1_000, 900));
    // Unexpired it is read for excusing; at its expiry it is not.
    assert_eq!(
        s.ledger_base_reds("unit", 999).unwrap(),
        vec![("a::b".to_string(), "boom 1".to_string())]
    );
    assert!(s.ledger_base_reds("unit", 1_000).unwrap().is_empty());
    // An entry recorded with no error gets one from a later sighting.
    s.ledger_seen_red("unit", "c::d", "base", "b1", 5).unwrap();
    s.ledger_seen_red_with("unit", "c::d", "base", "b2", 6, "late", "proj", 1)
        .unwrap();
    let c = s
        .ledger()
        .unwrap()
        .into_iter()
        .find(|r| r.test == "c::d")
        .unwrap();
    assert_eq!(c.first_error, "late");
    // Only the base source excuses; an owner quarantine is not in this read.
    s.put_quarantine("unit", "own", "brian", i64::MAX as u64, "x", 1)
        .unwrap();
    assert!(!s
        .ledger_base_reds("unit", 1)
        .unwrap()
        .iter()
        .any(|(t, _)| t == "own"));
    // Once that quarantine has expired, a base red replaces it and it excuses as base.
    s.put_quarantine("unit", "gone", "brian", 10, "x", 1)
        .unwrap();
    assert!(s
        .ledger_seen_red_with("unit", "gone", "base", "b3", 20, "boom 3", "proj", 1_000)
        .unwrap());
    assert!(s
        .ledger_base_reds("unit", 30)
        .unwrap()
        .contains(&("gone".to_string(), "boom 3".to_string())));
}

#[test]
fn a_base_red_replaces_an_expired_owner_quarantine() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    s.put_quarantine("unit", "a::b", "brian", 100, "slow", 10)
        .unwrap();
    s.put_flaky_quarantine("unit", "c::d", "mason", 100, "flaky", "note", 10)
        .unwrap();
    // At its expiry the quarantine is over, and the base red takes its place.
    assert!(s
        .ledger_seen_red_with("unit", "a::b", "base", "b1", 100, "boom", "proj", 1_000)
        .unwrap());
    // The record with no error text follows the same rule.
    assert!(s
        .ledger_seen_red("unit", "c::d", "base", "b2", 200)
        .unwrap());
    let rows = s.ledger().unwrap();
    let r = &rows[0];
    assert_eq!(
        (r.source.as_str(), r.first_base.as_str(), r.owner.as_str()),
        ("base", "b1", "mason")
    );
    assert_eq!(
        (r.first_error.as_str(), r.project.as_str(), r.expires_at),
        ("boom", "proj", 1_000)
    );
    let r = &rows[1];
    assert_eq!(
        (r.source.as_str(), r.first_base.as_str(), r.note.as_str()),
        ("base", "b2", "")
    );
    assert_eq!(
        s.ledger_base_reds("unit", 300).unwrap(),
        vec![
            ("a::b".to_string(), "boom".to_string()),
            ("c::d".to_string(), String::new())
        ]
    );
}

#[test]
fn a_base_red_leaves_an_unexpired_owner_quarantine_and_an_expired_base_entry_alone() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    s.put_quarantine("unit", "own", "brian", 1_000, "slow", 10)
        .unwrap();
    s.put_flaky_quarantine("unit", "flake", "mason", 1_000, "flaky", "note", 10)
        .unwrap();
    assert!(s
        .ledger_seen_red_with("unit", "old", "base", "b1", 10, "boom", "proj", 100)
        .unwrap());
    for test in ["own", "flake", "old"] {
        assert!(!s
            .ledger_seen_red_with("unit", test, "base", "b2", 500, "late", "proj", 9_000)
            .unwrap());
    }
    let rows = s.ledger().unwrap();
    let kept: Vec<_> = rows
        .iter()
        .map(|r| (r.test.as_str(), r.source.as_str(), r.expires_at))
        .collect();
    assert_eq!(
        kept,
        vec![
            ("flake", "flaky", 1_000),
            ("old", "base", 100),
            ("own", "owner", 1_000)
        ]
    );
    assert!(s.ledger_base_reds("unit", 500).unwrap().is_empty());
}

#[test]
fn the_known_red_freeze_never_replaces_another_sources() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    s.set_ci_freeze("proj", "ci red", None, 1).unwrap();
    s.set_known_red_freeze("proj", "too many", None, 2).unwrap();
    let f = &s.freezes().unwrap()[0];
    assert_eq!((f.source.as_str(), f.reason.as_str()), ("ci", "ci red"));
    assert!(!s.clear_known_red_freeze("proj").unwrap());
    s.clear_ci_freeze("proj").unwrap();
    s.set_known_red_freeze("proj", "too many", Some(7), 3)
        .unwrap();
    assert_eq!(s.freezes().unwrap()[0].source, "known-red-ceiling");
    assert!(s.clear_known_red_freeze("proj").unwrap());
}

#[test]
fn the_ledger_adds_one_entry_per_test_and_lifts_only_what_passed() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    assert!(s
        .ledger_seen_red("unit", "a::b", "base", "base1", 10)
        .unwrap());
    // A newer base sees the same test: no second entry, only last-seen moves.
    assert!(!s
        .ledger_seen_red("unit", "a::b", "base", "base2", 20)
        .unwrap());
    s.ledger_set_fix("unit", "a::b", 7).unwrap();
    let rows = s.ledger().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].fix_task, Some(7));
    assert_eq!(rows[0].first_base, "base1");
    assert_eq!(rows[0].last_seen_ms, 20);
    // A ledger entry is not an owner quarantine: it excuses nothing by itself.
    assert!(s.quarantined(30).unwrap().is_empty());
    // A test the run did not pass leaves the entry; an owner's entry is never lifted here.
    s.put_quarantine("unit", "own", "brian", 1000, "flaky", 5)
        .unwrap();
    assert!(s
        .ledger_lift("unit", &["other".into(), "own".into()])
        .unwrap()
        .is_empty());
    assert_eq!(s.ledger().unwrap().len(), 2);
    assert_eq!(
        s.ledger_lift("unit", &["a::b".into()]).unwrap(),
        vec!["a::b".to_string()]
    );
    assert_eq!(s.ledger().unwrap().len(), 1);
}

#[test]
fn the_latest_baseline_of_a_suite_is_the_newest_by_time() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    assert!(s.latest_baseline("cargo").unwrap().is_none());
    let t = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    s.put_baseline("old", "cargo", &t(&["a"]), &t(&["a"]), 1, 10)
        .unwrap();
    s.put_baseline("new", "cargo", &[], &t(&["a"]), 1, 20)
        .unwrap();
    s.put_baseline("other", "lint", &t(&["z"]), &[], 1, 30)
        .unwrap();
    assert_eq!(
        s.latest_baseline("cargo").unwrap(),
        Some(("new".to_string(), vec![]))
    );
}

#[test]
fn a_partial_baseline_that_passes_a_test_takes_it_off_develops_reds() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let t = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    s.put_baseline("A", "cargo", &t(&["x", "y"]), &t(&["x", "y", "z"]), 3, 10)
        .unwrap();
    // At B only x was run: it passes. y was not looked at, so it stays red.
    s.put_partial_baseline("B", "cargo", &[], &t(&["x"]), 20)
        .unwrap();
    assert_eq!(
        s.latest_baseline("cargo").unwrap(),
        Some(("B".to_string(), t(&["y"])))
    );
    // A partial row is never a whole-suite cache.
    assert!(s.baseline("B", "cargo").unwrap().is_none());
    assert!(s.baseline_profile("B", "cargo").unwrap().is_none());
    // A partial row does not replace a whole one at the same base.
    s.put_partial_baseline("A", "cargo", &[], &t(&["x"]), 30)
        .unwrap();
    assert_eq!(s.baseline("A", "cargo").unwrap().unwrap().0, t(&["x", "y"]));
    // A test that still fails at a newer tip keeps that tip as the base it is red at, and a
    // test found red there joins the list.
    s.put_partial_baseline("C", "cargo", &t(&["y", "w"]), &t(&["y", "w"]), 40)
        .unwrap();
    assert_eq!(
        s.latest_baseline("cargo").unwrap(),
        Some(("C".to_string(), t(&["y", "w"])))
    );
    // A newer whole baseline replaces all of it.
    s.put_baseline("D", "cargo", &[], &t(&["x", "y", "w"]), 3, 50)
        .unwrap();
    assert_eq!(
        s.latest_baseline("cargo").unwrap(),
        Some(("D".to_string(), vec![]))
    );
}

#[test]
fn a_partial_baseline_alone_names_what_it_found_red_and_is_not_a_whole_suite() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let t = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    // Nothing at all: nothing is red on develop.
    assert_eq!(s.latest_baseline("cargo").unwrap(), None);
    // A test found passing says nothing by itself.
    s.put_partial_baseline("A", "cargo", &[], &t(&["x"]), 10)
        .unwrap();
    assert_eq!(s.latest_baseline("cargo").unwrap(), None);
    // A test found red at the tip is red on develop there, with no whole baseline at all.
    s.put_partial_baseline("B", "cargo", &t(&["y"]), &t(&["y"]), 20)
        .unwrap();
    assert_eq!(
        s.latest_baseline("cargo").unwrap(),
        Some(("B".to_string(), t(&["y"])))
    );
    assert!(s.baseline("B", "cargo").unwrap().is_none());
    // A later partial that passes it clears it again.
    s.put_partial_baseline("C", "cargo", &[], &t(&["y"]), 30)
        .unwrap();
    assert_eq!(
        s.latest_baseline("cargo").unwrap(),
        Some(("C".to_string(), vec![]))
    );
}

#[test]
fn red_sightings_notes_folds_and_pending_fixes_are_kept() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let t = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    s.put_red_sightings(1, "cargo", &t(&["a", "b"]), 100)
        .unwrap();
    s.put_red_sightings(1, "cargo", &t(&["a"]), 200).unwrap();
    s.put_red_sightings(2, "cargo", &t(&["a"]), 50).unwrap();
    let got = s.red_sightings_since(100).unwrap();
    assert_eq!(got, vec![(1, "cargo".to_string(), "a".to_string(), 200)]);
    s.clear_red_sightings(1, "cargo", Some(&t(&["a"]))).unwrap();
    assert!(s.red_sightings_since(0).unwrap().len() == 1);
    s.push_red_note(1, "one", 1).unwrap();
    s.push_red_note(1, "two", 2).unwrap();
    assert_eq!(s.take_red_notes(1).unwrap(), t(&["one", "two"]));
    assert!(
        s.take_red_notes(1).unwrap().is_empty(),
        "a note is told once"
    );
    assert_eq!(s.red_folds(1).unwrap(), 0);
    s.bump_red_folds(1).unwrap();
    s.bump_red_folds(1).unwrap();
    assert_eq!(s.red_folds(1).unwrap(), 2);
    s.put_red_fix_pending(3, &t(&["a"]), "origin/develop", "conflicts", 1000)
        .unwrap();
    s.put_red_fix_pending(3, &t(&["a"]), "origin/develop", "conflicts", 9000)
        .unwrap();
    let p = s.red_fix_pending().unwrap();
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].4, 1000, "the first time it was told is kept");
    s.clear_red_fix_pending(3).unwrap();
    assert!(s.red_fix_pending().unwrap().is_empty());
}

#[test]
fn task_greens_are_kept_per_task_suite_and_definition_newest_first() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path().join("s.db")).unwrap();
    s.put_task_green(1, "a", "h1", "t1", 10, 4, 4, 100).unwrap();
    s.put_task_green(1, "a", "h1", "t2", 11, 5, 5, 200).unwrap();
    s.put_task_green(1, "a", "h2", "t3", 12, 6, 6, 300).unwrap();
    s.put_task_green(2, "a", "h1", "t4", 13, 7, 7, 400).unwrap();
    let got = s.task_greens(1, "a", "h1").unwrap();
    assert_eq!(
        got,
        vec![("t2".to_string(), 11, 5, 5), ("t1".to_string(), 10, 4, 4)]
    );
    assert!(s.task_greens(1, "b", "h1").unwrap().is_empty());
    assert!(s.task_greens(3, "a", "h1").unwrap().is_empty());
}

#[test]
fn a_round_phase_row_is_read_back_and_a_retried_round_replaces_it() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path().join("s.db")).unwrap();
    let mut row = mason_store::RoundPhase {
        project: "p".into(),
        task: 1,
        suite: "cargo".into(),
        round: 7,
        phase1_ms: Some(40),
        red_first: true,
        saved_ms: None,
        first_red_ms: Some(50),
        at_ms: 100,
    };
    s.put_round_phase(&row).unwrap();
    assert_eq!(s.round_phases_since(100).unwrap(), vec![row.clone()]);
    row.saved_ms = Some(9000);
    s.put_round_phase(&row).unwrap();
    assert_eq!(s.round_phases_since(0).unwrap(), vec![row]);
    assert!(s.round_phases_since(101).unwrap().is_empty());
}

#[test]
fn a_task_step_green_is_kept_per_task_and_clears_the_reds_since() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path().join("s.db")).unwrap();
    assert_eq!(s.last_task_step_green(1).unwrap(), None);
    s.put_task_step_green(1, "t1", "b1", 10, 100).unwrap();
    // A red round records its failing tests but leaves the last green where it was.
    s.put_task_step_red(1, "a", &["x".to_string(), "y".to_string()])
        .unwrap();
    s.put_task_step_red(1, "b", &[]).unwrap();
    assert_eq!(
        s.last_task_step_green(1).unwrap(),
        Some(("t1".to_string(), 10))
    );
    assert_eq!(
        s.task_step_reds(1).unwrap(),
        vec![
            ("a".to_string(), vec!["x".to_string(), "y".to_string()]),
            ("b".to_string(), vec![])
        ]
    );
    assert!(s.task_step_reds(2).unwrap().is_empty());
    s.put_task_step_green(1, "t2", "b2", 11, 200).unwrap();
    assert_eq!(
        s.last_task_step_green(1).unwrap(),
        Some(("t2".to_string(), 11))
    );
    assert!(s.task_step_reds(1).unwrap().is_empty());
    assert_eq!(
        s.last_task_step_green_base(1).unwrap().as_deref(),
        Some("b2")
    );
    assert_eq!(s.last_task_step_green(2).unwrap(), None);
}

#[test]
fn clearing_a_tasks_recorded_reds_leaves_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path().join("s.db")).unwrap();
    s.put_task_step_red(1, "cargo", &["t".to_string()]).unwrap();
    s.put_task_step_red(2, "cargo", &[]).unwrap();
    s.clear_task_step_reds(1).unwrap();
    assert!(s.task_step_reds(1).unwrap().is_empty());
    assert_eq!(s.task_step_reds(2).unwrap().len(), 1);
}

#[test]
fn a_batch_run_is_found_again_only_for_the_same_base_and_task_heads() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let key = mason_store::batch_run_key(&[(7, "h7".into()), (3, "h3".into())]);
    assert_eq!(key, "3@h3,7@h7", "sorted by task id");
    s.put_batch_run("p", "base1", &key, "full|integration", false, "{}", 10)
        .unwrap();
    assert_eq!(
        s.batch_run("p", "base1", &key, "full|integration").unwrap(),
        Some((false, "{}".to_string()))
    );
    // A moved base, a new head on one task, another filter or another project: all miss.
    let moved = mason_store::batch_run_key(&[(7, "h7b".into()), (3, "h3".into())]);
    assert_eq!(
        s.batch_run("p", "base2", &key, "full|integration").unwrap(),
        None
    );
    assert_eq!(
        s.batch_run("p", "base1", &moved, "full|integration")
            .unwrap(),
        None
    );
    assert_eq!(
        s.batch_run("p", "base1", &key, "rerun|integration")
            .unwrap(),
        None
    );
    assert_eq!(
        s.batch_run("q", "base1", &key, "full|integration").unwrap(),
        None
    );
    // Old results are forgotten.
    assert_eq!(s.prune_batch_runs(11).unwrap(), 1);
    assert_eq!(
        s.batch_run("p", "base1", &key, "full|integration").unwrap(),
        None
    );
}

#[test]
fn forgetting_a_tasks_red_runs_keeps_greens_and_other_tasks() {
    use mason_store::batch_run_key as key;
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let alone = key(&[(841, "a".into())]);
    let two = key(&[(841, "b".into()), (846, "c".into())]);
    let other_head = key(&[(841, "z".into())]);
    let t84 = key(&[(84, "d".into())]);
    let t8410 = key(&[(8410, "e".into())]);
    let ends_in = key(&[(100, "f".into()), (1841, "g".into())]);
    for (project, base, k, green) in [
        ("p", "b1", &alone, false),
        ("p", "b1", &two, false),
        ("p", "b2", &other_head, false),
        ("p", "b1", &t84, false),
        ("p", "b1", &t8410, false),
        ("p", "b1", &ends_in, false),
        ("q", "b1", &alone, false),
    ] {
        s.put_batch_run(project, base, k, "f", green, "{}", 1)
            .unwrap();
    }
    s.put_batch_run("p", "b3", &alone, "f", true, "{}", 1)
        .unwrap();
    assert_eq!(s.forget_red_batch_runs("p", 841).unwrap(), 3);
    let found = |project: &str, base: &str, k: &str| s.batch_run(project, base, k, "f").unwrap();
    assert_eq!(found("p", "b1", &alone), None);
    assert_eq!(found("p", "b1", &two), None);
    assert_eq!(found("p", "b2", &other_head), None);
    // A green, #84, #8410, #1841 and another project's #841 stay.
    assert!(found("p", "b3", &alone).is_some_and(|(g, _)| g));
    assert!(found("p", "b1", &t84).is_some());
    assert!(found("p", "b1", &t8410).is_some());
    assert!(found("p", "b1", &ends_in).is_some());
    assert!(found("q", "b1", &alone).is_some());
    assert_eq!(s.forget_red_batch_runs("p", 841).unwrap(), 0);
}

#[test]
fn forgetting_red_runs_over_a_batch_key_keeps_greens_and_other_keys() {
    use mason_store::batch_run_key as key;
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let k = key(&[(1, "a".into())]);
    let other = key(&[(2, "b".into())]);
    s.put_batch_run("p", "b1", &k, "full", false, "{}", 1)
        .unwrap();
    s.put_batch_run("p", "b1", &k, "rerun|x", false, "{}", 1)
        .unwrap();
    s.put_batch_run("p", "b1", &k, "green", true, "{}", 1)
        .unwrap();
    s.put_batch_run("p", "b1", &other, "full", false, "{}", 1)
        .unwrap();
    assert_eq!(s.forget_red_batch_runs_over("p", "b1", &k).unwrap(), 2);
    assert_eq!(s.batch_run("p", "b1", &k, "full").unwrap(), None);
    assert!(s.batch_run("p", "b1", &k, "green").unwrap().is_some());
    assert!(s.batch_run("p", "b1", &other, "full").unwrap().is_some());
}

#[test]
fn full_test_rows_survive_a_restart_and_come_back_newest_first() {
    let (_d, p) = db();
    let row = |commit: &str, trigger: &str| mason_store::FullTestRow {
        project: "p".into(),
        schedule: "full".into(),
        commit: commit.into(),
        trigger: trigger.into(),
        started_ms: 10,
        ..Default::default()
    };
    let (a, b) = {
        let s = Store::open(&p).unwrap();
        let a = s.add_full_test(&row("aaa", "nightly")).unwrap();
        s.finish_full_test(a, 20, "green", "https://ci/1").unwrap();
        // Another schedule's rows are not this one's.
        let mut other = row("zzz", "quiet");
        other.schedule = "other".into();
        s.add_full_test(&other).unwrap();
        // One still running at the restart.
        (a, s.add_full_test(&row("bbb", "quiet")).unwrap())
    };
    let s = Store::open(&p).unwrap();
    let rows = s.full_tests("p", "full").unwrap();
    assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), vec![b, a]);
    assert_eq!(
        (
            rows[0].commit.as_str(),
            rows[0].finished_ms,
            rows[0].verdict.as_str()
        ),
        ("bbb", 0, "")
    );
    assert_eq!(
        (
            rows[1].verdict.as_str(),
            rows[1].link.as_str(),
            rows[1].finished_ms
        ),
        ("green", "https://ci/1", 20)
    );
    // It is finished after the restart; an empty link keeps the stored one.
    s.finish_full_test(a, 30, "red", "").unwrap();
    let rows = s.full_tests("p", "full").unwrap();
    assert_eq!(
        (rows[1].verdict.as_str(), rows[1].link.as_str()),
        ("red", "https://ci/1")
    );
}

/// #959: a task's green count is not another task's expected total; only base-level sizes are.
#[test]
fn suite_size_is_not_overwritten_by_task_greens() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    // Task A (178) and task B (183) go green on base X: the gate row is theirs.
    s.put_suite_green("p", "core", "X", 178, 1).unwrap();
    s.put_suite_green("p", "core", "X", 183, 2).unwrap();
    assert_eq!(s.suite_green("p", "core", "X").unwrap(), Some(183));
    // Nothing sized the suite yet: no expected total.
    assert_eq!(s.suite_size("p", "core", "X").unwrap(), None);
    // A base-level run of 180 is what a new task sees.
    s.put_suite_size("p", "core", "X", 180, 3).unwrap();
    assert_eq!(s.suite_size("p", "core", "X").unwrap(), Some(180));
    assert_eq!(s.suite_size("p", "core", "Y").unwrap(), Some(180));
}

#[test]
fn a_rename_survives_reopening_and_keeps_the_tasks() {
    let (_d, p) = db();
    {
        let s = Store::open(&p).unwrap();
        s.append(ev(
            1,
            EventKind::ProjectRegistered {
                project: ProjectId(4),
                name: "a".into(),
            },
        ))
        .unwrap();
        s.append(ev(2, file(4, "t"))).unwrap();
        s.append(ev(
            3,
            EventKind::ProjectRenamed {
                project: ProjectId(4),
                name: "b".into(),
            },
        ))
        .unwrap();
        s.put_suite_green("a", "unit", "x", 1, 1).unwrap();
        assert!(s.rename_project("a", "b").unwrap() >= 1);
    }
    let s = Store::open(&p).unwrap();
    let w = s.world().unwrap();
    assert_eq!(w.projects[&ProjectId(4)].name, "b");
    assert_eq!(w.tasks.values().next().unwrap().project, ProjectId(4));
    let name: String = s
        .read(|c| c.query_row("SELECT name FROM projects WHERE id = 4", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(name, "b");
    assert_eq!(s.suite_green("b", "unit", "x").unwrap(), Some(1));
    s.verify().unwrap();
}

#[test]
fn a_probe_is_remembered_for_its_project_suite_tip_and_tests() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let t = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert!(!s.red_probed("p", "cargo", "T", &t(&["a", "b"])).unwrap());
    s.put_red_probe("p", "cargo", "T", &t(&["b", "a"]), 1)
        .unwrap();
    assert!(s.red_probed("p", "cargo", "T", &t(&["a", "b"])).unwrap());
    assert!(!s.red_probed("p", "cargo", "T2", &t(&["a", "b"])).unwrap());
    assert!(!s.red_probed("q", "cargo", "T", &t(&["a", "b"])).unwrap());
    assert!(!s.red_probed("p", "cargo", "T", &t(&["a"])).unwrap());
}

#[test]
fn context_runs_apply_on_the_step_before_and_merge_a_replayed_session() {
    use mason_store::ContextRun;
    let (_d, p) = db();
    {
        let mut c = Connection::open(&p).unwrap();
        // The step before the one that creates `context_runs`, wherever later steps are appended.
        let before = migrations::step_containing("CREATE TABLE context_runs")
            .expect("the context_runs step exists");
        migrations::migrate_to(&mut c, before).unwrap();
    }
    let s = Store::open(&p).unwrap();
    let row = |session: &str, peak_used, final_used, compactions, at_ms| ContextRun {
        attempt: "t1r3".into(),
        session: session.into(),
        run: 3,
        task: 1,
        project: "p".into(),
        step: "develop".into(),
        peak_used,
        final_used,
        window: 200_000,
        compactions,
        at_ms,
    };
    s.record_context_run(row("a", 150_000, 150_000, 1, 100))
        .unwrap();
    // The same session written again: nothing is counted twice, the peak stays.
    s.record_context_run(row("a", 90_000, 40_000, 1, 200))
        .unwrap();
    s.record_context_run(row("b", 10_000, 10_000, 0, 300))
        .unwrap();
    drop(s);
    let s = Store::open(&p).unwrap();
    let got = s.context_runs_of_task(1).unwrap();
    assert_eq!(
        got,
        [
            row("a", 150_000, 40_000, 1, 200),
            row("b", 10_000, 10_000, 0, 300)
        ]
    );
    assert_eq!(s.context_runs_since(201).unwrap().len(), 1);
    assert!(s.context_runs_of_task(2).unwrap().is_empty());
}

#[test]
fn the_open_debt_scopes_are_read_once_until_a_debt_changes() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let a = s
        .add_debt(1, "p", "suite:alpha", "why", "me", false, 10)
        .unwrap();
    let first = s.open_debt_scopes().unwrap();
    assert_eq!(*first, vec![(a, 1, "suite:alpha".to_string())]);
    let reads = s.open_debt_reads();
    for _ in 0..5 {
        assert_eq!(*s.open_debt_scopes().unwrap(), *first);
    }
    assert_eq!(s.open_debt_reads(), reads, "repeat calls do not read again");
    let b = s
        .add_debt(2, "p", "step:test", "why", "me", false, 11)
        .unwrap();
    assert_eq!(
        s.open_debt_scopes().unwrap().len(),
        2,
        "an added debt shows"
    );
    assert_eq!(s.open_debt_reads(), reads + 1);
    assert!(s.waive_debt(a, 20, "owner", "retired").unwrap());
    assert_eq!(
        *s.open_debt_scopes().unwrap(),
        vec![(b, 2, "step:test".to_string())]
    );
    assert!(s.pay_debt(b, 30, "proof").unwrap());
    assert!(s.open_debt_scopes().unwrap().is_empty());
    let n = s.open_debt_reads();
    assert!(!s.pay_debt(b, 31, "again").unwrap());
    assert!(s.open_debt_scopes().unwrap().is_empty());
    assert_eq!(
        s.open_debt_reads(),
        n,
        "a write that changed nothing keeps the copy"
    );
}

#[test]
fn a_waived_debt_is_resolved_and_not_listed_as_open() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let a = s
        .add_debt(1, "p", "suite:alpha", "why", "me", false, 10)
        .unwrap();
    let b = s
        .add_debt(2, "p", "suite:beta", "why", "me", false, 11)
        .unwrap();
    assert_eq!(s.debts(None, true).unwrap().len(), 2);
    assert!(s.waive_debt(a, 20, "owner", "retired").unwrap());
    let open = s.debts(None, true).unwrap();
    assert_eq!(open.iter().map(|x| x.id).collect::<Vec<_>>(), [b]);
    // It stays on record, with who, when and why; it cannot be waived or paid again.
    let all = s.debts(None, false).unwrap();
    let w = all.iter().find(|x| x.id == a).unwrap();
    assert_eq!(
        (
            w.status.as_str(),
            w.waived_by.as_str(),
            w.waive_reason.as_str(),
            w.waived_at
        ),
        ("waived", "owner", "retired", 20)
    );
    assert!(!s.waive_debt(a, 30, "owner", "again").unwrap());
    assert!(!s.pay_debt(a, 30, "proof").unwrap());
    // Attempts: a red run counts, and so does the paying one.
    s.debt_tried(b, 40).unwrap();
    let x = &s.debts(None, true).unwrap()[0];
    assert_eq!(
        (x.attempts, x.last_result.as_str(), x.tried_at),
        (1, "red", 40)
    );
    assert!(s.pay_debt(b, 50, "green").unwrap());
    let x = s
        .debts(None, false)
        .unwrap()
        .into_iter()
        .find(|x| x.id == b)
        .unwrap();
    assert_eq!(
        (x.attempts, x.last_result.as_str(), x.paid_at),
        (2, "green", 50)
    );
}

#[test]
fn batch_pages_run_newest_first_through_finished_batches() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let mut ids = vec![];
    for i in 0..5u64 {
        let project = if i == 2 { "other" } else { "p" };
        ids.push(s.add_batch(project, &format!("{i}"), 100 + i).unwrap());
    }
    // Finish the oldest two.
    for id in &ids[..2] {
        s.set_batch(*id, "landed", "", "", "", "", true, 500)
            .unwrap();
    }
    let page = |before: Option<u64>, n: u32| -> Vec<u64> {
        s.batches_page(Some("p"), before, n)
            .unwrap()
            .iter()
            .map(|b| b.id)
            .collect()
    };
    assert_eq!(page(None, 10), [ids[4], ids[3], ids[1], ids[0]]);
    assert_eq!(page(None, 2), [ids[4], ids[3]]);
    assert_eq!(page(Some(ids[3]), 2), [ids[1], ids[0]]);
    assert!(page(Some(ids[0]), 2).is_empty());
    assert_eq!(s.batch(ids[1]).unwrap().unwrap().phase, "landed");
    s.add_batch_split(ids[4], 1, &[4, 5], true, "red (run): x", 1)
        .unwrap();
    s.add_batch_split(ids[4], 1, &[4], false, "green (run)", 2)
        .unwrap();
    let sp = s.batch_splits(ids[4]).unwrap();
    assert_eq!((sp[0].seq, sp[1].seq, sp[1].tasks.clone()), (0, 1, vec![4]));
}

#[test]
fn a_diagnosis_added_with_its_card_is_never_read_without_it() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let id = s
        .add_diagnosis_with_card(7, "none", "{}", "pending", (1, 2), |id| {
            Some(format!("{{\"id\":{id}}}"))
        })
        .unwrap();
    let rows = s.diagnoses(Some(7)).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, id);
    assert_eq!(rows[0].card, format!("{{\"id\":{id}}}"));
}

#[test]
fn step_phases_are_read_back_in_order_and_a_repeat_replaces_its_row() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path().join("s.db")).unwrap();
    let p = |run, suite: &str, phase: &str, start, end, granted| mason_store::StepPhase {
        task: 7,
        run,
        suite: suite.into(),
        phase: phase.into(),
        start_ms: start,
        end_ms: end,
        granted,
        wanted: granted.map(|_| 8),
    };
    let run = p(3, "cargo", "run", 200, 900, Some(1));
    let wait = p(3, "cargo", "wait", 100, 200, None);
    s.put_step_phase(&run).unwrap();
    s.put_step_phase(&wait).unwrap();
    s.put_step_phase(&p(4, "exit", "run", 50, 60, None))
        .unwrap();
    s.put_step_phase(&p(9, "x", "run", 1, 2, None)).unwrap();
    // The same phase at the same start replaces its row.
    let longer = mason_store::StepPhase {
        end_ms: 950,
        ..run.clone()
    };
    s.put_step_phase(&longer).unwrap();
    let got = s.step_phases(7).unwrap();
    assert_eq!(got.len(), 4);
    assert_eq!(&got[..2], &[wait, longer]);
    assert_eq!(got[2].run, 4);
    assert!(s.step_phases(8).unwrap().is_empty());
}

#[test]
fn persistent_reds_since_for_lists_only_the_given_tasks_and_caps_after_the_filter() {
    let dir = tempfile::tempdir().unwrap();
    let store = mason_store::Store::open(dir.path().join("s.db")).unwrap();
    store.record_persistent_red("unit", "mine", 1, 10).unwrap();
    for t in 100..130u64 {
        store
            .record_persistent_red("other", &format!("t{t}"), t, 1000 + t)
            .unwrap();
    }
    let mine = store.persistent_reds_since_for(0, &[1]).unwrap();
    assert_eq!(mine, vec![("unit".to_string(), "mine".to_string(), 1, 10)]);
    let theirs: Vec<u64> = (100..130).collect();
    assert_eq!(
        store.persistent_reds_since_for(0, &theirs).unwrap().len(),
        20
    );
    assert!(store
        .persistent_reds_since_for(11, &[1])
        .unwrap()
        .is_empty());
    assert!(store.persistent_reds_since_for(0, &[]).unwrap().is_empty());
}

#[test]
fn one_debt_is_read_by_id_whatever_its_status() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let open = s
        .add_debt(1, "web", "suite:slow", "late", "me", false, 100)
        .unwrap();
    let closed = s
        .add_debt(2, "web", "suite:slow", "late", "me", false, 200)
        .unwrap();
    s.pay_debt(closed, 300, "green").unwrap();
    let row = s.debt(open).unwrap().unwrap();
    assert_eq!((row.id, row.status.as_str(), row.task), (open, "open", 1));
    let row = s.debt(closed).unwrap().unwrap();
    assert_eq!((row.id, row.status.as_str()), (closed, "paid"));
    assert_eq!(
        s.debts(None, false)
            .unwrap()
            .iter()
            .find(|r| r.id == closed),
        Some(&row),
        "the same row `debts` returns"
    );
    assert!(s.debt(closed + 100).unwrap().is_none());
}

#[test]
fn published_world_includes_an_append_that_returned() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    register(&s);
    assert!(s.world().unwrap().projects.contains_key(&ProjectId(1)));
    s.append(ev(2, file(1, "t"))).unwrap();
    assert_eq!(s.world().unwrap().tasks.len(), 1);
}

#[test]
fn test_means_leave_out_wait_hosts_and_groups_follow_a_rename() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    let t = |ms| vec![("a".to_string(), ms)];
    s.record_test_times("p", "cargo", "local", &t(10), 1)
        .unwrap();
    s.record_test_times("p", "cargo", "github", &t(20), 2)
        .unwrap();
    s.record_test_times("p", "cargo", "local", &t(60), 3)
        .unwrap();
    s.record_test_times("p", "cargo", "wait:local", &t(9_000), 4)
        .unwrap();
    // The mean of the three runs, not their median.
    assert_eq!(
        s.test_means("p", "cargo").unwrap(),
        [("a".to_string(), 30.0, 3)]
    );
    assert_eq!(s.timed_suites("p").unwrap(), ["cargo"]);
    let row = |test: &str, mean_ms| mason_store::TestGroupRow {
        suite: "cargo".into(),
        test: test.into(),
        group: "fast".into(),
        mean_ms,
        since_ms: 5,
        seen_ms: 6,
    };
    s.write_test_groups(
        "p",
        "cargo",
        vec![row("a", Some(30.0)), row("b", None)],
        vec![],
    )
    .unwrap();
    s.set_test_group_borders("p", "fast;").unwrap();
    s.rename_project("p", "q").unwrap();
    assert_eq!(s.test_group_borders("q").unwrap().as_deref(), Some("fast;"));
    s.write_test_groups("q", "cargo", vec![], vec!["b".into()])
        .unwrap();
    assert_eq!(
        s.test_group_rows("q", Some("cargo")).unwrap(),
        [row("a", Some(30.0))]
    );
    s.clear_test_groups("q").unwrap();
    assert!(s.test_group_rows("q", None).unwrap().is_empty());
    assert_eq!(s.test_group_borders("q").unwrap(), None);
}

#[test]
fn a_test_mean_counts_only_the_rows_near_its_newest_one() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path().join("db")).unwrap();
    const DAY: u64 = 86_400_000;
    let put = |host: &str, test: &str, ms: u64, at: u64| {
        s.record_test_times("p", "cargo", host, &[(test.to_string(), ms)], at)
            .unwrap();
    };
    // An old host's times no longer hold the test where they put it.
    put("gone", "a", 60_000, DAY);
    put("here", "a", 100, 40 * DAY);
    // A test last run long ago keeps its own times, and rows within 14 days are averaged.
    put("here", "b", 200, 2 * DAY);
    put("other", "b", 400, DAY);
    let means = s.test_means("p", "cargo").unwrap();
    assert_eq!(
        means,
        [
            ("a".to_string(), 100.0, 40 * DAY),
            ("b".to_string(), 300.0, 2 * DAY)
        ]
    );
}

#[test]
fn an_interactive_read_finishes_while_every_shared_connection_is_held() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    register(&s);
    let held = s.hold_shared_readers();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            mason_store::mark_thread_interactive();
            let _ = tx.send(s.last_seq().unwrap());
        });
        // The bound only turns a read that never ends into a failure.
        let got = rx.recv_timeout(std::time::Duration::from_secs(60));
        // Released before the assert, so that a stuck reader can end and the scope close.
        drop(held);
        assert_eq!(got.expect("the read waited for a shared connection"), 1);
    });
}

#[test]
fn a_background_read_never_takes_a_reserved_connection() {
    let (_d, p) = db();
    let s = Store::open(&p).unwrap();
    register(&s);
    let held = s.hold_shared_readers();
    std::thread::scope(|scope| {
        let read = scope.spawn(|| s.last_seq().unwrap());
        // Until it is seen waiting, or has wrongly read.
        while s.reader_stats().shared.waiting == 0 && !read.is_finished() {
            std::thread::yield_now();
        }
        let stats = s.reader_stats();
        let finished = read.is_finished();
        drop(held);
        assert!(!finished, "it read while every shared connection was held");
        assert_eq!(stats.reserved.in_use, 0, "{stats:?}");
        assert_eq!(stats.shared.in_use, stats.shared.connections, "{stats:?}");
        assert_eq!(read.join().unwrap(), 1);
    });
    assert_eq!(s.reader_stats().shared.in_use, 0);
}

#[test]
fn fix_causes_survive_a_restart_and_read_back_by_fix_and_by_cause() {
    let (_dir, p) = db();
    let row = |fix_task, kind: &str, id: &str, how: &str| mason_store::FixCauseRow {
        fix_task,
        project: "scratch".into(),
        cause_kind: kind.into(),
        cause_id: id.into(),
        how: how.into(),
        at_ms: 7,
    };
    {
        let s = Store::open(&p).unwrap();
        s.add_fix_cause(&row(9, "batch", "3", "first_bad")).unwrap();
        s.add_fix_cause(&row(9, "task", "4", "first_bad")).unwrap();
        // The same fix, cause and way of finding it is kept once.
        s.add_fix_cause(&row(9, "task", "4", "first_bad")).unwrap();
        s.add_fix_cause(&row(10, "task", "4", "diagnosis")).unwrap();
    }
    let s = Store::open(&p).unwrap();
    assert_eq!(
        s.causes_of_fix(9).unwrap(),
        vec![
            row(9, "batch", "3", "first_bad"),
            row(9, "task", "4", "first_bad")
        ]
    );
    assert_eq!(
        s.fixes_of_cause("task", "4").unwrap(),
        vec![
            row(9, "task", "4", "first_bad"),
            row(10, "task", "4", "diagnosis")
        ]
    );
    assert_eq!(s.task_causes().unwrap().len(), 2);
    assert!(s.fixes_of_cause("batch", "4").unwrap().is_empty());
}
