// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason lan doctor` (#2306) against a real masond with `--lan` and mDNS off: the listener and
//! certificate checks pass, the mDNS check says skipped.

use crate::support::*;
use serde_json::{json, Value};

#[test]
fn the_doctor_passes_the_listener_and_certificate_and_skips_mdns() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let mut m = s.masond(&["--lan", "--lan-port", "0"], &[("MASON_NO_MDNS", "1")]);
    s.wait_daemon(&mut m);
    let o = s.mason(&["lan", "doctor", "--json"]);
    let v: Value = serde_json::from_slice(&o.stdout).expect("json");
    let checks = v["checks"].as_array().expect("checks");
    let get = |n: &str| {
        checks
            .iter()
            .find(|c| c["name"] == n)
            .unwrap_or_else(|| panic!("{n}: {v:#}"))
    };
    assert_eq!(get("listener")["ok"], true, "{v:#}");
    assert_eq!(get("bound addresses")["ok"], true, "{v:#}");
    assert_eq!(get("certificate")["ok"], true, "{v:#}");
    assert_eq!(get("mdns")["skipped"], true, "{v:#}");
    assert_eq!(get("mdns")["ok"], true, "{v:#}");
    // No [apns] in this config dir: that check fails, so the command exits 1.
    assert_eq!(get("apns")["ok"], false, "{v:#}");
    assert_eq!(o.status.code(), Some(1));
}
