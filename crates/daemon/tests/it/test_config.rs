// SPDX-License-Identifier: GPL-3.0-or-later

//! The test config (task 2640): a daemon built with the `test-config` feature reads its gate
//! readings from the file `MASON_TEST_CONFIG` names, and the old per-hook variables change
//! nothing. The default build ignoring the file is `scripts/exit/s2659.sh`.

use crate::support;
use serde_json::Value;
use std::io::{Read, Write};
use std::time::{Duration, Instant};
use support::*;

const GB: u64 = 1024 * 1024 * 1024;

fn history(s: &Scratch) -> Value {
    let info: Value =
        serde_json::from_str(&std::fs::read_to_string(s.data_dir.join("daemon.json")).unwrap())
            .unwrap();
    let port = info["port"].as_u64().unwrap();
    let mut c = std::net::TcpStream::connect(("127.0.0.1", port as u16)).unwrap();
    write!(
        c,
        "GET /disk/history?span=5m HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nx-mason-secret: {}\r\n\r\n",
        owner_secret_in(&s.data_dir)
    )
    .unwrap();
    let mut body = String::new();
    c.read_to_string(&mut body).unwrap();
    serde_json::from_str(body.split("\r\n\r\n").nth(1).unwrap()).unwrap()
}

fn newest_free_gb(h: &Value) -> Option<u64> {
    let last = h["points"].as_array()?.last()?;
    let r = last["readings"].as_array()?.first()?;
    Some(r["freeBytes"].as_str()?.parse::<u64>().ok()? / GB)
}

#[test]
fn the_test_build_reads_the_test_config_and_ignores_the_old_variable() {
    assert!(mason_daemon::testcfg::ENABLED);
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    let config_disk = s.root.path().join("disks-from-config");
    let old_disk = s.root.path().join("disks-from-old-variable");
    std::fs::write(&config_disk, "alpha 40 100\n").unwrap();
    std::fs::write(&old_disk, "alpha 99 100\n").unwrap();
    let env = [
        ("TEST_CONFIG:disk_file", config_disk.to_str().unwrap()),
        ("MASON_DISK_FILE", old_disk.to_str().unwrap()),
        ("MASON_DISK_HISTORY_EVERY_MS", "50"),
    ];
    let mut m = s.masond(&[], &env);
    s.wait_daemon(&mut m);
    let end = Instant::now() + Duration::from_secs(60);
    while newest_free_gb(&history(&s)) != Some(40) {
        assert!(
            Instant::now() < end,
            "no reading of 40 GB from the test config"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}
