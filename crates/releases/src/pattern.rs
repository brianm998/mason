// SPDX-License-Identifier: GPL-3.0-or-later

//! The small languages in `release.toml`: tag patterns with `{version}`, `{build}` and
//! `{train}`, and file rules (a relative path and a regex with one capture group).

use regex::Regex;

/// The placeholders a pattern may use.
pub const PLACEHOLDERS: [&str; 3] = ["version", "build", "train"];

/// The placeholder names in `s`, in order. `Err` for an unknown name or a stray brace.
pub fn placeholders(s: &str, allowed: &[&str]) -> Result<Vec<String>, String> {
    let mut found = vec![];
    let mut rest = s;
    while let Some(i) = rest.find(['{', '}']) {
        let tail = &rest[i..];
        if tail.starts_with('}') {
            return Err("has a `}` without a `{`".into());
        }
        let Some(j) = tail.find('}') else {
            return Err("has a `{` that is never closed".into());
        };
        let name = &tail[1..j];
        if !allowed.contains(&name) {
            return Err(format!(
                "has an unknown placeholder `{{{name}}}`; the placeholders here are {}",
                allowed
                    .iter()
                    .map(|a| format!("{{{a}}}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        found.push(name.to_string());
        rest = &tail[j + 1..];
    }
    Ok(found)
}

/// `s` with every placeholder replaced by `x`.
fn filled(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        out.push('x');
        match rest[i..].find('}') {
            Some(j) => rest = &rest[i + j + 1..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// Whether a pattern, once filled in, is a safe git ref name.
pub fn ref_safe(s: &str) -> Result<(), String> {
    let f = filled(s);
    if f.is_empty() {
        return Err("must not be empty".into());
    }
    if let Some(c) = f
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | '+')))
    {
        return Err(format!(
            "has {c:?}, which is not allowed in a tag (letters, digits and . _ - / + only)"
        ));
    }
    if f.contains("..")
        || f.contains("//")
        || f.starts_with(['/', '.', '-'])
        || f.ends_with(['/', '.'])
    {
        return Err("is not a valid tag name (no `..`, `//`, or a leading `/`, `.` or `-`)".into());
    }
    if f.ends_with(".lock") || f.split('/').any(|p| p.starts_with('.')) {
        return Err("is not a valid tag name (no `.lock` ending or part starting with `.`)".into());
    }
    Ok(())
}

/// A train's tag pattern: both `{version}` and `{build}`, so two builds of one version
/// never share a tag.
pub fn check_tag(s: &str) -> Result<(), String> {
    let p = placeholders(s, &PLACEHOLDERS).map_err(|e| format!("{s:?} {e}"))?;
    for need in ["version", "build"] {
        if !p.iter().any(|x| x == need) {
            return Err(format!(
                "{s:?} must contain {{{need}}}; a tag names one build, so two builds of one version never share it"
            ));
        }
    }
    ref_safe(s).map_err(|e| format!("{s:?} {e}"))
}

/// An older tag pattern, read as history only: `{version}` (and `{train}`), no `{build}`.
pub fn check_legacy_tag(s: &str) -> Result<(), String> {
    let p = placeholders(s, &["version", "train"]).map_err(|e| {
        if s.contains("{build}") {
            format!("{s:?} must not contain {{build}}; legacy tags are older patterns without a build, read as history only")
        } else {
            format!("{s:?} {e}")
        }
    })?;
    if !p.iter().any(|x| x == "version") {
        return Err(format!("{s:?} must contain {{version}}"));
    }
    ref_safe(s).map_err(|e| format!("{s:?} {e}"))
}

/// An expected asset name: a file name glob that may use the placeholders.
pub fn check_asset(s: &str) -> Result<(), String> {
    placeholders(s, &PLACEHOLDERS).map_err(|e| format!("{s:?} {e}"))?;
    if s.contains('/') || s.chars().any(char::is_whitespace) || s.contains("..") {
        return Err(format!(
            "{s:?} must be a file name pattern (no `/`, spaces or `..`)"
        ));
    }
    Ok(())
}

/// A path inside the repository: relative, no `..`.
pub fn check_rel_path(s: &str) -> Result<(), String> {
    if s.is_empty() {
        return Err("must not be empty".into());
    }
    if s.starts_with('/') || s.contains('\\') || s.split('/').any(|p| p == "..") {
        return Err(format!(
            "{s:?} must be a path inside the repository (relative, no `..`)"
        ));
    }
    Ok(())
}

/// A file rule's pattern: a regex, matched line by line, with exactly one capture group,
/// the text that holds the version (or build number).
pub fn check_file_pattern(s: &str) -> Result<(), String> {
    let re = Regex::new(&format!("(?mR){s}")).map_err(|e| {
        format!(
            "is not a valid regex: {}",
            e.to_string().lines().last().unwrap_or("")
        )
    })?;
    match re.captures_len() - 1 {
        1 => Ok(()),
        n => Err(format!(
            "must have exactly one capture group (the text to replace); it has {n}"
        )),
    }
}

/// What a tag matched by a pattern carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagMatch {
    pub version: String,
    pub build: Option<u64>,
    pub train: Option<String>,
}

/// Match `tag` against a tag pattern. `{version}` is a semver-ish number with an optional
/// `-pre` part, `{build}` digits, `{train}` a lower-case name. The whole tag must match.
/// `None` when it does not, or when the pattern has no `{version}`.
pub fn match_tag(pattern: &str, tag: &str) -> Option<TagMatch> {
    let mut re = String::from("^");
    let mut rest = pattern;
    while let Some(i) = rest.find('{') {
        re.push_str(&regex::escape(&rest[..i]));
        let j = rest[i..].find('}')? + i;
        match &rest[i + 1..j] {
            "version" => {
                re.push_str(r"(?P<version>\d+(?:\.\d+){0,2}(?:-[0-9A-Za-z][0-9A-Za-z.]*)?)")
            }
            "build" => re.push_str(r"(?P<build>\d+)"),
            "train" => re.push_str(r"(?P<train>[a-z0-9_-]+)"),
            _ => return None,
        }
        rest = &rest[j + 1..];
    }
    re.push_str(&regex::escape(rest));
    re.push('$');
    let caps = Regex::new(&re).ok()?.captures(tag)?;
    Some(TagMatch {
        version: caps.name("version")?.as_str().to_string(),
        build: match caps.name("build") {
            Some(b) => Some(b.as_str().parse().ok()?),
            None => None,
        },
        train: caps.name("train").map(|t| t.as_str().to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_need_version_and_build() {
        for ok in [
            "v{version}-{build}",
            "release/{version}-{build}",
            "{train}-v{version}-{build}",
        ] {
            assert_eq!(check_tag(ok), Ok(()), "{ok}");
        }
        assert!(check_tag("v{version}").unwrap_err().contains("{build}"));
        assert!(check_tag("v{build}").unwrap_err().contains("{version}"));
        assert!(check_tag("v{version}-{build}-{sha}")
            .unwrap_err()
            .contains("{sha}"));
        assert!(check_tag("v{version} {build}").is_err());
        assert!(check_tag("v{version}..{build}").is_err());
        assert!(check_tag("v{version-{build}").is_err());
        assert!(check_tag("v}{version}{build}").is_err());
        assert!(check_tag("-{version}{build}").is_err());
    }

    #[test]
    fn legacy_tags_have_version_and_no_build() {
        assert_eq!(check_legacy_tag("v{version}"), Ok(()));
        assert_eq!(check_legacy_tag("release/{version}"), Ok(()));
        assert!(check_legacy_tag("v{version}-{build}")
            .unwrap_err()
            .contains("must not contain {build}"));
        assert!(check_legacy_tag("release").is_err());
    }

    #[test]
    fn file_patterns_have_one_group() {
        assert_eq!(check_file_pattern(r"^(\d+\.\d+\.\d+)$"), Ok(()));
        assert!(check_file_pattern(r"^\d+$").unwrap_err().contains("0"));
        assert!(check_file_pattern(r"(a)(b)").unwrap_err().contains("2"));
        assert!(check_file_pattern(r"(a").unwrap_err().contains("regex"));
    }

    #[test]
    fn paths_stay_inside() {
        assert_eq!(check_rel_path("ios/App/Info.plist"), Ok(()));
        assert!(check_rel_path("../x").is_err());
        assert!(check_rel_path("/etc/x").is_err());
        assert!(check_rel_path("").is_err());
    }

    #[test]
    fn assets_are_file_names() {
        assert_eq!(check_asset("mason-{version}-*.tar.gz"), Ok(()));
        assert!(check_asset("a/b").is_err());
        assert!(check_asset("{what}").is_err());
    }

    #[test]
    fn match_tag_cases() {
        let m = match_tag("v{version}-{build}", "v3.0.4-17").unwrap();
        assert_eq!((m.version.as_str(), m.build), ("3.0.4", Some(17)));
        let m = match_tag("release/{version}", "release/0.12.7").unwrap();
        assert_eq!((m.version.as_str(), m.build), ("0.12.7", None));
        assert_eq!(match_tag("release/{version}", "release/x"), None);
        assert_eq!(match_tag("v{version}-{build}", "v3.0.4"), None);
        let m = match_tag("{train}/{version}", "app/1.2").unwrap();
        assert_eq!(m.train.as_deref(), Some("app"));
    }
}
