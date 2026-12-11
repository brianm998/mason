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
    /// What to do as typed blocks (#2327); empty when the item was filed without. Clients draw
    /// commands and edits as copyable boxes; [`ActionItem::view_blocks`] derives them from `how`.
    pub blocks: Vec<ActionBlock>,
}

/// How an `edit` block changes its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditAction {
    /// Append or add these lines.
    Add,
    /// The file's whole content.
    Replace,
}

impl EditAction {
    pub fn parse(s: &str) -> Option<EditAction> {
        match s {
            "add" => Some(EditAction::Add),
            "replace" => Some(EditAction::Replace),
            _ => None,
        }
    }
    pub fn text(self) -> &'static str {
        match self {
            EditAction::Add => "add",
            EditAction::Replace => "replace",
        }
    }
}

/// One typed part of an item's instructions. Never a secret's value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionBlock {
    /// Prose; inline `code` allowed.
    Text { text: String },
    /// One shell command (may be several lines); `host` and `dir` are optional.
    Command {
        run: String,
        host: String,
        dir: String,
    },
    /// A change to one file (full path, `~/` allowed).
    Edit {
        file: String,
        content: String,
        action: EditAction,
    },
    /// Any other text the owner copies somewhere (a bundle id, a TOML table, a URL).
    Content { label: String, text: String },
}

impl ActionBlock {
    /// `text`, `command`, `edit` or `content`.
    pub fn kind(&self) -> &'static str {
        match self {
            ActionBlock::Text { .. } => "text",
            ActionBlock::Command { .. } => "command",
            ActionBlock::Edit { .. } => "edit",
            ActionBlock::Content { .. } => "content",
        }
    }

    /// The block as the flat key/value pairs of the wire (`kind` first); empty keys are left out.
    pub fn pairs(&self) -> Vec<(&'static str, String)> {
        let mut v = vec![("kind", self.kind().to_string())];
        let mut add = |k: &'static str, x: &str| {
            if !x.is_empty() {
                v.push((k, x.to_string()));
            }
        };
        match self {
            ActionBlock::Text { text } => add("text", text),
            ActionBlock::Command { run, host, dir } => {
                add("run", run);
                add("host", host);
                add("dir", dir);
            }
            ActionBlock::Edit {
                file,
                content,
                action,
            } => {
                add("file", file);
                add("content", content);
                add("action", action.text());
            }
            ActionBlock::Content { label, text } => {
                add("label", label);
                add("text", text);
            }
        }
        v
    }

    /// The inverse of [`ActionBlock::pairs`]. `None` for an unknown kind or a missing field.
    pub fn from_pairs(get: &dyn Fn(&str) -> String) -> Option<ActionBlock> {
        Some(match get("kind").as_str() {
            "text" => ActionBlock::Text { text: get("text") },
            "command" => ActionBlock::Command {
                run: get("run"),
                host: get("host"),
                dir: get("dir"),
            },
            "edit" => ActionBlock::Edit {
                file: get("file"),
                content: get("content"),
                action: EditAction::parse(&get("action"))?,
            },
            "content" => ActionBlock::Content {
                label: get("label"),
                text: get("text"),
            },
            _ => return None,
        })
    }
}

impl ActionItem {
    /// The blocks a client shows: the item's own, or for an item filed without any, derived from
    /// `how` ([`derive_blocks`]). Nothing is written back to the log.
    pub fn view_blocks(&self) -> Vec<ActionBlock> {
        if self.blocks.is_empty() {
            derive_blocks(&self.how)
        } else {
            self.blocks.clone()
        }
    }
}

