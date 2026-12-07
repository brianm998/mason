// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason notice act` wants `<project>/<name>` and says so before it calls any daemon.

use std::process::Command;

#[test]
fn notice_act_needs_project_slash_name() {
    let dir = std::env::temp_dir().join(format!("mason-notice-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for arg in ["star", "/x", "star/"] {
        let o = Command::new(env!("CARGO_BIN_EXE_mason"))
            .args(["notice", "act", arg])
            .env("MASON_CONFIG_DIR", &dir)
            .env("MASON_DATA_DIR", &dir)
            .output()
            .unwrap();
        assert!(!o.status.success(), "{arg}");
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(err.contains("<project>/<name>"), "{arg}: {err}");
    }
}
