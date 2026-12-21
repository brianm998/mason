// SPDX-License-Identifier: GPL-3.0-or-later

//! The owner chat's settings, the adapter sessions kept per account, listing ended sessions and
//! reopening one (task 1621).

use mason_store::Store;

fn store() -> (tempfile::TempDir, Store) {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path().join("m.db")).unwrap();
    (d, s)
}

#[test]
fn a_new_session_is_read_only_with_no_model_and_settings_change() {
    let (_d, s) = store();
    let id = s
        .add_owner_session(Some(4), "task", "alpha", "brian", 1)
        .unwrap();
    let r = s.owner_session(id).unwrap().unwrap();
    assert_eq!(
        (
            r.access.as_str(),
            r.model.as_str(),
            r.effort.as_str(),
            r.seen
        ),
        ("read_only", "", "", 0)
    );
    s.set_owner_session_settings(id, "beta", "sonnet", "high", "write", "sess-b", 7)
        .unwrap();
    let r = s.owner_session(id).unwrap().unwrap();
    assert_eq!(
        (
            r.account.as_str(),
            r.model.as_str(),
            r.effort.as_str(),
            r.access.as_str()
        ),
        ("beta", "sonnet", "high", "write")
    );
    assert_eq!((r.adapter_session.as_str(), r.seen), ("sess-b", 7));
}

#[test]
fn an_accounts_adapter_session_is_kept_and_replaced() {
    let (_d, s) = store();
    let id = s
        .add_owner_session(None, "health", "alpha", "x", 1)
        .unwrap();
    assert!(s.stashed_account_session(id, "alpha").unwrap().is_none());
    s.stash_account_session(id, "alpha", "one", 3).unwrap();
    s.stash_account_session(id, "alpha", "two", 9).unwrap();
    let k = s.stashed_account_session(id, "alpha").unwrap().unwrap();
    assert_eq!((k.adapter_session.as_str(), k.seen), ("two", 9));
    assert!(s.stashed_account_session(id, "beta").unwrap().is_none());
}

#[test]
fn a_finished_turn_marks_the_messages_the_adapter_session_has_seen() {
    let (_d, s) = store();
    let id = s.add_owner_session(None, "task", "alpha", "x", 1).unwrap();
    s.add_owner_message(id, "owner", "hi", 2).unwrap();
    let last = s.add_owner_message(id, "agent", "hello", 3).unwrap();
    // No adapter session said: nothing is marked.
    s.finish_owner_turn(id, None, 4).unwrap();
    assert_eq!(s.owner_session(id).unwrap().unwrap().seen, 0);
    s.finish_owner_turn(id, Some("sess"), 5).unwrap();
    assert_eq!(s.owner_session(id).unwrap().unwrap().seen, last);
}

#[test]
fn ended_sessions_list_newest_first_by_task_and_reopen() {
    let (_d, s) = store();
    let a = s
        .add_owner_session(Some(1), "task", "alpha", "x", 1)
        .unwrap();
    let b = s
        .add_owner_session(Some(2), "task", "alpha", "x", 2)
        .unwrap();
    s.set_owner_session_state(a, "ended", 5).unwrap();
    let ids = |t: Option<u64>| -> Vec<u64> {
        s.all_owner_sessions(t)
            .unwrap()
            .iter()
            .map(|r| r.id)
            .collect()
    };
    assert_eq!(ids(None), [b, a]);
    assert_eq!(ids(Some(1)), [a]);
    assert_eq!(s.open_owner_sessions().unwrap().len(), 1);
    assert_eq!(s.owner_session(a).unwrap().unwrap().ended_ms, 5);
    s.reopen_owner_session(a, 9).unwrap();
    let r = s.owner_session(a).unwrap().unwrap();
    assert_eq!((r.state.as_str(), r.ended_ms, r.last_ms), ("open", 0, 9));
    // An open session is left as it is.
    s.reopen_owner_session(b, 99).unwrap();
    assert_eq!(s.owner_session(b).unwrap().unwrap().last_ms, 2);
}

#[test]
fn keeping_a_session_open_never_resurrects_an_ended_one() {
    let (_d, s) = store();
    let id = s.add_owner_session(None, "task", "alpha", "x", 1).unwrap();
    s.keep_owner_session_open(id, 4).unwrap();
    let r = s.owner_session(id).unwrap().unwrap();
    assert_eq!((r.state.as_str(), r.last_ms), ("open", 4));
    s.set_owner_session_state(id, "ended", 6).unwrap();
    s.keep_owner_session_open(id, 9).unwrap();
    assert_eq!(s.owner_session(id).unwrap().unwrap().state, "ended");
}
