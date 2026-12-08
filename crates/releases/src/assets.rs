// SPDX-License-Identifier: GPL-3.0-or-later

//! Which assets a build's draft must carry (task 1696, decision 1822). Pure: the daemon lists
//! the draft's assets and this says what is missing or unsigned.
//!
//! Each `[train.assets] patterns` entry, with `{version}`, `{build}` and `{train}` filled in,
//! must match at least one asset (`*` and `?` are wildcards). With `require_signed`, every
//! matched asset needs a `<name>.minisig` sidecar next to it.

use crate::downloads::glob_match;
use crate::tags::fill_tag;
use crate::Train;

/// The suffix of a signature sidecar.
pub const SIGNATURE: &str = ".minisig";

/// The train's expected asset patterns for this build, placeholders filled.
pub fn expected(train: &Train, version: &str, build: u64) -> Vec<String> {
    train
        .assets
        .patterns
        .iter()
        .map(|p| fill_tag(p, &train.name, version, Some(build)))
        .collect()
}

/// What the check found wrong.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Findings {
    /// Patterns that no asset matches.
    pub missing: Vec<String>,
    /// Matched assets with no signature sidecar (only with `require_signed`).
    pub unsigned: Vec<String>,
}

impl Findings {
    pub fn ok(&self) -> bool {
        self.missing.is_empty() && self.unsigned.is_empty()
    }

    /// The reason a step fails with.
    pub fn reason(&self) -> String {
        let mut parts = vec![];
        if !self.missing.is_empty() {
            parts.push(format!(
                "the draft has no asset for: {}",
                self.missing.join(", ")
            ));
        }
        if !self.unsigned.is_empty() {
            parts.push(format!(
                "these assets have no {SIGNATURE} signature: {}",
                self.unsigned.join(", ")
            ));
        }
        parts.join("; ")
    }
}

/// Check the `present` asset names against the `expected` patterns.
pub fn check(expected: &[String], present: &[String], require_signed: bool) -> Findings {
    let mut f = Findings::default();
    for pat in expected {
        let hits: Vec<&String> = present.iter().filter(|n| glob_match(pat, n)).collect();
        if hits.is_empty() {
            f.missing.push(pat.clone());
            continue;
        }
        if !require_signed {
            continue;
        }
        for n in hits {
            if n.ends_with(SIGNATURE) && !pat.ends_with(SIGNATURE) {
                continue;
            }
            let sidecar = format!("{n}{SIGNATURE}");
            if !present.contains(&sidecar) && !f.unsigned.contains(n) {
                f.unsigned.push(n.clone());
            }
        }
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_missing_pattern_is_named() {
        let f = check(
            &names(&["App-1.2.0.dmg", "App-*.zip"]),
            &names(&["App-1.2.0.dmg"]),
            false,
        );
        assert_eq!(f.missing, names(&["App-*.zip"]));
        assert!(!f.ok());
        assert!(f.reason().contains("App-*.zip"));
    }

    #[test]
    fn unsigned_only_matters_when_required() {
        let want = names(&["App-1.2.0.dmg"]);
        let have = names(&["App-1.2.0.dmg"]);
        assert!(check(&want, &have, false).ok());
        let f = check(&want, &have, true);
        assert_eq!(f.unsigned, names(&["App-1.2.0.dmg"]));
        let signed = names(&["App-1.2.0.dmg", "App-1.2.0.dmg.minisig"]);
        assert!(check(&want, &signed, true).ok());
    }

    #[test]
    fn a_wildcard_does_not_demand_a_signature_of_a_signature() {
        let have = names(&["a.zip", "a.zip.minisig"]);
        assert!(check(&names(&["a*"]), &have, true).ok());
    }

    #[test]
    fn placeholders_are_filled() {
        let mut t = crate::parse(include_str!("../tests/fixtures/valid-star.toml"))
            .unwrap()
            .trains
            .remove(0);
        t.name = "app".into();
        t.assets.patterns = vec!["{train}-{version}-{build}.dmg".into()];
        assert_eq!(expected(&t, "1.2.0", 7), names(&["app-1.2.0-7.dmg"]));
    }
}
