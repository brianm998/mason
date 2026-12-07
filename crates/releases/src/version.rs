// SPDX-License-Identifier: GPL-3.0-or-later

//! A version, `X.Y.Z` with an optional `-pre` part (which sorts before the release). It is
//! the update channel's version (the daemon's `release.rs` re-exports it) and the release
//! engine's: one parse, one ordering.

/// A version, `X.Y.Z` with an optional `-pre` part (which sorts before the release).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    nums: (u64, u64, u64),
    /// A pre-release is older than the same numbers without one.
    final_release: bool,
    pre: String,
}

impl Version {
    /// `1.2.3`, `v1.2.3`, `1.2.3-rc1`. Anything else, including build metadata, is not one.
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.strip_prefix('v').unwrap_or(s);
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        if let Some(p) = pre {
            if p.is_empty() || !p.chars().all(|c| c.is_ascii_alphanumeric() || c == '.') {
                return None;
            }
        }
        let mut it = core.split('.');
        let mut n = || -> Option<u64> {
            let p = it.next()?;
            if p.is_empty() || p.len() > 9 || !p.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            p.parse().ok()
        };
        let nums = (n()?, n()?, n()?);
        if it.next().is_some() {
            return None;
        }
        Some(Version {
            nums,
            final_release: pre.is_none(),
            pre: pre.unwrap_or_default().into(),
        })
    }

    /// A version a train can release: exactly `X.Y.Z`. No `v`, no pre-release, no build
    /// metadata (the tag pattern adds those).
    pub fn parse_release(s: &str) -> Option<Version> {
        Version::parse(s).filter(|v| v.final_release && v.text() == s)
    }

    /// The name used for directories and `--runtime-sha`: without the `v`.
    pub fn text(&self) -> String {
        let (a, b, c) = self.nums;
        if self.final_release {
            format!("{a}.{b}.{c}")
        } else {
            format!("{a}.{b}.{c}-{}", self.pre)
        }
    }

    /// The release one patch up (`3.0.3` is followed by `3.0.4`).
    pub fn next_patch(&self) -> Version {
        let (a, b, c) = self.nums;
        Version {
            nums: (a, b, c + 1),
            final_release: true,
            pre: String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers_and_prereleases_sort_first() {
        let v = |s| Version::parse(s).unwrap();
        assert!(v("0.10.0") > v("0.9.9"));
        assert!(v("v1.0.0") > v("1.0.0-rc1"));
        assert!(v("1.0.0-rc2") > v("1.0.0-rc1"));
        assert_eq!(v("v1.2.3").text(), "1.2.3");
        for bad in [
            "", "1.2", "1.2.3.4", "../1.2.3", "1.2.x", "1.2.3-", "1.2.3+b",
        ] {
            assert!(Version::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_release_version_is_plain_x_y_z() {
        assert!(Version::parse_release("3.1.0").is_some());
        for bad in ["v3.1.0", "3.1.0-rc1", "3.1", "3.1.0+b", "", "03.1.0"] {
            assert!(Version::parse_release(bad).is_none(), "{bad}");
        }
        assert_eq!(
            Version::parse_release("3.0.3").unwrap().next_patch().text(),
            "3.0.4"
        );
    }
}
