// SPDX-License-Identifier: GPL-3.0-or-later

//! The `windows-check` suite's own regexes, read from .mason/mason.toml, judge a clean
//! `cargo check` green and a failed one red. Its first pass_regex ('^$') matched no line of a
//! clean check, so every green Windows compile was vacuous and the landing tier read it as red.

use mason_testing::parse::parse;
use mason_testing::verdict::{judge, Verdict};
use mason_testing::{ParserKind, Suite};

/// The value of `key = '...'` in the `[suite.windows-check]` table (literal strings only).
fn windows_check_value(key: &str) -> String {
    let p = format!("{}/../../.mason/mason.toml", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"));
    let mut inside = false;
    for l in text.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            inside = t == "[suite.windows-check]";
            continue;
        }
        if !inside {
            continue;
        }
        if let Some(rest) = t.strip_prefix(key) {
            let v = rest
                .trim_start()
                .strip_prefix('=')
                .expect("key = value")
                .trim();
            return v
                .strip_prefix('\'')
                .and_then(|v| v.strip_suffix('\''))
                .expect("a literal string")
                .to_string();
        }
    }
    panic!("[suite.windows-check] has no {key}");
}

fn suite() -> Suite {
    let mut s = Suite::new("windows-check", "cargo check", ParserKind::Regex);
    s.pass_regex = Some(windows_check_value("pass_regex"));
    s.fail_regex = Some(windows_check_value("fail_regex"));
    s
}

#[test]
fn a_clean_windows_check_is_green() {
    let out = "    Checking mason-definition v0.1.0 (D:\\a\\mason\\mason\\crates\\definition)\r\n\
               \x20   Checking mason-onboard v0.1.0 (D:\\a\\mason\\mason\\crates\\onboard)\r\n\
               \x20   Finished `dev` profile [unoptimized + debuginfo] target(s) in 2m 04s\r\n";
    let s = suite();
    let r = parse(ParserKind::Regex, out, &s).unwrap();
    assert_eq!(judge(&r, 1, Some(0)), Verdict::Green, "{r:?}");
}

#[test]
fn a_failed_windows_check_is_red() {
    let out = "    Checking mason-daemon v0.1.0 (D:\\a\\mason\\mason\\crates\\daemon)\n\
               error[E0433]: failed to resolve: could not find `unix` in `os`\n\
               \x20  --> crates\\daemon\\src\\update.rs:4839:18\n\
               error: could not compile `mason-daemon` (lib test) due to 2 previous errors\n";
    let s = suite();
    let r = parse(ParserKind::Regex, out, &s).unwrap();
    assert!(
        matches!(judge(&r, 1, Some(101)), Verdict::Red { .. }),
        "{r:?}"
    );
}
