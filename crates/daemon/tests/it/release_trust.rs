// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! What a release must be to be trusted (#2417): `release_api` may not be http, and
//! `MASON_MINISIGN_PUBKEY` counts only for a `file://` release. (That the override is ignored
//! for a non-file API is a unit test in release.rs: a test cannot serve https. That an
//! `Update-Urgent:` commit does not skip the gap is in update.rs and update_gap.rs.)

use crate::support::*;
use crate::update_release::{check_with_key, have_minisign, make_key, publish, said, sign_release};
use serde_json::json;

#[test]
fn an_http_release_api_is_refused_before_any_request() {
    let s = Scratch::new("true", json!({"steps": {}}));
    std::fs::write(
        s.config_dir.join("update.toml"),
        "channel = \"release\"\nrelease_api = \"http://127.0.0.1:1/api\"\ncheck_interval_s = 0\n",
    )
    .unwrap();
    let mut m = s.masond(&["--managed", "--healthy-after-ms", "1500"], &[]);
    s.wait_daemon(&mut m);
    let o = s.mason(&["update", "--check"]);
    let text = said(&o);
    assert!(!o.status.success(), "{text}");
    assert!(text.contains("https"), "{text}");
    assert!(!text.contains("downloading"), "{text}");
}

#[test]
fn a_file_release_signed_with_the_override_key_is_accepted_and_another_key_is_not() {
    if !have_minisign() {
        return;
    }
    let (ta, tb) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let key = make_key(ta.path());
    let _ = make_key(tb.path());
    let s = Scratch::new("true", json!({"steps": {}}));
    publish(&s, "99.0.0", true, false);
    sign_release(&s, ta.path(), false);
    let (ok, text) = check_with_key(&s, &key);
    assert!(ok, "{text}");
    drop(s);
    let s = Scratch::new("true", json!({"steps": {}}));
    publish(&s, "99.0.0", true, false);
    sign_release(&s, tb.path(), false);
    let (ok, text) = check_with_key(&s, &key);
    assert!(!ok && text.contains("signature"), "{text}");
}
