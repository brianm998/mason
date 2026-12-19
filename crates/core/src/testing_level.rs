// SPDX-License-Identifier: GPL-3.0-or-later

//! How much testing a filed task asks for (#3302): `none`, `smoke`, `medium` or `full`, and
//! whether the filer's word is exact (`override`) or a floor the selector may widen.
//!
//! Stored on the task as two task overrides, [`KEY_LEVEL`] and [`KEY_OVERRIDE`], so no event or
//! migration is needed. Pure: the test step and landing read these keys in a later task.

/// Task override key holding the level word.
pub const KEY_LEVEL: &str = "testing.level";
/// Task override key holding `true` when the level is exact.
pub const KEY_OVERRIDE: &str = "testing.override";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TestingLevel {
    /// Lint and the build only.
    None,
    /// Lint, build and the smoke set.
    Smoke,
    /// Selected tests plus the smoke set (the default).
    #[default]
    Medium,
    /// Full regression.
    Full,
}

/// The words, in order.
pub const WORDS: &[&str] = &["none", "smoke", "medium", "full"];

impl TestingLevel {
    pub fn word(self) -> &'static str {
        match self {
            TestingLevel::None => "none",
            TestingLevel::Smoke => "smoke",
            TestingLevel::Medium => "medium",
            TestingLevel::Full => "full",
        }
    }

    /// Parse one of the four words (any case); anything else is refused with the list.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" => Ok(TestingLevel::None),
            "smoke" => Ok(TestingLevel::Smoke),
            "medium" => Ok(TestingLevel::Medium),
            "full" => Ok(TestingLevel::Full),
            _ => Err(format!(
                "`{}` is not a testing level; use {}",
                s.trim(),
                WORDS.join(", ")
            )),
        }
    }
}

/// A task's testing request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Testing {
    pub level: TestingLevel,
    pub exact: bool,
    /// A level was filed (not the default).
    pub filed: bool,
}

impl Testing {
    /// Read the request from a task's overrides (`(key, value)` pairs).
    pub fn from_overrides(ov: &[(String, String)]) -> Testing {
        let get = |k: &str| ov.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
        let parsed = get(KEY_LEVEL).and_then(|v| TestingLevel::parse(v).ok());
        Testing {
            level: parsed.unwrap_or_default(),
            exact: get(KEY_OVERRIDE) == Some("true"),
            filed: parsed.is_some(),
        }
    }

    /// "smoke (filed)", "full (override)", "medium (default)".
    pub fn line(&self) -> String {
        let how = if self.exact {
            "override"
        } else if self.filed {
            "filed"
        } else {
            "default"
        };
        format!("{} ({how})", self.level.word())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_round_trip_and_default_is_medium() {
        for w in WORDS {
            assert_eq!(TestingLevel::parse(w).unwrap().word(), *w);
        }
        assert_eq!(TestingLevel::default(), TestingLevel::Medium);
        assert_eq!(TestingLevel::parse(" FULL ").unwrap(), TestingLevel::Full);
        let e = TestingLevel::parse("heavy").unwrap_err();
        assert!(e.contains("none, smoke, medium, full"), "{e}");
        assert!(
            TestingLevel::None < TestingLevel::Smoke && TestingLevel::Medium < TestingLevel::Full
        );
        let t = Testing::from_overrides(&[]);
        assert_eq!(t.line(), "medium (default)");
        let t = Testing::from_overrides(&[(KEY_LEVEL.into(), "smoke".into())]);
        assert_eq!(t.line(), "smoke (filed)");
        let t = Testing::from_overrides(&[
            (KEY_LEVEL.into(), "full".into()),
            (KEY_OVERRIDE.into(), "true".into()),
        ]);
        assert_eq!(t.line(), "full (override)");
    }
}
