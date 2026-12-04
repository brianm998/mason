// SPDX-License-Identifier: GPL-3.0-or-later

//! Makes a recorded CLI stream safe to keep in the repository (task 1633): home directories
//! and scratch paths are replaced, and anything shaped like a key or token is blanked.
//! Over-scrubbing is fine (a 40-digit commit hash goes too); a leak is not.

/// What a redacted key becomes.
pub const REDACTED: &str = "[redacted]";

/// Prefixes of well-known credential formats, matched at the start of a word.
const KEY_PREFIXES: &[&str] = &[
    "sk-",
    "sk_",
    "pk-",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxs-",
    "AKIA",
    "ASIA",
    "AIza",
    "eyJ",
    "rk_",
    "key-",
    "ya29.",
];

/// Shortest word with a known prefix that counts as a key.
const MIN_PREFIXED: usize = 12;
/// A word of this many letters and digits (one unbroken run) is taken for a key.
const MIN_OPAQUE: usize = 32;

fn word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+' | '=')
}

fn looks_like_key(word: &str) -> bool {
    let w = word.trim_matches(|c| matches!(c, '.' | '=' | '-'));
    if w.len() >= MIN_PREFIXED && KEY_PREFIXES.iter().any(|p| w.starts_with(p)) {
        return true;
    }
    // An unbroken run of letters, digits and `_` with no separator: a UUID or a dotted
    // version never has one this long.
    w.split(['-', '.']).any(|part| {
        part.len() >= MIN_OPAQUE
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '+')
    })
}

fn scrub_keys(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if !word.is_empty() {
            if looks_like_key(word) {
                out.push_str(REDACTED);
            } else {
                out.push_str(word);
            }
            word.clear();
        }
    };
    for c in text.chars() {
        if word_char(c) {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// Replace each of `paths` (longest first) by its stand-in, then the home directory forms
/// `/Users/<name>` and `/home/<name>`.
fn scrub_paths(text: &str, paths: &[(String, String)]) -> String {
    let mut sorted: Vec<&(String, String)> = paths.iter().filter(|(p, _)| p.len() > 1).collect();
    sorted.sort_by_key(|(p, _)| std::cmp::Reverse(p.len()));
    let mut t = text.to_string();
    for (from, to) in sorted {
        t = t.replace(from.as_str(), to);
    }
    for root in ["/Users/", "/home/"] {
        let mut out = String::with_capacity(t.len());
        let mut rest = t.as_str();
        while let Some(i) = rest.find(root) {
            out.push_str(&rest[..i + root.len()]);
            rest = &rest[i + root.len()..];
            let n = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
                .unwrap_or(rest.len());
            if n > 0 {
                out.push_str("user");
            }
            rest = &rest[n..];
        }
        out.push_str(rest);
        t = out;
    }
    t
}

/// The stand-ins for this machine: its home directory becomes `~`, and each extra
/// directory (the scratch repository) the name given with it.
pub fn path_map(extra: &[(&std::path::Path, &str)]) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = extra
        .iter()
        .map(|(p, to)| (p.display().to_string(), (*to).to_string()))
        .collect();
    if let Some(h) = std::env::var_os("HOME") {
        v.push((
            std::path::PathBuf::from(h).display().to_string(),
            "~".into(),
        ));
    }
    v
}

/// One text, scrubbed.
pub fn scrub(text: &str, paths: &[(String, String)]) -> String {
    scrub_keys(&scrub_paths(text, paths))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_and_scratch_paths_go() {
        let map = vec![
            ("/tmp/scratch-1/repo".to_string(), "/work".to_string()),
            ("/Users/jo".to_string(), "~".to_string()),
        ];
        let t = scrub(
            r#"{"cwd":"/tmp/scratch-1/repo","p":"/Users/jo/x","q":"/Users/other/y","r":"/home/bob/z"}"#,
            &map,
        );
        assert_eq!(
            t,
            r#"{"cwd":"/work","p":"~/x","q":"/Users/user/y","r":"/home/user/z"}"#
        );
    }

    #[test]
    fn key_shaped_words_go_and_ids_stay() {
        // Built from pieces so no source line is itself shaped like a key.
        let anthropic = ["sk", "-ant-api03-", "abcDEF123456789xyz"].concat();
        let github = ["gh", "p_", "abcdefghijklmnopqrstuvwxyz0123456789"].concat();
        let jwt = ["ey", "JhbGciOiJIUzI1NiJ9.", "eyJzdWIiOiIxIn0.sig"].concat();
        let aws = ["AK", "IAABCDEFGHIJKLMNOP"].concat();
        let hex = "0123456789abcdef".repeat(2) + "0123";
        let t = scrub(
            &format!(
                "k={anthropic} tok {github} {jwt} {aws} {hex} \
                 session 5f0d6b2e-1c3a-4d7e-9a11-0b2c3d4e5f60 version 1.2.3 hello_world"
            ),
            &[],
        );
        for gone in [&anthropic, &github, &jwt, &aws, &hex] {
            assert!(!t.contains(gone.as_str()), "{t}");
        }
        assert!(t.contains("5f0d6b2e-1c3a-4d7e-9a11-0b2c3d4e5f60"), "{t}");
        assert!(t.contains("version 1.2.3 hello_world"), "{t}");
        assert!(t.contains(REDACTED));
    }

    #[test]
    fn json_structure_survives() {
        let key = ["sk", "-live-0123456789abcdef"].concat();
        let line = format!(
            r#"{{"type":"result","session_id":"abc","cwd":"/Users/jo/git/x","key":"{key}"}}"#
        );
        let out = scrub(&line, &[]);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["cwd"], "/Users/user/git/x");
        assert_eq!(v["key"], REDACTED);
    }
}
