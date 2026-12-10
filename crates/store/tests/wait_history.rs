// SPDX-License-Identifier: GPL-3.0-or-later
//! How long scheduler waits lasted (task 2206): kept per project and resource, newest 200.

use mason_store::Store;

#[test]
fn waits_are_kept_apart_by_project_and_resource_and_capped() {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path().join("mason.db")).unwrap();
    assert!(s.wait_history("star", "compile").unwrap().is_empty());
    for i in 0..205u64 {
        s.record_wait("star", "compile", i, i).unwrap();
    }
    s.record_wait("star", "llm:claude", 7, 1).unwrap();
    s.record_wait("mason", "compile", 9, 1).unwrap();
    let h = s.wait_history("star", "compile").unwrap();
    assert_eq!(h.len(), 200);
    assert_eq!((h[0], h[199]), (5, 204), "the oldest five were dropped");
    assert_eq!(s.wait_history("star", "llm:claude").unwrap(), vec![7]);
    assert_eq!(s.wait_history("mason", "compile").unwrap(), vec![9]);
}
