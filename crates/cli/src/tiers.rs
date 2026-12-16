// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason tiers why <path[::fn]>`: which tier a piece of code is in and which rule of
//! `.mason/tiers.toml` decided it. Reads the file from the current worktree; no daemon.

use mason_definition::code_tiers::Tiers;
use std::path::Path;

/// The answer for `target` (`path` or `path::fn`) against the tiers file under `root`.
pub fn why(root: &Path, target: &str) -> Result<String, String> {
    let file = root.join(".mason/tiers.toml");
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let tiers = Tiers::parse(&text)?;
    Ok(explain(&tiers, target))
}

/// "C0: rule 7, `crates/store/src/lib.rs`: reason" (rules count from 1), or "C2: no rule matches".
pub fn explain(tiers: &Tiers, target: &str) -> String {
    let (path, func) = match target.split_once("::") {
        Some((p, f)) => (p, Some(f)),
        None => (target, None),
    };
    let (tier, rule) = tiers.tier_of(path, func);
    match rule {
        None => format!("{}: no rule matches", tier.name()),
        Some(i) => {
            let r = &tiers.rules[i];
            format!(
                "{}: rule {}, `{}`: {}",
                tier.name(),
                i + 1,
                r.paths.join("` `"),
                r.reason
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".mason")).unwrap();
        std::fs::write(
            d.path().join(".mason/tiers.toml"),
            "[[rule]]\ntier = \"C3\"\npaths = [\"views/**\"]\nreason = \"display\"\n\n\
             [[rule]]\ntier = \"C0\"\npaths = [\"store/lib.rs\", \"store/lib.rs::write_*\"]\nreason = \"the log\"\n",
        )
        .unwrap();
        d
    }

    #[test]
    fn tiers_why_names_the_rule_and_reason() {
        let d = scratch();
        let a = why(d.path(), "store/lib.rs").unwrap();
        assert_eq!(
            a,
            "C0: rule 2, `store/lib.rs` `store/lib.rs::write_*`: the log"
        );
        assert!(why(d.path(), "views/a/b.rs")
            .unwrap()
            .starts_with("C3: rule 1,"));
        assert!(why(d.path(), "store/lib.rs::write_row")
            .unwrap()
            .contains("rule 2"));
    }

    #[test]
    fn tiers_why_without_a_rule_is_c2() {
        let d = scratch();
        assert_eq!(why(d.path(), "other/x.rs").unwrap(), "C2: no rule matches");
        assert!(why(&d.path().join("nowhere"), "x").is_err());
    }
}
