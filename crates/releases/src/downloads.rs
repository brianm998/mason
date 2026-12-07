// SPDX-License-Identifier: GPL-3.0-or-later

//! Release downloads, the pure part: which train a GitHub release tag belongs to, and which
//! platform an asset serves (release-downloads series D2, docs/releases.md). No I/O.

use crate::config::Config;
use crate::pattern::match_tag;
use regex::Regex;

/// What a GitHub release tag is, for the downloads views.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReleaseClass {
    /// Matches a train's `tag` (`legacy: false`) or one of its `legacy_tags`.
    Train {
        train: String,
        version: String,
        build: Option<u64>,
        legacy: bool,
    },
    /// A version-like tag of a project that has no train config.
    Versioned { version: String },
    /// Anything else (CI data, prebuilt libraries).
    Other,
}

/// Classify `tag`. With a config that has trains only those patterns count; with no config
/// (or none with trains) a version-like tag does.
pub fn classify_tag(cfg: Option<&Config>, tag: &str) -> ReleaseClass {
    match cfg {
        Some(c) if !c.trains.is_empty() => {
            for t in &c.trains {
                let pats =
                    std::iter::once((&t.tag, false)).chain(t.legacy_tags.iter().map(|l| (l, true)));
                for (pat, legacy) in pats {
                    if let Some(m) = match_tag(pat, tag) {
                        return ReleaseClass::Train {
                            train: m.train.unwrap_or_else(|| t.name.clone()),
                            version: m.version,
                            build: m.build,
                            legacy,
                        };
                    }
                }
            }
            ReleaseClass::Other
        }
        _ => match versioned(tag) {
            Some(version) => ReleaseClass::Versioned { version },
            None => ReleaseClass::Other,
        },
    }
}

fn versioned(tag: &str) -> Option<String> {
    let re = Regex::new(r"^(?:[A-Za-z0-9_.-]*[/\-v])?(\d+\.\d+(?:\.\d+)?)(?:[-+_.].*)?$").ok()?;
    Some(re.captures(tag)?.get(1)?.as_str().to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Platform {
    MacOs,
    Windows,
    Linux,
    Other,
}

impl Platform {
    /// `macos`, `windows`, `linux` or `other`.
    pub fn parse(s: &str) -> Option<Platform> {
        Some(match s {
            "macos" => Platform::MacOs,
            "windows" => Platform::Windows,
            "linux" => Platform::Linux,
            "other" => Platform::Other,
            _ => return None,
        })
    }
}

/// `[train.assets] platforms`: an asset name glob and the platform it serves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatformRule {
    pub glob: String,
    pub platform: Platform,
}

/// `*` matches any run of characters, `?` one character; case-sensitive.
fn glob_match(glob: &str, name: &str) -> bool {
    let g: Vec<char> = glob.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let (mut gi, mut ni, mut star, mut mark) = (0, 0, None, 0);
    while ni < n.len() {
        if gi < g.len() && (g[gi] == '?' || g[gi] == n[ni]) {
            gi += 1;
            ni += 1;
        } else if gi < g.len() && g[gi] == '*' {
            star = Some(gi);
            mark = ni;
            gi += 1;
        } else if let Some(s) = star {
            gi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    g[gi..].iter().all(|c| *c == '*')
}

/// The platform an asset serves: the first matching override, else a guess from its name.
pub fn platform_of(asset_name: &str, overrides: &[PlatformRule]) -> Platform {
    if let Some(r) = overrides.iter().find(|r| glob_match(&r.glob, asset_name)) {
        return r.platform;
    }
    let n = asset_name.to_lowercase();
    let has = |xs: &[&str]| xs.iter().any(|x| n.contains(x));
    if has(&[".pkg", ".dmg", "macos", "darwin"]) {
        Platform::MacOs
    } else if has(&[".exe", ".msi", "windows", "win64"]) {
        Platform::Windows
    } else if has(&[".deb", ".rpm", ".appimage", "linux"]) {
        Platform::Linux
    } else {
        Platform::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse;

    const STAR: &str = include_str!("../tests/fixtures/valid-star.toml");
    const TAGS: [&str; 5] = [
        "release/0.3.1",
        "release/0.8.1-tag",
        "release/0.12.7",
        "release/1.0.0",
        "release/0.9.0",
    ];
    const OTHERS: [&str; 3] = ["test-data", "opencv-prebuilt", "ci-assets"];

    #[test]
    fn versioned_without_config() {
        for t in TAGS {
            assert!(
                matches!(classify_tag(None, t), ReleaseClass::Versioned { .. }),
                "{t}"
            );
        }
        assert_eq!(
            classify_tag(None, "release/0.8.1-tag"),
            ReleaseClass::Versioned {
                version: "0.8.1".into()
            }
        );
        assert_eq!(
            classify_tag(None, "v2.1.0"),
            ReleaseClass::Versioned {
                version: "2.1.0".into()
            }
        );
        for t in OTHERS {
            assert_eq!(classify_tag(None, t), ReleaseClass::Other, "{t}");
        }
    }

    #[test]
    fn trains_from_star_config() {
        let c = parse(STAR).unwrap();
        for t in ["release/0.3.1", "release/1.0.0"] {
            assert!(matches!(
                classify_tag(Some(&c), t),
                ReleaseClass::Train { legacy: true, .. }
            ));
        }
        assert_eq!(
            classify_tag(Some(&c), "release/1.0.1-4"),
            ReleaseClass::Train {
                train: "star".into(),
                version: "1.0.1".into(),
                build: Some(4),
                legacy: false
            }
        );
        for t in OTHERS {
            assert_eq!(classify_tag(Some(&c), t), ReleaseClass::Other);
        }
    }

    #[test]
    fn platforms() {
        use Platform::*;
        for (a, p) in [
            ("Star-Desktop-1.0.0.exe", Windows),
            ("Star-Desktop_1.0.0.dmg", MacOs),
            ("Star-Desktop_1.0.0_amd64.deb", Linux),
            ("star_app_1.0.0.pkg", MacOs),
            ("star_cli_1.0.0_windows_x64.zip", Windows),
            ("star_cli_1.0.0_windows_x64_setup.exe", Windows),
            ("ntar_app_0.3.2.pkg", MacOs),
            ("opencv-macos15-abc123.tar.gz", MacOs),
            ("data.bin", Other),
        ] {
            assert_eq!(platform_of(a, &[]), p, "{a}");
        }
        let o = [PlatformRule {
            glob: "star_cli_*".into(),
            platform: Linux,
        }];
        assert_eq!(platform_of("star_cli_1.0.0_windows_x64.zip", &o), Linux);
        assert_eq!(platform_of("star_app_1.0.0.pkg", &o), MacOs);
    }
}
