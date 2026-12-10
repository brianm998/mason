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
    /// A step that is not a secret or variable ("publish the draft on GitHub"). It is never
    /// looked up: only the owner's tick marks it done, and `verify` says how they can tell.
    Manual,
}

impl ActionScope {
    /// `repo`, `var`, `env:<name>` or `manual`.
    pub fn parse(s: &str) -> Option<ActionScope> {
        match s {
            "repo" => Some(ActionScope::Repo),
            "var" => Some(ActionScope::Var),
            "manual" => Some(ActionScope::Manual),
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
            ActionScope::Manual => "manual".into(),
        }
    }

    /// What the owner adds, in words: "repository secret", "environment secret (prod)", ...
    pub fn describe(&self) -> String {
        match self {
            ActionScope::Repo => "repository secret".into(),
            ActionScope::Var => "repository variable".into(),
            ActionScope::Env(e) => format!("secret of the environment {e}"),
            ActionScope::Manual => "a step by hand (not a secret)".into(),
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

/// Stands for the task's id in a body written before the id exists; the reducer replaces it
/// when it files the task ([`fill_task_id`]).
pub const TASK_ID_MARK: &str = "{owner-action-task-id}";

/// The body with [`TASK_ID_MARK`] replaced by `id`.
pub fn fill_task_id(body: &str, id: u64) -> String {
    body.replace(TASK_ID_MARK, &id.to_string())
}

/// The command that ticks `name` on the task (the id is [`TASK_ID_MARK`] until filed).
pub fn tick_command(task: &str, name: &str) -> String {
    if name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_-.:/".contains(c))
    {
        format!("mason task tick {task} {name}")
    } else {
        format!("mason task tick {task} '{}'", name.replace('\'', "'\\''"))
    }
}

/// Text from the filer, with the id mark taken out so only MASON's own lines carry it.
fn clean(s: &str) -> String {
    s.replace(TASK_ID_MARK, "").trim().to_string()
}

/// The task body of an owner-action filing (#2249), in Markdown: the filer's `summary`, how to
/// mark each item done, whether MASON can check the items itself (`can_list`: the project has a
/// `[services.secrets]` token), and one numbered entry per item. Items carry no value, so
/// neither does the body. The task id is [`TASK_ID_MARK`] until the reducer files it.
pub fn render_body(summary: &str, items: &[ActionItem], can_list: bool) -> String {
    let id = TASK_ID_MARK;
    let mut b = String::new();
    b.push_str(&clean(summary));
    b.push_str("\n\n## Mark each item done\n\n");
    b.push_str(&format!(
        "Run `mason task tick {id} <NAME>` once you have done an item (each item below gives \
         its exact command), or press its Done button on the task page in a monitor that shows \
         the checklist. `mason task show {id}` lists every item with its status. Ticking the \
         last open item closes this task.\n\n"
    ));
    b.push_str("## Can MASON check these itself?\n\n");
    let secrets = items.iter().any(|i| i.scope != ActionScope::Manual);
    let manual = items.iter().any(|i| i.scope == ActionScope::Manual);
    if !secrets {
        b.push_str(
            "No: every item is a step by hand, which MASON never looks up. Your tick is the \
             only check.\n",
        );
    } else if can_list {
        b.push_str(
            "Yes, for secrets and variables: the project's `[services.secrets]` token lists \
             their names (never their values) on every re-check, and an item it finds present \
             is done without a tick. If the token may not read the names, the item shows as \
             can't verify and your tick marks it done. An item it can read and finds missing \
             cannot be ticked: add it.",
        );
        if manual {
            b.push_str(" A step by hand is done only by your tick.");
        }
        b.push('\n');
    } else {
        b.push_str(
            "No: the project has no `[services.secrets]` token that can list names, so MASON \
             cannot see its secrets or variables. Your tick is the only check: tick each item \
             once you have done it.\n",
        );
    }
    b.push_str("\n## Items\n");
    for (n, i) in items.iter().enumerate() {
        let name = clean(&i.name);
        b.push_str(&format!(
            "\n{}. **{name}**, {}\n",
            n + 1,
            i.scope.describe()
        ));
        let indent = |t: &str| clean(t).replace('\n', "\n     ");
        b.push_str(&format!("   - How: {}\n", indent(&i.how)));
        if i.scope != ActionScope::Manual {
            let enc = clean(&i.encode);
            b.push_str(&format!(
                "   - Value encoding: {}\n",
                if enc.is_empty() { "as is" } else { &enc }
            ));
        }
        if !clean(&i.verify).is_empty() {
            b.push_str(&format!(
                "   - How to tell it worked: {}\n",
                indent(&i.verify)
            ));
        }
        b.push_str(&format!("   - Done: `{}`\n", tick_command(id, &name)));
    }
    b
}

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
        for s in ["repo", "var", "env:prod", "manual"] {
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

    fn it(name: &str, scope: ActionScope) -> ActionItem {
        ActionItem {
            name: name.into(),
            scope,
            how: format!("get {name}\nfrom the site"),
            encode: if name == "CERT" {
                "base64".into()
            } else {
                String::new()
            },
            verify: if scope_is_manual(name) {
                "the draft is public".into()
            } else {
                String::new()
            },
        }
    }

    fn scope_is_manual(name: &str) -> bool {
        name == "Publish the draft"
    }

    #[test]
    fn the_body_names_every_item_its_tick_and_the_cant_verify_note() {
        let items = vec![
            it("APPLE_TEAM_ID", ActionScope::Var),
            it("CERT", ActionScope::Env("prod".into())),
            it("Publish the draft", ActionScope::Manual),
        ];
        let body = fill_task_id(
            &render_body(
                &format!("Unlocks the first release. {TASK_ID_MARK}"),
                &items,
                false,
            ),
            42,
        );
        assert!(body.starts_with("Unlocks the first release."), "{body}");
        assert!(body.contains("## Mark each item done"), "{body}");
        assert!(body.contains("mason task tick 42 <NAME>"), "{body}");
        assert!(body.contains("mason task show 42"), "{body}");
        assert!(body.contains("no `[services.secrets]` token"), "{body}");
        assert!(body.contains("Your tick is the only check"), "{body}");
        assert!(
            body.contains("1. **APPLE_TEAM_ID**, repository variable"),
            "{body}"
        );
        assert!(
            body.contains("2. **CERT**, secret of the environment prod"),
            "{body}"
        );
        assert!(
            body.contains("3. **Publish the draft**, a step by hand"),
            "{body}"
        );
        assert!(
            body.contains("`mason task tick 42 APPLE_TEAM_ID`"),
            "{body}"
        );
        assert!(body.contains("`mason task tick 42 CERT`"), "{body}");
        assert!(
            body.contains("`mason task tick 42 'Publish the draft'`"),
            "{body}"
        );
        assert!(body.contains("Value encoding: base64"), "{body}");
        assert!(body.contains("Value encoding: as is"), "{body}");
        assert!(
            body.contains("How to tell it worked: the draft is public"),
            "{body}"
        );
        assert!(body.contains("get CERT\n     from the site"), "{body}");
        // The filer's own text never carries the id mark; no item has a value.
        assert!(!body.contains(TASK_ID_MARK));
        assert!(!body.to_lowercase().contains("value:"), "{body}");
        let checked = render_body("s", &items[..1], true);
        assert!(checked.contains("lists their names"), "{checked}");
        let manual = render_body("s", &items[2..], true);
        assert!(manual.contains("every item is a step by hand"), "{manual}");
    }
}
