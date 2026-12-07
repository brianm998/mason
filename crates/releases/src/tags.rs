// SPDX-License-Identifier: GPL-3.0-or-later

//! Reading tags with a train's patterns. A tag is never read as plain semver (`v1.0.0-17`
//! would be a pre-release there): it matches the train's `tag` or one of its `legacy_tags`,
//! or it is not the train's.

use crate::config::Train;
use crate::version::Version;
use regex::Regex;

/// The regex of a tag pattern: `{version}` is `X.Y.Z`, `{build}` digits, `{train}` the
/// train's name. Anchored at both ends. The capture groups are the `{version}` and
/// `{build}` placeholders, in the order they appear.
fn regex_of(pattern: &str, train: &str) -> Option<(Regex, Vec<&'static str>)> {
    let mut re = String::from("^");
    let mut order = vec![];
    let mut rest = pattern;
    while let Some(i) = rest.find('{') {
        re.push_str(&regex::escape(&rest[..i]));
        let j = rest[i..].find('}')? + i;
        match &rest[i + 1..j] {
            "version" => {
                re.push_str(r"(\d+\.\d+\.\d+)");
                order.push("version");
            }
            "build" => {
                re.push_str(r"(\d+)");
                order.push("build");
            }
            "train" => re.push_str(&regex::escape(train)),
            _ => return None,
        }
        rest = &rest[j + 1..];
    }
    re.push_str(&regex::escape(rest));
    re.push('$');
    Some((Regex::new(&re).ok()?, order))
}

/// The version and build number `tag` carries under `pattern`, or `None` when it does not
/// match. A pattern without `{build}` gives no build number.
pub fn match_tag(pattern: &str, train: &str, tag: &str) -> Option<(Version, Option<u64>)> {
    let (re, order) = regex_of(pattern, train)?;
    let c = re.captures(tag)?;
    let mut version = None;
    let mut build = None;
    for (i, name) in order.iter().enumerate() {
        let g = c.get(i + 1)?.as_str();
        match *name {
            "version" if version.is_none() => version = Some(Version::parse_release(g)?),
            "build" if build.is_none() => build = Some(g.parse().ok()?),
            _ => {}
        }
    }
    Some((version?, build))
}

/// `pattern` with its placeholders filled in. `build` is left out (an empty string) for a
/// legacy pattern.
pub fn fill_tag(pattern: &str, train: &str, version: &str, build: Option<u64>) -> String {
    pattern
        .replace("{version}", version)
        .replace("{train}", train)
        .replace("{build}", &build.map(|b| b.to_string()).unwrap_or_default())
}

/// The tag names the train would have given a crash report's release string
/// (`1.0.0`, `app@1.0.0`, `app@1.0.0+17`): its `tag` pattern when the build is known, and
/// each legacy pattern. Empty for a string that is no `X.Y.Z` version.
pub fn names_for(train: &Train, release: &str) -> Vec<String> {
    let r = release.rsplit_once('@').map_or(release, |(_, v)| v);
    let (v, build) = match r.split_once('+') {
        Some((v, b)) => (v, b.parse::<u64>().ok()),
        None => (r, None),
    };
    let Some(v) = Version::parse_release(v) else {
        return vec![];
    };
    let v = v.text();
    let mut out = vec![];
    if build.is_some() {
        out.push(fill_tag(&train.tag, &train.name, &v, build));
    }
    for p in &train.legacy_tags {
        out.push(fill_tag(p, &train.name, &v, None));
    }
    out
}

/// The tag names in the output of `git ls-remote --tags`: peeled `^{}` lines are dropped, and
/// a name listed twice counts once.
pub fn parse_ls_remote(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for line in text.lines() {
        let Some((_, name)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let Some(tag) = name.trim().strip_prefix("refs/tags/") else {
            continue;
        };
        if tag.ends_with("^{}") || tag.is_empty() {
            continue;
        }
        if !out.iter().any(|t| t == tag) {
            out.push(tag.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_tag_is_not_a_prerelease() {
        let (v, b) = match_tag("v{version}-{build}", "app", "v1.0.0-17").unwrap();
        assert_eq!((v.text(), b), ("1.0.0".into(), Some(17)));
        assert_eq!(match_tag("v{version}", "app", "v1.0.0-17"), None);
    }

    #[test]
    fn legacy_and_train_patterns_match_whole_tags_only() {
        let (v, b) = match_tag("release/{version}", "star", "release/1.0.0").unwrap();
        assert_eq!((v.text(), b), ("1.0.0".into(), None));
        let (v, b) = match_tag("{train}-v{version}-{build}", "web", "web-v2.1.0-9").unwrap();
        assert_eq!((v.text(), b), ("2.1.0".into(), Some(9)));
        for t in [
            "opencv-prebuilt",
            "ci-assets",
            "xv1.0.0",
            "v1.0.0.1",
            "web-v2.1.0-9",
        ] {
            assert_eq!(match_tag("v{version}", "app", t), None, "{t}");
        }
        assert_eq!(
            match_tag("{train}-v{version}-{build}", "app", "web-v2.1.0-9"),
            None
        );
    }

    #[test]
    fn tags_are_filled_in() {
        assert_eq!(
            fill_tag("v{version}-{build}", "app", "3.0.4", Some(14)),
            "v3.0.4-14"
        );
        assert_eq!(
            fill_tag("{train}/{version}", "app", "3.0.4", None),
            "app/3.0.4"
        );
    }

    #[test]
    fn a_crash_release_maps_to_the_trains_tags() {
        let c = crate::parse(include_str!("../tests/fixtures/valid-star.toml"));
        let t = c.unwrap().trains.remove(0);
        assert_eq!(
            names_for(&t, "app@1.0.0+17"),
            vec!["release/1.0.0-17", "release/1.0.0"]
        );
        assert_eq!(names_for(&t, "1.0.0"), vec!["release/1.0.0"]);
        assert!(names_for(&t, "nightly").is_empty());
    }

    #[test]
    fn ls_remote_keeps_tag_names_once() {
        let t = "aaa\trefs/tags/v1.0.0\nbbb\trefs/tags/v1.0.0^{}\nccc\trefs/heads/main\nddd\trefs/tags/ci-assets\n";
        assert_eq!(parse_ls_remote(t), vec!["v1.0.0", "ci-assets"]);
    }
}
