// SPDX-License-Identifier: GPL-3.0-or-later

//! Owner-action tasks: a checklist of things only a person can do (add a secret, make an API
//! key). No agent is ever given such a task. Names only: an item never carries a value.

/// Where a named secret or variable lives.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ActionScope {
    /// A repository secret.
    Repo,
    /// A repository variable.
    Var,
    /// A secret of the named environment.
    Env(String),
}

impl ActionScope {
    /// `repo`, `var` or `env:<name>`.
    pub fn parse(s: &str) -> Option<ActionScope> {
        match s {
            "repo" => Some(ActionScope::Repo),
            "var" => Some(ActionScope::Var),
            _ => match s.strip_prefix("env:") {
                Some(e) if !e.trim().is_empty() => Some(ActionScope::Env(e.trim().to_string())),
                _ => None,
            },
        }
    }

    pub fn text(&self) -> String {
        match self {
            ActionScope::Repo => "repo".into(),
            ActionScope::Var => "var".into(),
            ActionScope::Env(e) => format!("env:{e}"),
        }
    }
}

/// One thing the owner has to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionItem {
    /// The secret or variable name.
    pub name: String,
    pub scope: ActionScope,
    /// What to do, in words (shown as owner steps).
    pub how: String,
    /// How the value must be encoded (for example `base64`); empty when it is plain.
    pub encode: String,
    /// How the owner can check it by hand.
    pub verify: String,
}

/// The wait reason shown for an owner-action task.
pub const OWNER_ACTION_WAIT: &str = "owner action";

/// Five fields per item, flat, for the log.
pub fn items_to_fields(items: &[ActionItem]) -> Vec<String> {
    let mut v = vec![];
    for i in items {
        v.push(i.name.clone());
        v.push(i.scope.text());
        v.push(i.how.clone());
        v.push(i.encode.clone());
        v.push(i.verify.clone());
    }
    v
}

/// The inverse of [`items_to_fields`]. `None` when the list is malformed.
pub fn items_from_fields(f: &[String]) -> Option<Vec<ActionItem>> {
    if !f.len().is_multiple_of(5) {
        return None;
    }
    f.chunks(5)
        .map(|c| {
            Some(ActionItem {
                name: c[0].clone(),
                scope: ActionScope::parse(&c[1])?,
                how: c[2].clone(),
                encode: c[3].clone(),
                verify: c[4].clone(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_and_fields_round_trip() {
        for s in ["repo", "var", "env:prod"] {
            assert_eq!(ActionScope::parse(s).unwrap().text(), s);
        }
        assert!(ActionScope::parse("env:").is_none());
        assert!(ActionScope::parse("x").is_none());
        let items = vec![ActionItem {
            name: "KEY".into(),
            scope: ActionScope::Env("prod".into()),
            how: "h".into(),
            encode: "base64".into(),
            verify: String::new(),
        }];
        assert_eq!(items_from_fields(&items_to_fields(&items)).unwrap(), items);
        assert!(items_from_fields(&["a".into()]).is_none());
    }
}
