// SPDX-License-Identifier: GPL-3.0-or-later

//! Makes a recorded CLI stream safe to keep in the repository (task 1633): home directories
//! and scratch paths are replaced, and anything shaped like a key or token is blanked.
//! Over-scrubbing is fine (a 40-digit commit hash goes too); a leak is not.

/// What a redacted key becomes.
pub const REDACTED: &str = mason_core::redact::MARKER;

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
    mason_core::redact::secrets(&scrub_paths(text, paths)).0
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

    #[test]
    fn url_credentials_go() {
        let t = scrub(&["https://u:", "pw-9", "@example.invalid/r"].concat(), &[]);
        assert_eq!(t, "https://[secret]@example.invalid/r");
    }
}