/// Blocks from prose: a fenced block whose info string is `sh`, `bash`, `shell`, `zsh` or
/// `console` becomes a `command`, any other fenced block a `content` (labelled by its info
/// string), and everything else `text`. File edits are never guessed.
pub fn derive_blocks(how: &str) -> Vec<ActionBlock> {
    let mut out = vec![];
    let mut prose: Vec<&str> = vec![];
    // (info, lines) while inside a fence.
    let mut fence: Option<(String, Vec<&str>)> = None;
    let flush = |prose: &mut Vec<&str>, out: &mut Vec<ActionBlock>| {
        let t = prose.join("\n");
        let t = t.trim();
        if !t.is_empty() {
            out.push(ActionBlock::Text {
                text: t.to_string(),
            });
        }
        prose.clear();
    };
    for line in how.lines() {
        let trimmed = line.trim_start();
        match &mut fence {
            None => {
                if let Some(info) = trimmed.strip_prefix("```") {
                    flush(&mut prose, &mut out);
                    fence = Some((info.trim().to_string(), vec![]));
                } else {
                    prose.push(line);
                }
            }
            Some((info, lines)) => {
                if trimmed.starts_with("```") {
                    let body = lines.join("\n");
                    let lang = info.split_whitespace().next().unwrap_or("").to_lowercase();
                    out.push(
                        if ["sh", "bash", "shell", "zsh", "console"].contains(&lang.as_str()) {
                            ActionBlock::Command {
                                run: body,
                                host: String::new(),
                                dir: String::new(),
                            }
                        } else {
                            ActionBlock::Content {
                                label: lang,
                                text: body,
                            }
                        },
                    );
                    fence = None;
                } else {
                    lines.push(line);
                }
            }
        }
    }
    // An unclosed fence is prose after all.
    let opener;
    if let Some((info, lines)) = fence {
        opener = format!("```{info}");
        prose.push(&opener);
        prose.extend(lines);
    }
    flush(&mut prose, &mut out);
    out
}

