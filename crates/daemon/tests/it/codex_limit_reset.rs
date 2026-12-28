// SPDX-License-Identifier: GPL-3.0-or-later

//! A codex turn that ends on a usage limit naming its reset ("... try again at Dec 18 20:20.")
//! becomes an account hold that carries that time, and the task's provider wait says "expected
//! about", not "time unknown". The reset is built from the clock a day ahead, in the host's own
//! local time, so nothing here asserts a duration.

#![cfg(unix)]

use crate::support::*;
use serde_json::json;

/// `Mon D HH:MM` for the instant `secs`, in the host's local time (what codex prints).
fn local_stamp(secs: u64) -> String {
    let mut c = std::process::Command::new("/bin/date");
    #[cfg(target_os = "macos")]
    c.arg("-r").arg(secs.to_string());
    #[cfg(not(target_os = "macos"))]
    c.arg("-d").arg(format!("@{secs}"));
    let out = c.arg("+%b %-d %H:%M").output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

#[test]
fn a_codex_limit_hold_carries_the_reset_from_the_message() {
    let now_s = mason_daemon::daemon::now_ms() / 1000;
    let msg = format!(
        "You've hit your usage limit. Upgrade to Pro, or try again at {}.",
        local_stamp(now_s + 86_400)
    );
    let limit = json!([{"result": {"is_error": true, "text": msg}}]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"explore": [explore_turn()], "develop": [limit, develop_turn()]}}),
    );
    s.write_project(
        "scratch",
        "true",
        &format!(
            "provider = \"codex\"\nagents = [\"codex\"]\ncodex_bin = \"{}\"\nauto_retry = false\n",
            bin("mason-adapters", "fake-codex").display()
        ),
    );
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.claude]\nadapter = \"claude\"\nbilling = \"subscription\"\n\n\
         [provider.codex]\nadapter = \"codex\"\nbilling = \"subscription\"\n",
    )
    .unwrap();
    let path = s.config_dir.join("projects/scratch.toml");
    let toml = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        format!("{toml}FAKE_CODEX_SCRIPT = \"{}\"\n", s.script.display()),
    )
    .unwrap();
    let d = s.start();
    let t = file_task(&d, "Hit the codex limit");
    let found = std::cell::RefCell::new(None);
    wait_for("a codex hold and its wait", 90, || {
        let hold = d
            .store
            .account_holds()
            .unwrap_or_default()
            .into_iter()
            .find(|h| h.kind == "limit");
        let seen = hold.is_some() && d.provider_waits.get(t.0).is_some();
        if seen {
            *found.borrow_mut() = hold;
        }
        seen
    });
    let h = found.into_inner().expect("the limit hold was captured");
    let until = h.until_ms.expect("the hold carries the message's reset");
    assert!(until / 1000 >= now_s, "{until}");
    let w = d.provider_waits.get(t.0).unwrap();
    assert_eq!(w.until_ms, Some(until));
    let text = w.text(mason_daemon::daemon::now_ms());
    assert!(text.contains("expected about"), "{text}");
    assert!(!text.contains("time unknown"), "{text}");
}
