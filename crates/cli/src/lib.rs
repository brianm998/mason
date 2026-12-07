// SPDX-License-Identifier: GPL-3.0-or-later

//! The pure, I/O-free wording of the `mason` client's answers, kept in a library so tests and
//! other tools can read it without the binary. The binary (`src/main.rs`) does the calling and
//! printing.
//!
//! The library also gives the package a library target, so `cargo test -p mason-pipeline --doc`
//! has something to run. Without one, cargo refuses `--doc` ("no library targets found"), and a
//! sharded run that picks the whole package fails on that (decision 1712).

use serde_json::Value;

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn entry_line(e: &Value) -> String {
    if e.is_null() {
        return "none".into();
    }
    let build = e["build"]
        .as_u64()
        .map_or(String::new(), |b| format!(" build {b}"));
    format!("{}{} ({})", s(&e["version"]), build, s(&e["tag"]))
}

/// The answer of `GET /releases/version` (`mason release version`), in words.
///
/// ```
/// let r = serde_json::json!({"project": "p", "train": "app", "default_version": "0.1.0",
///     "next_build": 1, "last_public": null, "newest": null, "check": null});
/// assert!(mason_pipeline::format_version(&r).contains("next build number:   1"));
/// ```
pub fn format_version(r: &Value) -> String {
    let mut o = format!(
        "{}/{}\n  last public release: {}\n  newest build:        {}\n  default version:     {}\n  next build number:   {}\n",
        s(&r["project"]),
        s(&r["train"]),
        entry_line(&r["last_public"]),
        entry_line(&r["newest"]),
        r["default_version"].as_str().unwrap_or("(none: the train's hook gave no version)"),
        r["next_build"],
    );
    let c = &r["check"];
    if !c.is_null() {
        if c["ok"] == Value::Bool(true) {
            o.push_str(&format!(
                "  {}: ok, would be build {} tagged {}\n",
                s(&c["version"]),
                c["build"],
                s(&c["tag"])
            ));
        } else {
            o.push_str(&format!(
                "  {}: refused ({}): {}\n",
                s(&c["version"]),
                s(&c["rule"]),
                s(&c["message"])
            ));
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_version_answer_reads_in_words() {
        let r = json!({"project": "p", "train": "app", "default_version": "3.0.4", "next_build": 14,
            "last_public": {"version": "3.0.3", "build": 11, "tag": "v3.0.3-11", "public": true},
            "newest": {"version": "3.0.4", "build": 13, "tag": "v3.0.4-13", "public": false},
            "check": {"version": "3.0.3", "ok": false, "rule": "above-last-public", "message": "no"}});
        let out = format_version(&r);
        assert!(
            out.contains("last public release: 3.0.3 build 11 (v3.0.3-11)"),
            "{out}"
        );
        assert!(out.contains("newest build:        3.0.4 build 13"), "{out}");
        assert!(out.contains("default version:     3.0.4"));
        assert!(out.contains("next build number:   14"));
        assert!(out.contains("3.0.3: refused (above-last-public): no"));
        let ok = json!({"project": "p", "train": "app", "default_version": null, "next_build": 1,
            "last_public": null, "newest": null,
            "check": {"version": "0.1.0", "ok": true, "build": 1, "tag": "v0.1.0-1"}});
        let out = format_version(&ok);
        assert!(out.contains("last public release: none"), "{out}");
        assert!(out.contains("0.1.0: ok, would be build 1 tagged v0.1.0-1"));
    }
}
