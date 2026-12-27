// SPDX-License-Identifier: GPL-3.0-or-later

//! Test groups: a project's tests sorted by how long they take, and which groups run in which
//! step (`docs/test-groups.md`). Pure rules; the daemon reads the settings and keeps each test's
//! group.

/// How far past a border a grouped test's mean must be before it changes group.
const STICK: f64 = 0.10;

/// A step the groups filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Develop,
    Testing,
    Nightly,
}

impl Step {
    pub const ALL: [Step; 3] = [Step::Develop, Step::Testing, Step::Nightly];

    pub fn name(self) -> &'static str {
        match self {
            Step::Develop => "develop",
            Step::Testing => "testing",
            Step::Nightly => "nightly",
        }
    }

    pub fn parse(s: &str) -> Option<Step> {
        Step::ALL.into_iter().find(|x| x.name() == s)
    }
}

/// What a red test of a group does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OnRed {
    #[default]
    Red,
    Warn,
}

impl OnRed {
    pub fn name(self) -> &'static str {
        match self {
            OnRed::Red => "red",
            OnRed::Warn => "warn",
        }
    }

    pub fn parse(s: &str) -> Option<OnRed> {
        [OnRed::Red, OnRed::Warn]
            .into_iter()
            .find(|x| x.name() == s)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    /// Tests with a mean below this belong here; `None` is the group of everything longer.
    pub up_to_ms: Option<u64>,
    pub steps: Vec<Step>,
    pub on_red: OnRed,
}

/// A project's groups, shortest border first, the one without a border last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Groups(Vec<Group>);

impl Groups {
    /// Checks every rule of the settings and orders the groups. The error names the group.
    pub fn new(mut groups: Vec<Group>) -> Result<Groups, String> {
        for g in &mut groups {
            if g.name.is_empty()
                || !g
                    .name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
            {
                return Err(format!(
                    "test group name {:?} must be lowercase letters, digits, - and _",
                    g.name
                ));
            }
            if g.up_to_ms == Some(0) {
                return Err(format!("test group `{}`: up_to_s must be above 0", g.name));
            }
            g.steps.sort();
            g.steps.dedup();
            if g.steps.is_empty() {
                return Err(format!(
                    "test group `{}` names no step; give it develop, testing or nightly",
                    g.name
                ));
            }
            if !g.steps.contains(&Step::Nightly) {
                return Err(format!(
                    "test group `{}` is not in `nightly`: nightly must cover every group, so no \
                     test is never run",
                    g.name
                ));
            }
        }
        groups.sort_by(|a, b| {
            (a.up_to_ms.unwrap_or(u64::MAX), &a.name)
                .cmp(&(b.up_to_ms.unwrap_or(u64::MAX), &b.name))
        });
        for (i, g) in groups.iter().enumerate() {
            if let Some(o) = groups[..i].iter().find(|o| o.name == g.name) {
                return Err(format!("two test groups are named `{}`", o.name));
            }
        }
        let open: Vec<&str> = groups
            .iter()
            .filter(|g| g.up_to_ms.is_none())
            .map(|g| g.name.as_str())
            .collect();
        if open.len() != 1 {
            return Err(if open.is_empty() {
                "exactly one test group has no up_to_s (it takes everything longer); every group \
                 has one"
                    .into()
            } else {
                format!(
                    "exactly one test group has no up_to_s; {} have none",
                    open.join(" and ")
                )
            });
        }
        if let Some(w) = groups.windows(2).find(|w| w[0].up_to_ms == w[1].up_to_ms) {
            return Err(format!(
                "test groups `{}` and `{}` have the same up_to_s",
                w[0].name, w[1].name
            ));
        }
        Ok(Groups(groups))
    }

    pub fn all(&self) -> &[Group] {
        &self.0
    }

    pub fn get(&self, name: &str) -> Option<&Group> {
        self.0.iter().find(|g| g.name == name)
    }

    /// The names and borders: what decides which group a test is in. A change here sorts all
    /// tests afresh; a change of steps or `on_red` does not.
    pub fn borders(&self) -> String {
        self.0
            .iter()
            .map(|g| match g.up_to_ms {
                Some(ms) => format!("{}<{ms};", g.name),
                None => format!("{};", g.name),
            })
            .collect()
    }

