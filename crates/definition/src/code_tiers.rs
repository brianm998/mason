// SPDX-License-Identifier: GPL-3.0-or-later

//! The tier of each piece of code (`.mason/tiers.toml`, task 2897): C0 integrity, C1 flow,
//! C2 features, C3 presentation. Pure: it parses text and answers questions about paths, and
//! no verdict, selection or placement reads it. (`tiers.rs` is another thing: model tiers.)
//!
//! Rules are `[[rule]]` tables with `tier`, `paths` and `reason`. A path is a glob as in the
//! daemon's `protect.rs` (`**` any number of segments, `*` a run inside one segment, `?` one
//! character), or `path::fn` where `fn` may use `*` and names one function of a mixed file.
//! `path::fn` entries are checked first, then the file entries; in each group the first rule
//! wins, and a path no rule matches is C2.

use toml_edit::DocumentMut;

/// How critical code is: what goes wrong if it breaks and nobody notices for a day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    C0,
    C1,
    C2,
    C3,
}

impl Tier {
    pub fn parse(s: &str) -> Option<Tier> {
        Some(match s {
            "C0" => Tier::C0,
            "C1" => Tier::C1,
            "C2" => Tier::C2,
            "C3" => Tier::C3,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Tier::C0 => "C0",
            Tier::C1 => "C1",
            Tier::C2 => "C2",
            Tier::C3 => "C3",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub tier: Tier,
    pub paths: Vec<String>,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tiers {
    pub rules: Vec<Rule>,
}

impl Tiers {
    /// Parse the text of `.mason/tiers.toml`. A rule with an unknown tier, no paths or no
    /// reason is an error that names the rule (counted from 1).
    pub fn parse(text: &str) -> Result<Tiers, String> {
        let doc: DocumentMut = text.parse().map_err(|e| format!("tiers: {e}"))?;
        let mut rules = vec![];
        let Some(tables) = doc.get("rule") else {
            return Ok(Tiers { rules });
        };
        let tables = tables
            .as_array_of_tables()
            .ok_or("tiers: `rule` must be an array of tables ([[rule]])")?;
        for (i, t) in tables.iter().enumerate() {
            let n = i + 1;
            let tier = t
                .get("tier")
                .and_then(|v| v.as_str())
                .ok_or(format!("tiers: rule {n} has no tier"))?;
            let tier = Tier::parse(tier).ok_or(format!(
                "tiers: rule {n}: unknown tier `{tier}` (C0, C1, C2 or C3)"
            ))?;
            let paths: Vec<String> = t
                .get("paths")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|p| p.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if paths.is_empty() {
                return Err(format!("tiers: rule {n} has no paths"));
            }
            let reason = t
                .get("reason")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            if reason.is_empty() {
                return Err(format!("tiers: rule {n} has no reason"));
            }
            rules.push(Rule {
                tier,
                paths,
                reason: reason.to_string(),
            });
        }
        Ok(Tiers { rules })
    }

    /// The tier of `path` (and of function `fn_name` in it, when given) and the index (from 0)
    /// of the rule that decided it; `None` when no rule matches and the path is C2.
    pub fn tier_of(&self, path: &str, fn_name: Option<&str>) -> (Tier, Option<usize>) {
        let path = path.trim_start_matches("./");
        if let Some(f) = fn_name {
            for (i, r) in self.rules.iter().enumerate() {
                for p in &r.paths {
                    if let Some((file, pat)) = p.split_once("::") {
                        if file == path && glob(pat, f) {
                            return (r.tier, Some(i));
                        }
                    }
                }
            }
        }
        for (i, r) in self.rules.iter().enumerate() {
            if r.paths.iter().any(|p| !p.contains("::") && glob(p, path)) {
                return (r.tier, Some(i));
            }
        }
        (Tier::C2, None)
    }
}

/// `**` any number of path segments (even none), `*` any run of characters inside a segment (or,
/// in a function name, any run), `?` one character. The same rules as `protect::glob`.
pub fn glob(pattern: &str, path: &str) -> bool {
    fn seg(p: &[u8], s: &[u8]) -> bool {
        match (p.first(), s.first()) {
            (None, None) => true,
            (Some(b'*'), _) => seg(&p[1..], s) || (!s.is_empty() && seg(p, &s[1..])),
            (Some(b'?'), Some(_)) => seg(&p[1..], &s[1..]),
            (Some(a), Some(b)) if a == b => seg(&p[1..], &s[1..]),
            _ => false,
        }
    }
    fn go(p: &[&str], s: &[&str]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some(&"**") => (0..=s.len()).any(|i| go(&p[1..], &s[i..])),
            Some(seg_p) => {
                !s.is_empty() && seg(seg_p.as_bytes(), s[0].as_bytes()) && go(&p[1..], &s[1..])
            }
        }
    }
    let p: Vec<&str> = pattern.split('/').collect();
    let s: Vec<&str> = path.split('/').collect();
    go(&p, &s)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"
[[rule]]
tier = "C0"
paths = ["a/jobs.rs::submit_*", "a/jobs.rs::gate"]
reason = "the gate"

[[rule]]
tier = "C3"
paths = ["a/views/**", "a/first.rs"]
reason = "views"

[[rule]]
tier = "C1"
paths = ["a/**"]
reason = "flow"

[[rule]]
tier = "C0"
paths = ["a/first.rs"]
reason = "never reached"
"#;

    fn tiers() -> Tiers {
        Tiers::parse(TEXT).unwrap()
    }

    #[test]
    fn first_matching_rule_wins() {
        let t = tiers();
        assert_eq!(t.tier_of("a/first.rs", None), (Tier::C3, Some(1)));
        assert_eq!(t.tier_of("a/views/x/y.rs", None), (Tier::C3, Some(1)));
        assert_eq!(t.tier_of("a/other.rs", None), (Tier::C1, Some(2)));
    }

    #[test]
    fn a_function_entry_wins_over_the_file_rule() {
        let t = tiers();
        assert_eq!(t.tier_of("a/jobs.rs", None), (Tier::C1, Some(2)));
        assert_eq!(t.tier_of("a/jobs.rs", Some("gate")), (Tier::C0, Some(0)));
        assert_eq!(
            t.tier_of("a/jobs.rs", Some("submit_gated")),
            (Tier::C0, Some(0))
        );
        assert_eq!(t.tier_of("a/jobs.rs", Some("run")), (Tier::C1, Some(2)));
    }

    #[test]
    fn an_unmatched_path_is_c2() {
        assert_eq!(tiers().tier_of("b/x.rs", None), (Tier::C2, None));
        assert_eq!(
            Tiers::default().tier_of("a/x.rs", Some("f")),
            (Tier::C2, None)
        );
    }

    #[test]
    fn star_in_a_function_name() {
        let t = tiers();
        assert_eq!(t.tier_of("a/jobs.rs", Some("submit_")).0, Tier::C0);
        assert_eq!(t.tier_of("a/jobs.rs", Some("resubmit_x")).0, Tier::C1);
    }

    #[test]
    fn parse_errors() {
        let err = |t: &str| Tiers::parse(t).unwrap_err();
        assert!(
            err("[[rule]]\ntier = \"C9\"\npaths = [\"a\"]\nreason = \"r\"\n")
                .contains("unknown tier")
        );
        assert!(err("[[rule]]\npaths = [\"a\"]\nreason = \"r\"\n").contains("no tier"));
        assert!(err("[[rule]]\ntier = \"C0\"\npaths = []\nreason = \"r\"\n").contains("no paths"));
        assert!(err("[[rule]]\ntier = \"C0\"\nreason = \"r\"\n").contains("no paths"));
        assert!(err("[[rule]]\ntier = \"C0\"\npaths = [\"a\"]\n").contains("no reason"));
        assert!(
            err("[[rule]]\ntier = \"C0\"\npaths = [\"a\"]\nreason = \" \"\n").contains("no reason")
        );
        assert!(err("[[rule]\n").starts_with("tiers:"));
    }
}