/// A parsed JSON value: strings, arrays and objects only, which is all a block list uses.
enum J {
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

fn jstr(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn jparse(b: &[char], i: &mut usize) -> Option<J> {
    let ws = |i: &mut usize| {
        while b.get(*i).is_some_and(|c| c.is_whitespace()) {
            *i += 1;
        }
    };
    ws(i);
    match *b.get(*i)? {
        '"' => {
            *i += 1;
            let mut s = String::new();
            loop {
                let c = *b.get(*i)?;
                *i += 1;
                match c {
                    '"' => return Some(J::Str(s)),
                    '\\' => {
                        let e = *b.get(*i)?;
                        *i += 1;
                        match e {
                            'n' => s.push('\n'),
                            't' => s.push('\t'),
                            'r' => s.push('\r'),
                            'u' => {
                                let h: String = b.get(*i..*i + 4)?.iter().collect();
                                *i += 4;
                                s.push(char::from_u32(u32::from_str_radix(&h, 16).ok()?)?);
                            }
                            c => s.push(c),
                        }
                    }
                    c => s.push(c),
                }
            }
        }
        '[' => {
            *i += 1;
            let mut v = vec![];
            loop {
                ws(i);
                if *b.get(*i)? == ']' {
                    *i += 1;
                    return Some(J::Arr(v));
                }
                v.push(jparse(b, i)?);
                ws(i);
                if *b.get(*i)? == ',' {
                    *i += 1;
                }
            }
        }
        '{' => {
            *i += 1;
            let mut v = vec![];
            loop {
                ws(i);
                if *b.get(*i)? == '}' {
                    *i += 1;
                    return Some(J::Obj(v));
                }
                let J::Str(k) = jparse(b, i)? else {
                    return None;
                };
                ws(i);
                if *b.get(*i)? != ':' {
                    return None;
                }
                *i += 1;
                v.push((k, jparse(b, i)?));
                ws(i);
                if *b.get(*i)? == ',' {
                    *i += 1;
                }
            }
        }
        _ => None,
    }
}

fn jblocks(j: &J) -> Option<Vec<ActionBlock>> {
    let J::Arr(l) = j else { return None };
    l.iter()
        .map(|x| {
            let J::Obj(o) = x else { return None };
            ActionBlock::from_pairs(&|k| {
                o.iter()
                    .find_map(|(n, v)| match v {
                        J::Str(s) if n == k => Some(s.clone()),
                        _ => None,
                    })
                    .unwrap_or_default()
            })
        })
        .collect()
}

fn jparse_all(text: &str) -> Option<J> {
    let b: Vec<char> = text.chars().collect();
    let mut i = 0;
    let j = jparse(&b, &mut i)?;
    b[i..].iter().all(|c| c.is_whitespace()).then_some(j)
}

/// A block list as a JSON array of flat string objects (the log's form of `blocks`).
pub fn blocks_to_json(blocks: &[ActionBlock]) -> String {
    let mut o = String::from("[");
    for (n, b) in blocks.iter().enumerate() {
        if n > 0 {
            o.push(',');
        }
        o.push('{');
        for (m, (k, v)) in b.pairs().iter().enumerate() {
            if m > 0 {
                o.push(',');
            }
            jstr(k, &mut o);
            o.push(':');
            jstr(v, &mut o);
        }
        o.push('}');
    }
    o.push(']');
    o
}

/// The inverse of [`blocks_to_json`].
pub fn blocks_from_json(text: &str) -> Option<Vec<ActionBlock>> {
    jblocks(&jparse_all(text)?)
}

/// The blocks of every item as one JSON array of block arrays, for the log; empty when no item
/// has any, so a filing without blocks writes the same line as before.
pub fn items_blocks_json(items: &[ActionItem]) -> String {
    if items.iter().all(|i| i.blocks.is_empty()) {
        return String::new();
    }
    let parts: Vec<String> = items.iter().map(|i| blocks_to_json(&i.blocks)).collect();
    format!("[{}]", parts.join(","))
}

/// Put the blocks of [`items_blocks_json`] back on `items`. `None` when `text` is malformed or
/// does not match the items; empty `text` (a line from before blocks) leaves them empty.
pub fn items_set_blocks(items: &mut [ActionItem], text: &str) -> Option<()> {
    if text.is_empty() {
        return Some(());
    }
    let J::Arr(per) = jparse_all(text)? else {
        return None;
    };
    if per.len() != items.len() {
        return None;
    }
    for (i, j) in items.iter_mut().zip(&per) {
        i.blocks = jblocks(j)?;
    }
    Some(())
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

/// The command that takes the tick of `name` back (#2328).
pub fn untick_command(task: &str, name: &str) -> String {
    tick_command(task, name).replacen("task tick", "task untick", 1)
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
        "Run `mason task tick {id} <NAME>` once you have done an item, or press its Done button on the task page in a monitor that shows \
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
        if !clean(&i.how).is_empty() {
            b.push_str(&format!("   - How: {}\n", indent(&i.how)));
        }
        for blk in &i.blocks {
            b.push_str(&render_block(blk));
        }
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
    }
    b
}

/// A fenced Markdown block indented under a list item; the fence is longer than any run of
/// backticks inside.
fn fenced(label: &str, text: &str) -> String {
    let text = clean(text);
    let mut n = 3;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        n = n.max(run + 1);
    }
    let f = "`".repeat(n);
    let mut o = format!("   - {label}\n\n");
    o.push_str(&format!("     {f}\n"));
    for l in text.lines() {
        o.push_str(&format!("     {l}\n"));
    }
    o.push_str(&format!("     {f}\n"));
    o
}

/// One block as Markdown under its item: prose as is, commands and content as fenced code, an
/// edit as "Edit `<file>` (add|replace):" and a fence.
fn render_block(b: &ActionBlock) -> String {
    match b {
        ActionBlock::Text { text } => {
            format!("   - {}\n", clean(text).replace('\n', "\n     "))
        }
        ActionBlock::Command { run, host, dir } => {
            let mut l = String::from("Run");
            if !clean(host).is_empty() {
                l.push_str(&format!(" on {}", clean(host)));
            }
            if !clean(dir).is_empty() {
                l.push_str(&format!(" in `{}`", clean(dir)));
            }
            l.push(':');
            fenced(&l, run)
        }
        ActionBlock::Edit {
            file,
            content,
            action,
        } => fenced(
            &format!("Edit `{}` ({}):", clean(file), action.text()),
            content,
        ),
        ActionBlock::Content { label, text } => {
            let l = clean(label);
            fenced(
                &if l.is_empty() {
                    "Copy:".into()
                } else {
                    format!("{l}:")
                },
                text,
            )
        }
    }
}

/// The filer's summary out of an owner-action body: everything before MASON's generated
/// "Mark each item done" section. A body without that section (written before #2249) is
/// returned whole.
pub fn summary_of_body(body: &str) -> String {
    match body.find("\n## Mark each item done") {
        Some(i) => body[..i].trim().to_string(),
        None => body.trim().to_string(),
    }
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
                blocks: vec![],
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
            blocks: vec![],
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
            blocks: vec![],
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
        // No per-item tick line: the checklist has Done, `mason task show` the command.
        assert!(!body.contains("Done:"), "{body}");
        assert!(!body.contains("tick 42 APPLE_TEAM_ID"), "{body}");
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

    fn block_item() -> ActionItem {
        ActionItem {
            name: "Cfg".into(),
            scope: ActionScope::Manual,
            how: String::new(),
            encode: String::new(),
            verify: String::new(),
            blocks: vec![
                ActionBlock::Text {
                    text: "Edit it, with `code`.".into(),
                },
                ActionBlock::Command {
                    run: "mason project reload\nmason status".into(),
                    host: "this Mac".into(),
                    dir: "~/git".into(),
                },
                ActionBlock::Edit {
                    file: "~/.config/mason/daemon.toml".into(),
                    content: "[notify]\nsay = true".into(),
                    action: EditAction::Add,
                },
                ActionBlock::Content {
                    label: "Bundle id".into(),
                    text: "com.example.app".into(),
                },
            ],
        }
    }

    #[test]
    fn blocks_survive_the_log_form_and_an_item_without_any_writes_nothing() {
        let mut items = vec![block_item(), it("Plain", ActionScope::Repo)];
        let json = items_blocks_json(&items);
        let mut back = items_from_fields(&items_to_fields(&items)).unwrap();
        assert!(back.iter().all(|i| i.blocks.is_empty()));
        items_set_blocks(&mut back, &json).unwrap();
        assert_eq!(back, items);
        items[0].blocks.push(ActionBlock::Text {
            text: "quote \" backslash \\ tab \t é".into(),
        });
        let json = items_blocks_json(&items);
        let mut back = items_from_fields(&items_to_fields(&items)).unwrap();
        items_set_blocks(&mut back, &json).unwrap();
        assert_eq!(back, items);
        assert_eq!(items_blocks_json(&items[1..]), "");
        assert!(items_set_blocks(&mut back, "[[]]").is_none());
        assert!(items_set_blocks(&mut back, "nope").is_none());
        let one = block_item().blocks;
        assert_eq!(blocks_from_json(&blocks_to_json(&one)).unwrap(), one);
    }

    #[test]
    fn how_is_derived_into_blocks_from_its_fences() {
        let how = "Run this:\n```bash\nls -l\nwhoami\n```\nthen done.";
        assert_eq!(
            derive_blocks(how),
            vec![
                ActionBlock::Text {
                    text: "Run this:".into()
                },
                ActionBlock::Command {
                    run: "ls -l\nwhoami".into(),
                    host: String::new(),
                    dir: String::new()
                },
                ActionBlock::Text {
                    text: "then done.".into()
                },
            ]
        );
        assert_eq!(
            derive_blocks("```toml\n[a]\nb = 1\n```"),
            vec![ActionBlock::Content {
                label: "toml".into(),
                text: "[a]\nb = 1".into()
            }]
        );
        for lang in ["sh", "shell", "zsh", "console"] {
            assert!(matches!(
                derive_blocks(&format!("```{lang}\nx\n```"))[0],
                ActionBlock::Command { .. }
            ));
        }
        assert_eq!(
            derive_blocks("just words\nmore words"),
            vec![ActionBlock::Text {
                text: "just words\nmore words".into()
            }]
        );
        // An unclosed fence stays prose.
        assert!(derive_blocks("a\n```sh\nls")
            .iter()
            .all(|b| matches!(b, ActionBlock::Text { .. })));
        // An item's own blocks win; an old item shows the derived ones.
        let mut i = it("X", ActionScope::Repo);
        assert_eq!(i.view_blocks(), derive_blocks(&i.how));
        i.blocks = block_item().blocks;
        assert_eq!(i.view_blocks(), i.blocks);
    }

    #[test]
    fn the_body_renders_blocks_as_markdown_and_never_a_done_line() {
        let body = render_body("s", &[block_item()], true);
        assert!(!body.contains("Done:"), "{body}");
        assert!(
            body.contains("Edit `~/.config/mason/daemon.toml` (add):"),
            "{body}"
        );
        assert!(
            body.contains("     [notify]\n     say = true\n     ```"),
            "{body}"
        );
        assert!(body.contains("Run on this Mac in `~/git`:"), "{body}");
        assert!(
            body.contains("     mason project reload\n     mason status"),
            "{body}"
        );
        assert!(body.contains("Edit it, with `code`."), "{body}");
        assert!(body.contains("Bundle id:"), "{body}");
        assert!(!body.contains("How:"), "{body}");
    }

    #[test]
    fn the_summary_is_the_body_before_the_generated_sections() {
        let body = render_body("Unlocks the release.", &[block_item()], false);
        assert_eq!(summary_of_body(&body), "Unlocks the release.");
        assert_eq!(summary_of_body("old body"), "old body");
    }
}
