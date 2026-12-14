// SPDX-License-Identifier: GPL-3.0-or-later

//! `quick_check` and `backup_to`: a damaged page is reported before it is copied, and a
//! backup does not wait for the shared reader.

use mason_core::*;
use mason_store::{quick_check_file, Store};
use std::sync::mpsc;
use std::time::Duration;

fn filled(dir: &std::path::Path) -> Store {
    let s = Store::open(dir.join("store.db")).expect("open");
    for i in 0..300u64 {
        s.append(Event {
            at: Timestamp(i + 1),
            kind: EventKind::ProjectRegistered {
                project: ProjectId(i + 1),
                name: format!("project-number-{i}-{}", "x".repeat(200)),
            },
        })
        .expect("append");
    }
    s
}

#[test]
fn a_clean_database_passes_quick_check_and_a_damaged_page_is_reported() {
    let d = tempfile::tempdir().unwrap();
    let s = filled(d.path());
    assert!(s.quick_check().unwrap().is_empty());
    let copy = d.path().join("copy.db");
    s.backup_to(&copy).unwrap();
    assert!(quick_check_file(&copy).unwrap().is_empty());
    drop(s);
    // Garbage into the middle of a scratch copy.
    let mut bytes = std::fs::read(&copy).unwrap();
    assert!(bytes.len() > 4096 * 6);
    for b in &mut bytes[4096 * 3..4096 * 5] {
        *b = 0xA5;
    }
    std::fs::write(&copy, bytes).unwrap();
    let report = quick_check_file(&copy).unwrap();
    assert!(!report.is_empty(), "a damaged page must be reported");
}

#[test]
fn backup_to_does_not_wait_for_the_shared_reader() {
    let d = tempfile::tempdir().unwrap();
    let s = std::sync::Arc::new(filled(d.path()));
    let (held_tx, held_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let s2 = s.clone();
    let holder = std::thread::spawn(move || {
        s2.read(|_| {
            held_tx.send(()).unwrap();
            let _ = release_rx.recv();
            Ok(())
        })
        .unwrap();
    });
    held_rx.recv().unwrap();
    let (done_tx, done_rx) = mpsc::channel();
    let s3 = s.clone();
    let dest = d.path().join("b.db");
    let dest2 = dest.clone();
    let copier = std::thread::spawn(move || {
        let r = s3.backup_to(&dest2);
        let _ = done_tx.send(r.is_ok());
    });
    // A generous bound that only fails a hang.
    let finished = done_rx.recv_timeout(Duration::from_secs(120));
    release_tx.send(()).unwrap();
    holder.join().unwrap();
    assert_eq!(finished, Ok(true), "backup_to waited for the shared reader");
    copier.join().unwrap();
    assert!(dest.is_file());
}