    /// The group of a test with this mean time. A test already in `prev` stays there unless its
    /// mean is more than 10% past that group's border; a `prev` that no longer exists is
    /// ignored. A mean equal to a border belongs to the longer group. `None` when the test is
    /// unmeasured.
    pub fn assign(&self, prev: Option<&str>, mean_ms: Option<f64>) -> Option<&Group> {
        let mean = mean_ms?;
        if let Some(i) = prev.and_then(|p| self.0.iter().position(|g| g.name == p)) {
            let low = i
                .checked_sub(1)
                .and_then(|j| self.0[j].up_to_ms)
                .map_or(0.0, |ms| ms as f64 * (1.0 - STICK));
            let high = self.0[i]
                .up_to_ms
                .map_or(f64::INFINITY, |ms| ms as f64 * (1.0 + STICK));
            if (low..=high).contains(&mean) {
                return Some(&self.0[i]);
            }
        }
        self.0
            .iter()
            .find(|g| g.up_to_ms.is_none_or(|ms| mean < ms as f64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(name: &str, up_to_ms: Option<u64>, steps: &[Step]) -> Group {
        Group {
            name: name.into(),
            up_to_ms,
            steps: steps.to_vec(),
            on_red: OnRed::Red,
        }
    }

    fn three() -> Groups {
        use Step::*;
        Groups::new(vec![
            group("slow", None, &[Nightly]),
            group("fast", Some(1_000), &[Develop, Testing, Nightly]),
            group("medium", Some(20_000), &[Testing, Nightly]),
        ])
        .unwrap()
    }

    fn of(g: &Groups, prev: Option<&str>, mean: f64) -> String {
        g.assign(prev, Some(mean)).unwrap().name.clone()
    }

    #[test]
    fn a_mean_on_a_border_belongs_to_the_longer_group() {
        let g = three();
        let names: Vec<&str> = g.all().iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["fast", "medium", "slow"]);
        assert_eq!(of(&g, None, 999.9), "fast");
        assert_eq!(of(&g, None, 1_000.0), "medium");
        assert_eq!(of(&g, None, 20_000.0), "slow");
        assert!(g.assign(None, None).is_none(), "unmeasured");
        assert!(g.assign(Some("fast"), None).is_none(), "unmeasured");
    }

    #[test]
    fn a_grouped_test_moves_only_past_the_border_by_more_than_a_tenth() {
        let g = three();
        assert_eq!(of(&g, Some("fast"), 1_100.0), "fast");
        assert_eq!(of(&g, Some("fast"), 1_101.0), "medium");
        assert_eq!(of(&g, Some("medium"), 900.0), "medium");
        assert_eq!(of(&g, Some("medium"), 899.0), "fast");
        assert_eq!(of(&g, Some("slow"), 18_000.0), "slow");
        assert_eq!(of(&g, Some("slow"), 17_999.0), "medium");
        assert_eq!(of(&g, Some("fast"), 30_000.0), "slow");
        // A group that is gone is ignored.
        assert_eq!(of(&g, Some("tiny"), 1_050.0), "medium");
    }

    #[test]
    fn each_rule_of_the_settings_is_refused_by_name() {
        use Step::*;
        let no = |v: Vec<Group>| Groups::new(v).unwrap_err();
        let all = &[Nightly][..];
        assert!(no(vec![group("Fast", None, all)]).contains("lowercase"));
        assert!(no(vec![group("a", Some(0), all), group("b", None, all)]).contains("above 0"));
        assert!(no(vec![group("a", None, &[])]).contains("names no step"));
        assert!(no(vec![group("a", None, &[Develop])]).contains("nightly must cover"));
        assert!(no(vec![group("a", Some(1), all), group("a", None, all)]).contains("named `a`"));
        assert!(no(vec![group("a", Some(1), all)]).contains("has no up_to_s"));
        assert!(no(vec![]).contains("has no up_to_s"));
        assert!(no(vec![group("a", None, all), group("b", None, all)]).contains("a and b"));
        assert!(no(vec![
            group("a", Some(5), all),
            group("b", Some(5), all),
            group("c", None, all)
        ])
        .contains("same up_to_s"));
    }
}
