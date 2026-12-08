// SPDX-License-Identifier: GPL-3.0-or-later

//! Which required secret and variable names exist. Pure: the daemon lists the names (names
//! only, never values) and this module decides what is present, missing or cannot be told.

use crate::config::SecretScope;

/// What listing the names of one scope gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Presence {
    /// The names the token could read.
    Read(Vec<String>),
    /// The token is not allowed to list them (HTTP 401 or 403).
    Denied,
    /// The list could not be read for another reason (the text says why).
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Present,
    Missing,
    /// The names cannot be listed; the text says why.
    CantVerify(String),
}

/// One required name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Need {
    pub name: String,
    pub scope: SecretScope,
    /// The owner ticked it by hand.
    pub ticked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub scope: SecretScope,
    pub status: Status,
    pub ticked: bool,
}

impl Row {
    /// Still needs the owner: missing, or not verifiable and not ticked.
    pub fn open(&self) -> bool {
        match self.status {
            Status::Present => false,
            Status::Missing => true,
            Status::CantVerify(_) => !self.ticked,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub rows: Vec<Row>,
    pub open: usize,
    pub complete: bool,
}

/// What the owner sees when the token may not list names.
pub fn cant_verify_text(scope: &SecretScope) -> String {
    let what = match scope {
        SecretScope::Var => "Variables: read",
        _ => "Secrets: read",
    };
    format!("can't verify: needs a token with {what}")
}

fn presence_of<'a>(
    presence: &'a [(SecretScope, Presence)],
    scope: &SecretScope,
) -> Option<&'a Presence> {
    presence.iter().find(|(s, _)| s == scope).map(|(_, p)| p)
}

/// The status of one name. A scope nobody listed cannot be verified.
pub fn status(name: &str, scope: &SecretScope, presence: &[(SecretScope, Presence)]) -> Status {
    match presence_of(presence, scope) {
        Some(Presence::Read(names)) if names.iter().any(|n| n == name) => Status::Present,
        Some(Presence::Read(_)) => Status::Missing,
        Some(Presence::Denied) => Status::CantVerify(cant_verify_text(scope)),
        Some(Presence::Failed(why)) => Status::CantVerify(format!("can't verify: {why}")),
        None => Status::CantVerify("can't verify: not listed".into()),
    }
}

pub fn evaluate(needs: &[Need], presence: &[(SecretScope, Presence)]) -> Verdict {
    let rows: Vec<Row> = needs
        .iter()
        .map(|n| Row {
            name: n.name.clone(),
            scope: n.scope.clone(),
            status: status(&n.name, &n.scope, presence),
            ticked: n.ticked,
        })
        .collect();
    let open = rows.iter().filter(|r| r.open()).count();
    Verdict {
        rows,
        open,
        complete: open == 0,
    }
}

/// The gate the runner calls: the first name still needed, and the task that asks for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Missing {
    pub name: String,
    pub scope: SecretScope,
    pub task: u64,
}

impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "secret `{}` is missing: see owner-action task #{}",
            self.name, self.task
        )
    }
}

pub fn gate(
    needs: &[Need],
    presence: &[(SecretScope, Presence)],
    task: u64,
) -> Result<(), Missing> {
    let v = evaluate(needs, presence);
    match v.rows.into_iter().find(|r| r.open()) {
        None => Ok(()),
        Some(r) => Err(Missing {
            name: r.name,
            scope: r.scope,
            task,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn need(n: &str, scope: SecretScope, ticked: bool) -> Need {
        Need {
            name: n.into(),
            scope,
            ticked,
        }
    }
    fn read(v: &[&str]) -> Presence {
        Presence::Read(v.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn two_of_three_leaves_one_open() {
        let needs = [
            need("A", SecretScope::Repo, false),
            need("B", SecretScope::Repo, false),
            need("C", SecretScope::Repo, false),
        ];
        let p = [(SecretScope::Repo, read(&["A", "C"]))];
        let v = evaluate(&needs, &p);
        assert_eq!((v.open, v.complete), (1, false));
        assert_eq!(v.rows[1].status, Status::Missing);
        let e = gate(&needs, &p, 9).unwrap_err();
        assert_eq!((e.name.as_str(), e.task), ("B", 9));
        assert!(e.to_string().contains("`B`") && e.to_string().contains("#9"));
        let p = [(SecretScope::Repo, read(&["A", "B", "C"]))];
        assert!(evaluate(&needs, &p).complete);
        assert!(gate(&needs, &p, 9).is_ok());
    }

    #[test]
    fn denied_cannot_be_verified_until_ticked() {
        let p = [
            (SecretScope::Repo, Presence::Denied),
            (SecretScope::Var, Presence::Denied),
        ];
        let v = evaluate(&[need("A", SecretScope::Repo, false)], &p);
        assert_eq!(
            v.rows[0].status,
            Status::CantVerify("can't verify: needs a token with Secrets: read".into())
        );
        assert_eq!(v.open, 1);
        assert!(evaluate(&[need("A", SecretScope::Repo, true)], &p).complete);
        let v = evaluate(&[need("V", SecretScope::Var, false)], &p);
        assert!(
            matches!(&v.rows[0].status, Status::CantVerify(t) if t.contains("Variables: read"))
        );
    }

    #[test]
    fn a_tick_does_not_hide_a_missing_name_the_token_can_read() {
        let p = [(SecretScope::Env("prod".into()), read(&[]))];
        let v = evaluate(&[need("A", SecretScope::Env("prod".into()), true)], &p);
        assert_eq!(v.open, 1);
        let v = evaluate(&[need("A", SecretScope::Repo, false)], &p);
        assert!(matches!(v.rows[0].status, Status::CantVerify(_)));
        let v = evaluate(
            &[need("A", SecretScope::Repo, false)],
            &[(SecretScope::Repo, Presence::Failed("timeout".into()))],
        );
        assert_eq!(
            v.rows[0].status,
            Status::CantVerify("can't verify: timeout".into())
        );
    }
}
