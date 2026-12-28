// SPDX-License-Identifier: GPL-3.0-or-later

//! The decision card (Part 10). In past records the median question ran 3,440
//! characters with the decisive line a fortieth of that, and over a third of
//! all question text was pasted logs. So `ask` takes only this shape:
//!
//! ```text
//! Ask:      one sentence, at most 200 characters
//! Why you:  why the ticket, repo and notes cannot settle it
//! Options:  2 to 4 complete answers, exactly one recommended
//! Evidence: at most 10 lines, plus links to stored logs
//! ```
//!
//! A card that does not fit is rewritten (by a cheap rewriter if one is
//! configured), and if that fails too, by a deterministic fallback, so no
//! question is ever lost. Answers are tied to [`hash`] of the card.

use serde_json::{json, Value};

pub const ASK_MAX: usize = 200;
pub const WHY_MAX: usize = 400;
pub const OPTION_MAX: usize = 160;
pub const EVIDENCE_LINES: usize = 10;
pub const EVIDENCE_LINE_MAX: usize = 300;

/// The most steps one option may carry.
pub const STEPS_MAX: usize = 8;
/// The longest `run` of a step, shown verbatim.
pub const STEP_RUN_MAX: usize = 2000;
/// The longest `why` or `expect` of a step.
pub const STEP_TEXT_MAX: usize = 300;
/// The longest `host` or `dir` of a step.
pub const STEP_WHERE_MAX: usize = 200;
/// The most blocks one owner-action item may carry (#2327).
pub const BLOCKS_MAX: usize = 12;
/// The longest `text`, edit `content` or content `text` of an owner-action block.
pub const BLOCK_TEXT_MAX: usize = 4000;

/// Problems with the `blocks` of one owner-action item (or of a `revise_item` call), appended to
/// `p`, each naming `who` and the block's number. Kinds: `text {text}`, `command {run, host,
/// dir}`, `edit {file, content, action: add|replace}`, `content {label, text}`. A `value` key is
/// refused: a block never carries a secret's value.
pub fn check_blocks(v: &serde_json::Value, who: &str, p: &mut Vec<String>) {
    use serde_json::Value;
    let Some(l) = v.as_array() else {
        p.push(format!("{who}: `blocks` is a list of blocks"));
        return;
    };
    if l.len() > BLOCKS_MAX {
        p.push(format!(
            "{who}: at most {BLOCKS_MAX} blocks, not {}",
            l.len()
        ));
    }
    for (n, b) in l.iter().enumerate() {
        let at = format!("{who}, block {}", n + 1);
        let Some(o) = b.as_object() else {
            p.push(format!("{at}: not an object"));
            continue;
        };
        let kind = o.get("kind").and_then(Value::as_str).unwrap_or("");
        let (allowed, required): (&[&str], &[&str]) = match kind {
            "text" => (&["kind", "text"], &["text"]),
            "command" => (&["kind", "run", "host", "dir"], &["run"]),
            "edit" => (
                &["kind", "file", "content", "action"],
                &["file", "content", "action"],
            ),
            "content" => (&["kind", "label", "text"], &["text"]),
            _ => {
                p.push(format!(
                    "{at}: `kind` is `text`, `command`, `edit` or `content`, not {kind:?}"
                ));
                continue;
            }
        };
        for k in o.keys() {
            if k == "value" {
                p.push(format!(
                    "{at}: `value` is not allowed (a block never carries a secret's value)"
                ));
            } else if !allowed.contains(&k.as_str()) {
                p.push(format!("{at}: `{k}` is not a field of a {kind} block"));
            }
        }
        for k in required {
            if o.get(*k)
                .and_then(Value::as_str)
                .is_none_or(|t| t.trim().is_empty())
            {
                p.push(format!("{at}: a {kind} block needs `{k}`"));
            }
        }
        for (k, max) in [
            ("run", STEP_RUN_MAX),
            ("host", STEP_WHERE_MAX),
            ("dir", STEP_WHERE_MAX),
            ("file", STEP_WHERE_MAX),
            ("label", STEP_WHERE_MAX),
            ("text", BLOCK_TEXT_MAX),
            ("content", BLOCK_TEXT_MAX),
        ] {
            match o.get(k) {
                None => {}
                Some(Value::String(t)) if t.chars().count() <= max => {}
                Some(_) => p.push(format!("{at}: `{k}` is a text of at most {max} characters")),
            }
        }
        if let Some(a) = o.get("action").and_then(Value::as_str) {
            if !["add", "replace"].contains(&a) {
                p.push(format!("{at}: `action` is `add` or `replace`, not {a:?}"));
            }
        }
    }
}

/// Hosts that need no registration: the coordinator, and whichever machine is handy.
pub const STEP_HOSTS: [&str; 2] = ["coordinator", "any"];

/// The longest `url` or `check` of a step.
pub const STEP_REF_MAX: usize = 500;
/// The kinds of `check` a step may name (task 2115). Each is read-only and run by the daemon.
pub const CHECK_KINDS: [&str; 5] = ["file", "env", "host_token", "tool", "remote"];

/// One thing an option needs the owner to do on one of MASON's machines. MASON never runs it:
/// the owner does, and reports what happened.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnerStep {
    /// `coordinator`, `any`, or a registered node's name.
    pub host: String,
    /// The directory to run it in; empty: anywhere.
    pub dir: String,
    /// The command text, shown verbatim.
    pub run: String,
    /// Why this step is needed.
    pub why: String,
    /// What the owner should see when it worked; empty: nothing in particular.
    pub expect: String,
    /// A page to open (task 2115); `run` may then be empty.
    pub url: String,
    /// What the daemon verifies when the owner ticks the step done, from a closed list of
    /// read-only checks (`file:<path>`, `env:<NAME>`, `host_token:...`, `tool:...`,
    /// `remote:<url>`); empty: nothing to check.
    pub check: String,
}

impl OwnerStep {
    pub fn to_json(&self) -> Value {
        let mut v = json!({"host": self.host, "run": self.run, "why": self.why});
        if !self.url.is_empty() {
            v["url"] = json!(self.url);
        }
        if !self.check.is_empty() {
            v["check"] = json!(self.check);
        }
        if !self.dir.is_empty() {
            v["dir"] = json!(self.dir);
        }
        if !self.expect.is_empty() {
            v["expect"] = json!(self.expect);
        }
        v
    }

    pub fn from_json(v: &Value) -> Option<OwnerStep> {
        let s = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Some(OwnerStep {
            host: v.get("host")?.as_str()?.to_string(),
            dir: s("dir"),
            run: s("run"),
            why: s("why"),
            expect: s("expect"),
            url: s("url"),
            check: s("check"),
        })
    }
}

/// Read and check an `owner_steps` array. `at` names it in the problems ("options[1].owner_steps").
/// Absent or null is no steps. A step with `run` empty or absent (and no `url`) is work by hand,
/// whose `why` says what to do and `expect` how to tell it is done; a `run` that is not shell is
/// refused (see [`prose_run`]).
pub fn parse_steps(v: Option<&Value>, at: &str, p: &mut Vec<String>) -> Vec<OwnerStep> {
    let list = match v {
        None | Some(Value::Null) => return vec![],
        Some(Value::Array(l)) => l,
        Some(_) => {
            p.push(format!("{at}: must be a list of steps"));
            return vec![];
        }
    };
    if list.len() > STEPS_MAX {
        p.push(format!(
            "{at}: {} steps, the limit is {STEPS_MAX}",
            list.len()
        ));
    }
    let mut out = vec![];
    for (i, x) in list.iter().enumerate() {
        let at = format!("{at}[{i}]");
        if !x.is_object() {
            p.push(format!(
                "{at}: must be an object {{host, dir?, run, why, expect?}}"
            ));
            continue;
        }
        let field = |key: &str, max: usize, required: bool, p: &mut Vec<String>| -> String {
            match x.get(key) {
                None | Some(Value::Null) if !required => String::new(),
                None | Some(Value::Null) => {
                    p.push(format!("{at}.{key}: required"));
                    String::new()
                }
                Some(Value::String(s)) if s.trim().is_empty() => {
                    if required {
                        p.push(format!("{at}.{key}: must not be empty"));
                    }
                    String::new()
                }
                Some(Value::String(s)) if s.chars().count() > max => {
                    p.push(format!(
                        "{at}.{key}: {} characters, the limit is {max}",
                        s.chars().count()
                    ));
                    s.clone()
                }
                // `run` is shown verbatim; the rest is a line of prose.
                Some(Value::String(s)) if key == "run" => s.clone(),
                Some(Value::String(s)) => s.trim().to_string(),
                Some(_) => {
                    p.push(format!("{at}.{key}: must be a string"));
                    String::new()
                }
            }
        };
        // A step that is a page to open needs no command and no host; neither does work by hand.
        let has_url = x
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|u| !u.trim().is_empty());
        let by_hand = !has_url
            && match x.get("run") {
                None | Some(Value::Null) => true,
                Some(Value::String(r)) => r.trim().is_empty(),
                Some(_) => false,
            };
        let host = match field("host", STEP_WHERE_MAX, !has_url && !by_hand, p) {
            h if h.is_empty() && (has_url || by_hand) => "any".to_string(),
            h => h,
        };
        let url = field("url", STEP_REF_MAX, false, p);
        if by_hand
            && x.get("expect")
                .and_then(Value::as_str)
                .is_none_or(|e| e.trim().is_empty())
        {
            p.push(format!(
                "{at}.expect: a step by hand (`run` empty) needs `expect`: add how the owner \
                 tells it is done"
            ));
        }
        if !(url.is_empty() || url.starts_with("https://") || url.starts_with("http://")) {
            p.push(format!("{at}.url: must start with https:// or http://"));
        }
        let check = field("check", STEP_REF_MAX, false, p);
        if !check.is_empty() {
            let kind = check.split(':').next().unwrap_or_default();
            if !CHECK_KINDS.contains(&kind) || check.len() == kind.len() + 1 || !check.contains(':')
            {
                p.push(format!(
                    "{at}.check: one of file:<path>, env:<NAME>, host_token:<provider>:<token_ref>[:scopes], \
                     tool:<machine>:<name>, remote:<url>"
                ));
            }
        }
        if host.chars().any(char::is_whitespace) {
            p.push(format!(
                "{at}.host: {host:?} must be `coordinator`, `any` or a node's name, with no spaces"
            ));
        }
        let run = field("run", STEP_RUN_MAX, false, p);
        if let Some(word) = prose_run(&run) {
            p.push(not_bash_problem(
                &at,
                &format!("{word:?} starts a sentence, not a command"),
            ));
        }
        out.push(OwnerStep {
            host,
            dir: field("dir", STEP_WHERE_MAX, false, p),
            run,
            why: field("why", STEP_TEXT_MAX, true, p),
            expect: field("expect", STEP_TEXT_MAX, false, p),
            url,
            check,
        });
    }
    out
}

/// The problem with a `run` that is not shell, for the step at `at`.
pub fn not_bash_problem(at: &str, why: &str) -> String {
    format!(
        "{at}.run: is not a bash command ({why}); leave `run` empty and say what to do in `why` \
         and how to tell it is done in `expect`"
    )
}

/// The first shell word of `text` (quotes, `$(…)` and `${…}` kept whole) and what follows it.
fn shell_word(text: &str) -> (&str, &str) {
    let mut quote: Option<char> = None;
    let (mut depth, mut escaped, mut prev) = (0u32, false, ' ');
    for (i, c) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if let Some(q) = quote {
            if c == q {
                quote = None;
            } else if c == '\\' && q == '"' {
                escaped = true;
            }
        } else if c == '\\' {
            escaped = true;
        } else if matches!(c, '\'' | '"' | '`') {
            quote = Some(c);
        } else if matches!(c, '(' | '{') && (depth > 0 || prev == '$') {
            depth += 1;
        } else if matches!(c, ')' | '}') && depth > 0 {
            depth -= 1;
        } else if depth == 0 && (c.is_whitespace() || ";&|<>()".contains(c)) {
            return (&text[..i], &text[i..]);
        }
        prev = c;
    }
    (text, "")
}

/// Capitalised words that are real commands. Names are compared case-sensitively: the macOS
/// filesystem would find `install` for `Install`, so `command -v` cannot tell.
const CAPITAL_COMMANDS: [&str; 6] = ["R", "Rscript", "Xephyr", "Xnest", "Xorg", "Xvfb"];
/// Lower-case words that open a sentence and are no command.
const PROSE_OPENERS: [&str; 3] = ["ensure", "please", "you"];

/// The word that shows `run` is prose rather than a command, judged from its first command word
/// alone: a capitalised English word, a sentence opener or a list bullet. Whether the text parses
/// is the daemon's to check (`bash -n`). Never consults this machine's commands, so a command
/// only a node has passes.
pub fn prose_run(run: &str) -> Option<String> {
    let mut rest = run.trim_start();
    while rest.starts_with('#') {
        rest = rest.split_once('\n').map_or("", |(_, r)| r).trim_start();
    }
    loop {
        rest = rest.trim_start_matches(['(', '!', ' ', '\t']);
        let (word, after) = shell_word(rest);
        if word.is_empty() {
            return None;
        }
        // `A=b cmd`, `A+=b`, `a[0]=b`.
        let name = word.split(['=', '+', '[']).next().unwrap_or_default();
        let assignment = word.contains('=')
            && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if assignment || word == "{" {
            rest = after.trim_start();
            continue;
        }
        // A function defined here may have any name.
        if after.trim_start().starts_with("()") {
            return None;
        }
        let bullet = matches!(word, "-" | "*" | "•")
            || word
                .strip_suffix(['.', ')'])
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        let bare = word.trim_end_matches([':', ',', '.']);
        let mut chars = bare.chars();
        let capitalised = chars.next().is_some_and(|c| c.is_ascii_uppercase())
            && chars.all(|c| c.is_ascii_lowercase() || c == '\'')
            && !CAPITAL_COMMANDS.contains(&bare);
        let heading = word.ends_with(':') && bare.chars().all(|c| c.is_ascii_uppercase());
        return (bullet || capitalised || heading || PROSE_OPENERS.contains(&bare))
            .then(|| word.to_string());
    }
}

/// The steps whose host is neither `coordinator`, `any` nor one of `nodes`, as problems that name
/// the host. `at` is as for [`parse_steps`].
pub fn unknown_hosts(steps: &[OwnerStep], nodes: &[String], at: &str) -> Vec<String> {
    steps
        .iter()
        .enumerate()
        .filter(|(_, s)| !STEP_HOSTS.contains(&s.host.as_str()) && !nodes.contains(&s.host))
        .map(|(i, s)| {
            format!(
                "{at}[{i}].host: unknown host {:?}; use `coordinator`, `any` or a registered node ({})",
                s.host,
                if nodes.is_empty() {
                    "none are registered".to_string()
                } else {
                    nodes.join(", ")
                }
            )
        })
        .collect()
}

/// The steps on a registered node that lack `dir` (when there is a command) or `expect`, as problems. A node's shell has
/// no checkout to start in, and the owner must know what to look for and report.
pub fn node_step_gaps(steps: &[OwnerStep], nodes: &[String], at: &str) -> Vec<String> {
    let mut out = vec![];
    for (i, s) in steps.iter().enumerate() {
        if STEP_HOSTS.contains(&s.host.as_str()) || !nodes.contains(&s.host) {
            continue;
        }
        if s.dir.trim().is_empty() && !s.run.trim().is_empty() {
            out.push(format!(
                "{at}[{i}].dir: required for a step on node {:?}: the directory to run it in \
                 (write the step for a fresh login shell there: clone or fetch, cd, setup)",
                s.host
            ));
        }
        if s.expect.trim().is_empty() {
            out.push(format!(
                "{at}[{i}].expect: required for a step on node {:?}: what success looks like, \
                 and what to paste back if it differs",
                s.host
            ));
        }
    }
    out
}

/// What the card-time step check knows about the coordinator Mac.
pub struct StepEnv<'a> {
    /// `[nodes] coordinator_only`: this Mac builds and runs nothing.
    pub coordinator_only: bool,
    /// The project's checkout on the coordinator, when it has one.
    pub checkout: Option<&'a str>,
    /// Does this directory exist on the coordinator?
    pub dir_exists: &'a dyn Fn(&str) -> bool,
}

/// The commands of a `run`, split at `&&`, `||`, `;`, `|` and newlines, each as its words.
fn command_words(run: &str) -> Vec<Vec<&str>> {
    run.split(['\n', ';', '&', '|'])
        .map(|c| c.split_whitespace().collect::<Vec<_>>())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Does `run` create `dir` itself (`git worktree add`, `git clone`, `mkdir`)?
fn run_creates_dir(run: &str, dir: &str) -> bool {
    let norm = |p: &str| p.trim_end_matches('/').to_string();
    let d = norm(dir);
    command_words(run).iter().any(|w| {
        let creates = matches!(
            w.as_slice(),
            ["git", "worktree", "add", ..] | ["git", "clone", ..] | ["mkdir", ..]
        ) || (w.len() > 3
            && w[0] == "git"
            && w[1] == "-C"
            && matches!(w[3..], ["worktree", "add", ..] | ["clone", ..]));
        creates
            && w.iter()
                .skip(1)
                .any(|t| norm(t.trim_matches(['"', '\''])) == d)
    })
}

/// Does `run` start a build or a `mason run` (what a coordinator-only Mac refuses)?
fn run_builds(run: &str) -> bool {
    command_words(run).iter().any(|w| {
        let w: Vec<&str> = w
            .iter()
            .copied()
            .skip_while(|t| t.contains('=') && !t.starts_with('-'))
            .collect();
        matches!(
            w.as_slice(),
            ["mason", "run", ..]
                | ["cargo", "build" | "test", ..]
                | ["swift", "build" | "test", ..]
                | ["xcodebuild", ..]
        )
    })
}

/// Problems with steps that cannot run as written on this Mac: a `dir` the step itself creates,
/// a `dir` missing on the coordinator, and builds or `mason run` on a coordinator-only Mac.
pub fn step_env_gaps(steps: &[OwnerStep], env: &StepEnv, at: &str) -> Vec<String> {
    let mut out = vec![];
    let checkout = env.checkout.map_or(String::new(), |c| {
        format!(" (the project's checkout on the coordinator is {c})")
    });
    for (i, s) in steps.iter().enumerate() {
        let dir = s.dir.trim();
        let created_before = |d: &str| steps[..i].iter().any(|e| run_creates_dir(&e.run, d));
        if !dir.is_empty() && run_creates_dir(&s.run, dir) {
            out.push(format!(
                "{at}[{i}].dir: {dir:?} is created by this step's own `run`, so it does not exist when the step starts; run it from the project's checkout or a directory an earlier step created{checkout}, and `cd`/`git -C` there for repository commands"
            ));
        } else if (s.host == "coordinator" || s.host == "any")
            && dir.starts_with('/')
            && !created_before(dir)
            && !(env.dir_exists)(dir)
        {
            out.push(format!(
                "{at}[{i}].dir: {dir:?} does not exist on the coordinator; use the project's checkout or a directory an earlier step created{checkout}"
            ));
        }
        if env.coordinator_only
            && (s.host == "coordinator" || s.host == "any")
            && run_builds(&s.run)
        {
            out.push(format!(
                "{at}[{i}].run: this Mac only coordinates and refuses `mason run` and builds; name a node as the step's host"
            ));
        }
    }
    out
}

/// What a step by hand made from a bad `run` says when the agent gave no `expect`.
const NO_EXPECT: &str = "Say in the chat what you did";
/// What a step says when the agent gave no `why`.
const NO_WHY: &str = "(the agent gave no reason)";

impl OwnerStep {
    /// Turn a `run` that is not shell into work by hand: its text moves to `why`, so the owner
    /// never sees prose in a code box.
    pub fn make_by_hand(&mut self) {
        let text = self.run.split_whitespace().collect::<Vec<_>>().join(" ");
        let why = if self.why.is_empty() || self.why == NO_WHY {
            text
        } else {
            format!("{text} ({})", self.why)
        };
        self.why = truncate(&why, STEP_TEXT_MAX);
        self.run = String::new();
        if self.expect.is_empty() {
            self.expect = NO_EXPECT.into();
        }
    }
}

impl Card {
    /// Make every step whose `run` fails `check` work by hand (see [`OwnerStep::make_by_hand`]).
    pub fn steps_by_hand_where(&mut self, check: &dyn Fn(&str) -> Option<String>) {
        for s in self.options.iter_mut().flat_map(|o| &mut o.owner_steps) {
            if !s.run.is_empty() && check(&s.run).is_some() {
                s.make_by_hand();
            }
        }
    }
}

/// Steps from whatever the agent gave, for the fallback: what can be kept is kept, cut to the
/// limits, so the card that results is itself valid.
fn lenient_steps(v: Option<&Value>) -> Vec<OwnerStep> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|x| {
            let s = |k: &str| x.get(k).and_then(Value::as_str).unwrap_or("").trim();
            let run = x.get("run").and_then(Value::as_str).unwrap_or("");
            let run = if run.trim().is_empty() { "" } else { run };
            let url = s("url");
            let url = if url.starts_with("https://") || url.starts_with("http://") {
                truncate(url, STEP_REF_MAX)
            } else {
                String::new()
            };
            // Nothing to do, open or read: not a step.
            if run.is_empty() && url.is_empty() && s("why").is_empty() {
                return None;
            }
            let host: String = s("host").split_whitespace().collect();
            let mut step = OwnerStep {
                host: if host.is_empty() {
                    "any".into()
                } else {
                    host.chars().take(STEP_WHERE_MAX).collect()
                },
                dir: s("dir").chars().take(STEP_WHERE_MAX).collect(),
                run: run.chars().take(STEP_RUN_MAX).collect(),
                why: if s("why").is_empty() {
                    NO_WHY.into()
                } else {
                    truncate(s("why"), STEP_TEXT_MAX)
                },
                expect: truncate(s("expect"), STEP_TEXT_MAX),
                url,
                ..Default::default()
            };
            if prose_run(&step.run).is_some() {
                step.make_by_hand();
            } else if step.run.is_empty() && step.url.is_empty() && step.expect.is_empty() {
                step.expect = NO_EXPECT.into();
            }
            Some(step)
        })
        .take(STEPS_MAX)
        .collect()
}

/// Who acts when an option is picked (task 2511).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Who {
    /// MASON does it all.
    #[default]
    Mason,
    /// The owner does work by hand, then MASON moves the task.
    Owner,
    /// The owner does work by hand and MASON also acts at once.
    Both,
}

impl Who {
    pub fn name(self) -> &'static str {
        match self {
            Who::Mason => "mason",
            Who::Owner => "owner",
            Who::Both => "both",
        }
    }

    pub fn from_name(s: &str) -> Option<Who> {
        match s {
            "mason" => Some(Who::Mason),
            "owner" => Some(Who::Owner),
            "both" => Some(Who::Both),
            _ => None,
        }
    }

    /// Whether the owner has work to do.
    pub fn owner_acts(self) -> bool {
        self != Who::Mason
    }
}

/// Who acts for an option with these steps and these action names. Owner work is `owner_steps`
/// or an `open_session`; with an action MASON takes at once (a ticket, a wait, a repair) it is
/// `Both`, else `Owner`.
pub fn option_who(has_steps: bool, actions: &[String]) -> Who {
    let owner_work = has_steps || actions.iter().any(|a| a == "open_session");
    if !owner_work {
        return Who::Mason;
    }
    const AT_ONCE: [&str; 10] = [
        "fix",
        "rebuild_release",
        "rerun_ci",
        "dismiss",
        "file_task",
        "land_now",
        "wait_for",
        "repair",
        "unblock",
        "release_holder",
    ];
    if actions.iter().any(|a| AT_ONCE.contains(&a.as_str())) {
        Who::Both
    } else {
        Who::Owner
    }
}

/// The problem with a label that does not say who acts, if any.
pub fn who_label_problem(label: &str, who: Who) -> Option<String> {
    let you = label.trim_start().starts_with("You ");
    if who.owner_acts() && !you {
        Some(format!(
            "label {label:?}: an option the owner acts on (owner_steps or open_session) must start with \"You \", for example \"You run the measurement; then MASON retries\""
        ))
    } else if !who.owner_acts() && label.trim_start().starts_with("You") {
        Some(format!(
            "label {label:?}: an option MASON carries out alone must not start with \"You\""
        ))
    } else {
        None
    }
}

/// One sentence every prompt and tool description carries.
pub const WHO_SENTENCE: &str = "Say who acts: a label that needs the owner starts with \"You \" and has owner_steps (work by hand counts as owner work, not only commands, with `run` empty and `why`/`expect` saying what to do), and also holds a retry, explore, close, cancel or wait_for that MASON applies when the owner presses Done; a label MASON carries out alone never starts with \"You\".";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CardOption {
    pub label: String,
    pub recommended: bool,
    /// What the owner must do on a machine to carry this option out; empty for most options.
    pub owner_steps: Vec<OwnerStep>,
    /// Who acts; set by the daemon, never by the agent.
    pub who: Who,
    /// Tasks that must land before the owner's pick of this option is delivered (task 4302).
    pub wait_for: Vec<u64>,
}

impl CardOption {
    pub fn to_json(&self) -> Value {
        let mut v =
            json!({"label": self.label, "recommended": self.recommended, "who": self.who.name()});
        if !self.owner_steps.is_empty() {
            v["owner_steps"] = json!(self
                .owner_steps
                .iter()
                .map(OwnerStep::to_json)
                .collect::<Vec<_>>());
        }
        if !self.wait_for.is_empty() {
            v["wait_for"] = json!(self.wait_for);
        }
        v
    }
}

/// Where the card on the owner's screen came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Exactly as the agent wrote it.
    Agent,
    /// The agent's card did not fit and a rewriter produced a good one.
    Rewritten,
    /// Nothing else worked; built deterministically from what was given.
    Fallback,
}

impl Origin {
    pub fn name(self) -> &'static str {
        match self {
            Origin::Agent => "agent",
            Origin::Rewritten => "rewritten",
            Origin::Fallback => "fallback",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub ask: String,
    pub why: String,
    pub options: Vec<CardOption>,
    pub evidence: Vec<String>,
    pub links: Vec<String>,
    /// What this question is about, such as a gate's name. A second question
    /// with the same key after an answer is acknowledged, not asked again.
    pub key: String,
    pub origin: Origin,
    /// What was wrong with the agent's card, if it was replaced.
    pub problems: Vec<String>,
    /// The owner may pick any number of options (s297).
    pub multi_select: bool,
}

impl Card {
    /// The canonical JSON form: what is stored, shown and hashed.
    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "ask": self.ask,
            "why": self.why,
            "options": self.options.iter().map(CardOption::to_json).collect::<Vec<_>>(),
            "evidence": self.evidence,
            "links": self.links,
            "key": self.key,
            "origin": self.origin.name(),
            "problems": self.problems,
        });
        if self.multi_select {
            v["multi_select"] = json!(true);
        }
        v
    }

    /// Read a stored card back. `None` for text that is not one (older logs
    /// stored the bare question).
    pub fn from_json(v: &Value) -> Option<Card> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
        let list = |k: &str| -> Vec<String> {
            v.get(k)
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        };
        Some(Card {
            ask: s("ask")?,
            why: s("why").unwrap_or_default(),
            options: v
                .get("options")?
                .as_array()?
                .iter()
                .filter_map(|o| {
                    let owner_steps: Vec<OwnerStep> = o
                        .get("owner_steps")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(OwnerStep::from_json).collect())
                        .unwrap_or_default();
                    // Cards stored before task 2511 have no `who`: steps mean the owner acts.
                    let who = o
                        .get("who")
                        .and_then(Value::as_str)
                        .and_then(Who::from_name)
                        .unwrap_or(if owner_steps.is_empty() {
                            Who::Mason
                        } else {
                            Who::Owner
                        });
                    Some(CardOption {
                        label: o.get("label")?.as_str()?.to_string(),
                        recommended: o.get("recommended").and_then(Value::as_bool) == Some(true),
                        owner_steps,
                        who,
                        wait_for: lenient_wait_for(o.get("wait_for")),
                    })
                })
                .collect(),
            evidence: list("evidence"),
            links: list("links"),
            key: s("key").unwrap_or_default(),
            origin: match s("origin").as_deref() {
                Some("rewritten") => Origin::Rewritten,
                Some("fallback") => Origin::Fallback,
                _ => Origin::Agent,
            },
            problems: list("problems"),
            multi_select: v.get("multi_select").and_then(Value::as_bool) == Some(true),
        })
    }

    pub fn to_text(&self) -> String {
        self.to_json().to_string()
    }

    /// The options a multi-select answer picks: 1-based numbers separated by
    /// commas or spaces, each used once. Returned in the card's order.
    pub fn pick_many(&self, answer: &str) -> Result<Vec<&CardOption>, String> {
        let mut seen: Vec<usize> = vec![];
        for tok in answer.split(|c: char| c == ',' || c.is_whitespace()) {
            if tok.is_empty() {
                continue;
            }
            let n: usize = tok
                .parse()
                .map_err(|_| format!("{tok:?} is not an option number"))?;
            if n == 0 || n > self.options.len() {
                return Err(format!("there is no option {n}"));
            }
            if seen.contains(&n) {
                return Err(format!("option {n} is listed twice"));
            }
            seen.push(n);
        }
        if seen.is_empty() {
            return Err("an answer needs at least one option".into());
        }
        seen.sort_unstable();
        Ok(seen.into_iter().map(|n| &self.options[n - 1]).collect())
    }

    /// The option an answer of `n` (1-based) or a label picks, if any.
    pub fn pick(&self, answer: &str) -> Option<&CardOption> {
        let a = answer.trim();
        if let Ok(n) = a.parse::<usize>() {
            return self.options.get(n.checked_sub(1)?);
        }
        self.options
            .iter()
            .find(|o| o.label.eq_ignore_ascii_case(a))
    }
}

/// A stable identity for a card's text (FNV-1a, 16 hex characters). A late tap
/// on a stale card carries the old hash and is refused.
pub fn hash(text: &str) -> String {
    let h = text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{h:016x}")
}

/// Does the card ask the owner to approve an extension and offer "I have approved it" as an
/// answer? That answer is taken on trust and nothing checks it (task 1496).
fn claims_extension_approval(ask: &str, why: &str, options: &[CardOption]) -> bool {
    let about = format!("{ask} {why}").to_lowercase();
    if !about.contains("extension") || !about.contains("approv") {
        return false;
    }
    options.iter().any(|o| {
        let l = o.label.to_lowercase();
        l.contains("i have approved")
            || l.contains("i've approved")
            || l.contains("i approved")
            || l.contains("already approved")
    })
}

fn sentences(s: &str) -> usize {
    let chars: Vec<char> = s.trim().chars().collect();
    let mut n = 1;
    for i in 0..chars.len().saturating_sub(2) {
        if matches!(chars[i], '.' | '?' | '!')
            && chars[i + 1].is_whitespace()
            && chars[i + 2..].iter().any(|c| c.is_alphanumeric())
        {
            n += 1;
        }
    }
    n
}

fn evidence_lines(v: Option<&Value>, p: &mut Vec<String>) -> Vec<String> {
    let lines: Vec<String> = match v {
        None | Some(Value::Null) => vec![],
        Some(Value::String(s)) => s.lines().map(String::from).collect(),
        Some(Value::Array(a)) => {
            let mut out = vec![];
            for (i, x) in a.iter().enumerate() {
                match x.as_str() {
                    Some(s) => out.extend(s.lines().map(String::from)),
                    None => p.push(format!("evidence[{i}]: must be a string")),
                }
            }
            out
        }
        Some(_) => {
            p.push("evidence: must be text or a list of lines".into());
            vec![]
        }
    };
    if lines.len() > EVIDENCE_LINES {
        p.push(format!(
            "evidence: {} lines, the limit is {EVIDENCE_LINES}; quote the decisive lines and link the rest",
            lines.len()
        ));
    }
    if let Some(l) = lines.iter().find(|l| l.chars().count() > EVIDENCE_LINE_MAX) {
        p.push(format!(
            "evidence: a line is {} characters, the limit is {EVIDENCE_LINE_MAX}",
            l.chars().count()
        ));
    }
    lines
}

/// The most tasks one option may wait for.
pub const WAIT_FOR_MAX: usize = 10;

/// The task numbers of a `wait_for` value, each once; anything else in it is dropped.
fn lenient_wait_for(v: Option<&Value>) -> Vec<u64> {
    let mut out: Vec<u64> = vec![];
    for n in v.and_then(Value::as_array).into_iter().flatten() {
        match n.as_u64() {
            Some(n) if n > 0 && !out.contains(&n) && out.len() < WAIT_FOR_MAX => out.push(n),
            _ => {}
        }
    }
    out
}

/// Does the label say the pick waits for a task to land, such as "Hold this task until #12
/// lands"? "until", an optional "task(s)", one or more `#N`, then "lands" or "has landed".
fn label_says_wait(label: &str) -> bool {
    let l = label.to_lowercase().replace(',', " ");
    let words: Vec<&str> = l.split_whitespace().collect();
    let number = |w: &str| {
        w.strip_prefix('#')
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    };
    words.iter().enumerate().any(|(i, w)| {
        if *w != "until" {
            return false;
        }
        let mut rest = words[i + 1..]
            .iter()
            .skip_while(|w| matches!(**w, "task" | "tasks"))
            .peekable();
        let mut named = false;
        while rest
            .peek()
            .is_some_and(|w| number(w) || (named && matches!(**w, "and" | "&")))
        {
            named = true;
            rest.next();
        }
        let next = match rest.next() {
            Some(&"has" | &"have" | &"is" | &"are") => rest.next(),
            w => w,
        };
        named && next.is_some_and(|w| w.starts_with("land"))
    })
}

/// What refuses an `ask` over its waits (task 4302). Unlike a card that only does not fit, these
/// are never rewritten: a rebuilt card would ask the question without the hold.
pub fn wait_problems(a: &Value) -> Vec<String> {
    let mut p = vec![];
    let multi = a.get("multi_select").and_then(Value::as_bool) == Some(true);
    let options = a.get("options").and_then(Value::as_array);
    for (i, o) in options.into_iter().flatten().enumerate() {
        let given = o.get("wait_for").filter(|v| !v.is_null());
        if let Some(v) = given {
            let ok = v.as_array().is_some_and(|l| {
                l.len() <= WAIT_FOR_MAX && l.iter().all(|n| n.as_u64().is_some_and(|n| n > 0))
            });
            if !ok {
                p.push(format!(
                    "options[{i}].wait_for: a list of at most {WAIT_FOR_MAX} task numbers"
                ));
            } else if multi && v.as_array().is_some_and(|l| !l.is_empty()) {
                p.push(format!(
                    "options[{i}].wait_for: not on a multi_select card; ask for one option"
                ));
            }
        }
        let label = o.get("label").and_then(Value::as_str).unwrap_or_default();
        if lenient_wait_for(given).is_empty() && label_says_wait(label) {
            p.push(format!(
                "options[{i}].label: {label:?} says to wait for a task, so set `wait_for` on the option to the task numbers (for example [12]); MASON then holds this task until they land, and without it the owner's pick restarts you at once"
            ));
        }
    }
    p
}

/// Every task any option of an `ask` waits for, each once.
pub fn named_waits(a: &Value) -> Vec<u64> {
    let mut out: Vec<u64> = vec![];
    let options = a.get("options").and_then(Value::as_array);
    for o in options.into_iter().flatten() {
        for n in lenient_wait_for(o.get("wait_for")) {
            if !out.contains(&n) {
                out.push(n);
            }
        }
    }
    out
}

/// The options' waits, sorted, for telling whether a rewrite kept them.
pub fn waits_of(card: &Card) -> Vec<Vec<u64>> {
    let mut out: Vec<Vec<u64>> = card
        .options
        .iter()
        .filter(|o| !o.wait_for.is_empty())
        .map(|o| o.wait_for.clone())
        .collect();
    out.sort();
    out
}

/// Read and check a card exactly as the agent wrote it. `Err` lists every
/// way it does not fit.
pub fn parse(a: &Value) -> Result<Card, Vec<String>> {
    let mut p = vec![];
    if !a.is_object() {
        return Err(vec!["arguments must be a JSON object".into()]);
    }
    let text = |key: &str, max: usize, p: &mut Vec<String>| -> String {
        match a.get(key) {
            None => {
                p.push(format!("{key}: required"));
                String::new()
            }
            Some(Value::String(s)) if s.trim().is_empty() => {
                p.push(format!("{key}: must not be empty"));
                String::new()
            }
            Some(Value::String(s)) if s.chars().count() > max => {
                p.push(format!(
                    "{key}: {} characters, the limit is {max}",
                    s.chars().count()
                ));
                s.clone()
            }
            Some(Value::String(s)) => s.clone(),
            Some(_) => {
                p.push(format!("{key}: must be a string"));
                String::new()
            }
        }
    };
    let ask = text("ask", ASK_MAX, &mut p);
    if ask.contains('\n') {
        p.push("ask: must be one line".into());
    } else if sentences(&ask) > 1 {
        p.push("ask: must be one sentence; put the rest in why or evidence".into());
    }
    let why = text("why", WHY_MAX, &mut p);
    let mut options = vec![];
    match a.get("options").and_then(Value::as_array) {
        Some(o) if (2..=4).contains(&o.len()) => {
            for (i, x) in o.iter().enumerate() {
                let label = x
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim();
                if label.is_empty() {
                    p.push(format!("options[{i}].label: required"));
                } else if label.chars().count() > OPTION_MAX {
                    p.push(format!(
                        "options[{i}].label: longer than {OPTION_MAX} characters"
                    ));
                } else if label.split_whitespace().count() < 2 && label.chars().count() < 12 {
                    p.push(format!(
                        "options[{i}].label: {label:?} is not a complete answer; say what would happen"
                    ));
                }
                let owner_steps = parse_steps(
                    x.get("owner_steps"),
                    &format!("options[{i}].owner_steps"),
                    &mut p,
                );
                let who = option_who(!owner_steps.is_empty(), &[]);
                options.push(CardOption {
                    label: label.to_string(),
                    recommended: x.get("recommended").and_then(Value::as_bool) == Some(true),
                    owner_steps,
                    who,
                    wait_for: lenient_wait_for(x.get("wait_for")),
                });
            }
            let rec = options.iter().filter(|o| o.recommended).count();
            if rec != 1 {
                p.push(format!(
                    "options: exactly one must be recommended (`recommended: true`), found {rec}"
                ));
            }
        }
        Some(o) => p.push(format!("options: need 2 to 4, found {}", o.len())),
        None => p.push("options: required, 2 to 4 complete answers".into()),
    }
    if claims_extension_approval(&ask, &why, &options) {
        p.push(
            "options: an extension is approved by the owner's Approve card or `mason extension approve`, never by an answer saying it was; do not offer \"I have approved it\", and point at the card"
                .into(),
        );
    }
    let evidence = evidence_lines(a.get("evidence"), &mut p);
    let links = match a.get("links") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(l)) => l
            .iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect(),
        Some(_) => {
            p.push("links: must be a list of strings".into());
            vec![]
        }
    };
    let key = a
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if key.chars().count() > 80 {
        p.push("key: longer than 80 characters".into());
    }
    let multi_select = match a.get("multi_select") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            p.push("multi_select: must be true or false".into());
            false
        }
    };
    if p.is_empty() {
        Ok(Card {
            ask,
            why,
            options,
            evidence,
            links,
            key,
            origin: Origin::Agent,
            problems: vec![],
            multi_select,
        })
    } else {
        Err(p)
    }
}

pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// Build a card that always fits, from whatever the agent gave. Nothing is
/// thrown away: what does not fit moves to the evidence, and the problems are
/// recorded on the card.
pub fn fallback(a: &Value, problems: &[String]) -> Card {
    let raw_ask = a
        .get("ask")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let first_line = raw_ask.lines().next().unwrap_or("").trim().to_string();
    let first_sentence: String = {
        let chars: Vec<char> = first_line.chars().collect();
        let mut end = chars.len();
        for i in 0..chars.len().saturating_sub(2) {
            if matches!(chars[i], '.' | '?' | '!') && chars[i + 1].is_whitespace() {
                end = i + 1;
                break;
            }
        }
        chars[..end].iter().collect()
    };
    let ask = if first_sentence.is_empty() {
        "The agent needs a decision it could not make itself".to_string()
    } else {
        truncate(&first_sentence, ASK_MAX)
    };
    let why = a
        .get("why")
        .and_then(Value::as_str)
        .map(|w| truncate(w.lines().next().unwrap_or("").trim(), WHY_MAX))
        .filter(|w| !w.is_empty())
        .unwrap_or_else(|| {
            "The agent could not settle this from the ticket, the repository and the notes.".into()
        });

    let mut options: Vec<CardOption> = vec![];
    if let Some(list) = a.get("options").and_then(Value::as_array) {
        for x in list {
            let label = x
                .get("label")
                .and_then(Value::as_str)
                .or_else(|| x.as_str())
                .unwrap_or("")
                .trim();
            if !label.is_empty() && options.len() < 4 {
                // A bare "a" is not an answer a person can pick with confidence.
                let label = if label.split_whitespace().count() < 2 && label.chars().count() < 12 {
                    format!("Choose: {label}")
                } else {
                    label.to_string()
                };
                let owner_steps = lenient_steps(x.get("owner_steps"));
                let who = option_who(!owner_steps.is_empty(), &[]);
                let label = if who.owner_acts() && !label.starts_with("You ") {
                    format!("You — {label}")
                } else {
                    label
                };
                options.push(CardOption {
                    label: truncate(&label, OPTION_MAX),
                    recommended: x.get("recommended").and_then(Value::as_bool) == Some(true),
                    owner_steps,
                    who,
                    wait_for: lenient_wait_for(x.get("wait_for")),
                });
            }
        }
    }
    while options.len() < 2 {
        let label = if options.is_empty() {
            "Go ahead with the agent's best judgment"
        } else {
            "Stop and wait for further instructions"
        };
        options.push(CardOption {
            label: label.into(),
            recommended: false,
            owner_steps: vec![],
            who: Who::Mason,
            wait_for: vec![],
        });
    }
    // Exactly one recommended: the first the agent marked, else the first.
    let pick = options.iter().position(|o| o.recommended).unwrap_or(0);
    for (i, o) in options.iter_mut().enumerate() {
        o.recommended = i == pick;
    }

    // Whatever did not fit goes to the evidence, trimmed to the limit.
    let mut p = vec![];
    let mut lines = evidence_lines_lenient(a.get("evidence"));
    let rest: Vec<&str> = raw_ask
        .lines()
        .skip(1)
        .chain(std::iter::once(
            raw_ask.strip_prefix(&first_sentence).unwrap_or("").trim(),
        ))
        .filter(|l| !l.trim().is_empty() && !first_sentence.contains(l.trim()))
        .collect();
    for l in rest {
        lines.push(l.to_string());
    }
    let dropped = lines.len().saturating_sub(EVIDENCE_LINES);
    lines.truncate(EVIDENCE_LINES);
    let evidence: Vec<String> = lines
        .iter()
        .map(|l| truncate(l, EVIDENCE_LINE_MAX))
        .collect();
    if dropped > 0 {
        p.push(format!("{dropped} more line(s) of evidence were dropped"));
    }
    let mut probs: Vec<String> = problems.to_vec();
    probs.extend(p);
    Card {
        ask,
        why,
        options,
        evidence,
        links: a
            .get("links")
            .and_then(Value::as_array)
            .map(|l| {
                l.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
        key: truncate(a.get("key").and_then(Value::as_str).unwrap_or(""), 80),
        origin: Origin::Fallback,
        problems: probs,
        multi_select: a.get("multi_select").and_then(Value::as_bool) == Some(true),
    }
}

fn evidence_lines_lenient(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => s.lines().map(String::from).collect(),
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .flat_map(|s| s.lines().map(String::from).collect::<Vec<_>>())
            .collect(),
        _ => vec![],
    }
}

/// A card that came back from a rewriter must itself fit; if it does, mark its
/// origin and record what was wrong with the original.
pub fn accept_rewrite(rewritten: &Value, problems: &[String]) -> Option<Card> {
    let mut c = parse(rewritten).ok()?;
    c.origin = Origin::Rewritten;
    c.problems = problems.to_vec();
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> Value {
        json!({
            "ask": "Should the token expire after one hour or one day?",
            "why": "The ticket does not say and the security notes are silent.",
            "options": [
                {"label": "One hour, with refresh tokens", "recommended": true},
                {"label": "One day, no refresh tokens"}
            ],
            "evidence": ["ticket says only 'tokens expire'", "no mention in SECURITY.md"]
        })
    }

    #[test]
    fn a_card_that_fits_is_accepted_as_written() {
        let c = parse(&good()).unwrap();
        assert_eq!(c.origin, Origin::Agent);
        assert_eq!(c.options.len(), 2);
        assert_eq!(Card::from_json(&c.to_json()).unwrap(), c);
    }

    fn problems(mutate: impl FnOnce(&mut Value)) -> Vec<String> {
        let mut v = good();
        mutate(&mut v);
        parse(&v).unwrap_err()
    }

    #[test]
    fn an_extension_approval_cannot_be_claimed_in_an_answer() {
        let p = problems(|v| {
            v["ask"] = json!("Please run mason extension approve horizon-corpus?");
            v["options"] = json!([
                {"label": "I have approved it: submit the branch", "recommended": true},
                {"label": "Leave the task waiting for now"}
            ]);
        });
        assert!(p.iter().any(|m| m.contains("never by an answer")), "{p:?}");
    }

    #[test]
    fn every_rule_of_the_shape_is_enforced() {
        let has =
            |p: Vec<String>, s: &str| assert!(p.iter().any(|m| m.contains(s)), "{s} in {p:?}");
        has(
            problems(|v| v["ask"] = json!("x".repeat(201))),
            "the limit is 200",
        );
        has(
            problems(|v| v["ask"] = json!("First. Second thing here.")),
            "one sentence",
        );
        has(
            problems(|v| v["ask"] = json!("line one\nline two")),
            "one line",
        );
        has(
            problems(|v| {
                v.as_object_mut().unwrap().remove("why");
            }),
            "why: required",
        );
        has(problems(|v| v["why"] = json!("y".repeat(401))), "why:");
        has(
            problems(|v| {
                v["options"] = json!([{"label": "Only one choice here", "recommended": true}])
            }),
            "need 2 to 4",
        );
        has(
            problems(|v| {
                v["options"] = json!([1, 2, 3, 4, 5]
                    .map(|i| json!({"label": format!("option number {i}"), "recommended": i == 1})))
            }),
            "need 2 to 4",
        );
        has(
            problems(|v| {
                v["options"] = json!([{"label": "Use one hour"}, {"label": "Use one day"}])
            }),
            "exactly one must be recommended",
        );
        has(
            problems(
                |v| v["options"] = json!([{"label": "Use one hour", "recommended": true}, {"label": "Use one day", "recommended": true}]),
            ),
            "found 2",
        );
        has(
            problems(|v| {
                v["options"] = json!([{"label": "a", "recommended": true}, {"label": "b"}])
            }),
            "not a complete answer",
        );
        has(
            problems(|v| {
                v["evidence"] = json!((0..11).map(|i| format!("line {i}")).collect::<Vec<_>>())
            }),
            "11 lines",
        );
        has(
            problems(|v| v["evidence"] = json!("z".repeat(301))),
            "a line is 301",
        );
        has(problems(|v| v["key"] = json!("k".repeat(81))), "key:");
        assert!(parse(&json!("not an object")).is_err());
    }

    #[test]
    fn the_fallback_always_fits_and_loses_nothing() {
        // A pasted log as the question, one-word options, nothing else.
        let log: String = (0..40)
            .map(|i| format!("error line {i}: something broke"))
            .collect::<Vec<_>>()
            .join("\n");
        let bad = json!({"ask": format!("Why does the build fail?\n{log}"), "options": [{"label": "a"}, {"label": "b"}]});
        let problems = parse(&bad).unwrap_err();
        let c = fallback(&bad, &problems);
        assert_eq!(c.origin, Origin::Fallback);
        assert_eq!(c.ask, "Why does the build fail?");
        assert!(
            parse(&c.to_json()).is_ok(),
            "the fallback is itself a valid card: {c:?}"
        );
        assert_eq!(c.evidence.len(), 10);
        assert!(c
            .problems
            .iter()
            .any(|p| p.contains("more line(s) of evidence were dropped")));
        assert!(c
            .problems
            .iter()
            .any(|p| p.contains("not a complete answer")));
        assert_eq!(c.options.iter().filter(|o| o.recommended).count(), 1);
    }

    #[test]
    fn the_fallback_copes_with_nothing_at_all() {
        for bad in [
            json!({}),
            json!({"ask": ""}),
            json!({"options": "nope"}),
            json!({"ask": 7}),
        ] {
            let c = fallback(&bad, &["bad".into()]);
            assert!(
                c.options.len() >= 2 && c.options.iter().filter(|o| o.recommended).count() == 1
            );
            assert!(c.ask.chars().count() <= ASK_MAX && !c.ask.is_empty());
            // Fits, except that a fallback may carry options that need no review.
            let again = Card::from_json(&c.to_json()).unwrap();
            assert_eq!(again, c);
        }
    }

    #[test]
    fn a_long_single_sentence_is_cut_not_lost() {
        let long = format!("Should we {} or not?", "really ".repeat(60));
        let c = fallback(
            &json!({"ask": long, "options": [{"label": "Yes, do it", "recommended": true}, {"label": "No, leave it"}]}),
            &[],
        );
        assert!(c.ask.chars().count() <= ASK_MAX && c.ask.ends_with('…'));
    }

    #[test]
    fn a_rewrite_must_itself_fit() {
        assert_eq!(
            accept_rewrite(&good(), &["was long".into()])
                .unwrap()
                .origin,
            Origin::Rewritten
        );
        assert!(accept_rewrite(&json!({"ask": "still bad"}), &[]).is_none());
    }

    #[test]
    fn hashes_follow_the_text_and_answers_pick_options() {
        let c = parse(&good()).unwrap();
        let h = hash(&c.to_text());
        assert_eq!(h.len(), 16);
        assert_eq!(h, hash(&c.to_text()));
        let mut other = c.clone();
        other.ask.push('!');
        assert_ne!(h, hash(&other.to_text()));
        assert_eq!(c.pick("1").unwrap().label, "One hour, with refresh tokens");
        assert_eq!(
            c.pick("one day, no refresh tokens").unwrap().label,
            "One day, no refresh tokens"
        );
        assert!(c.pick("3").is_none() && c.pick("0").is_none() && c.pick("whatever").is_none());
    }

    fn three() -> Value {
        let mut v = good();
        v["options"] = json!([
            {"label": "Skip the unit suite", "recommended": true},
            {"label": "Skip the slow suite"},
            {"label": "Skip the flaky suite"}
        ]);
        v
    }

    #[test]
    fn multi_select_is_read_stored_and_part_of_the_hash() {
        let plain = parse(&three()).unwrap();
        assert!(!plain.multi_select);
        assert!(
            plain.to_json().get("multi_select").is_none(),
            "old cards are byte-identical"
        );
        let mut v = three();
        v["multi_select"] = json!(true);
        let many = parse(&v).unwrap();
        assert!(many.multi_select);
        assert_eq!(Card::from_json(&many.to_json()).unwrap(), many);
        assert_ne!(hash(&plain.to_text()), hash(&many.to_text()));
        v["multi_select"] = json!("yes");
        assert!(parse(&v)
            .unwrap_err()
            .iter()
            .any(|p| p.starts_with("multi_select")));
        // A card that needs rewriting keeps the flag.
        let mut bad = json!({"ask": "x", "multi_select": true});
        assert!(fallback(&bad, &[]).multi_select);
        bad["multi_select"] = json!(false);
        assert!(!fallback(&bad, &[]).multi_select);
    }

    #[test]
    fn pick_many_returns_options_in_card_order_and_refuses_bad_lists() {
        let c = parse(&three()).unwrap();
        let labels = |a: &str| -> Result<Vec<String>, String> {
            c.pick_many(a)
                .map(|v| v.iter().map(|o| o.label.clone()).collect())
        };
        assert_eq!(
            labels("3,1").unwrap(),
            vec!["Skip the unit suite", "Skip the flaky suite"]
        );
        assert_eq!(labels(" 2 ").unwrap(), vec!["Skip the slow suite"]);
        assert_eq!(labels("1 2, 3").unwrap().len(), 3);
        for bad in ["", " , ", "0", "4", "1,1", "a", "1,-2"] {
            assert!(labels(bad).is_err(), "{bad:?} should be refused");
        }
    }

    fn with_steps(steps: Value) -> Value {
        let mut v = good();
        v["options"][0]["owner_steps"] = steps;
        v
    }

    fn one() -> Value {
        json!({"host": "marmot", "dir": "~/git/x", "run": "launchctl kickstart -k gui/501/relay",
               "why": "the relay is down", "expect": "prints nothing"})
    }

    #[test]
    fn owner_steps_are_read_stored_and_part_of_the_hash() {
        let plain = parse(&good()).unwrap();
        assert!(plain.to_json()["options"][0].get("owner_steps").is_none());
        let c = parse(&with_steps(json!([one()]))).unwrap();
        assert_eq!(c.options[0].owner_steps[0].host, "marmot");
        assert_eq!(c.options[0].owner_steps[0].dir, "~/git/x");
        assert_eq!(Card::from_json(&c.to_json()).unwrap(), c);
        assert_ne!(hash(&plain.to_text()), hash(&c.to_text()));
        // A card whose steps change has a new hash.
        let mut other = c.clone();
        other.options[0].owner_steps[0].run.push_str(" --now");
        assert_ne!(hash(&c.to_text()), hash(&other.to_text()));
        // `dir` and `expect` are optional.
        let min = json!({"host": "any", "run": "ls", "why": "look"});
        assert!(parse(&with_steps(json!([min]))).is_ok());
    }

    #[test]
    fn owner_steps_that_do_not_fit_are_refused_with_their_place() {
        let has = |steps: Value, s: &str| {
            let p = parse(&with_steps(steps)).unwrap_err();
            assert!(p.iter().any(|m| m.contains(s)), "{s} in {p:?}");
        };
        has(
            json!((0..9).map(|_| one()).collect::<Vec<_>>()),
            "9 steps, the limit is 8",
        );
        let mut s = one();
        s["run"] = json!("  ");
        s.as_object_mut().unwrap().remove("expect");
        has(
            json!([s]),
            "options[0].owner_steps[0].expect: a step by hand (`run` empty) needs `expect`",
        );
        let mut s = one();
        s["run"] = json!("x".repeat(2001));
        has(json!([s]), "run: 2001 characters, the limit is 2000");
        let mut s = one();
        s["why"] = json!("y".repeat(301));
        has(json!([s]), "why: 301 characters");
        let mut s = one();
        s["expect"] = json!("y".repeat(301));
        has(json!([s]), "expect: 301 characters");
        let mut s = one();
        s.as_object_mut().unwrap().remove("host");
        has(json!([s]), "host: required");
        let mut s = one();
        s.as_object_mut().unwrap().remove("why");
        has(json!([s]), "why: required");
        has(json!("run it"), "must be a list of steps");
        has(json!(["ls"]), "must be an object");
    }

    #[test]
    fn a_step_by_hand_is_accepted_and_prose_in_run_is_refused() {
        let hand = json!({"why": "Install a JDK", "expect": "java -version prints 21"});
        let c = parse(&with_steps(json!([hand]))).unwrap();
        assert_eq!(c.options[0].owner_steps[0].host, "any");
        assert!(c.options[0].owner_steps[0].run.is_empty());
        let nodes = vec!["marmot".to_string()];
        let mut on_node = c.options[0].owner_steps.clone();
        on_node[0].host = "marmot".into();
        assert!(node_step_gaps(&on_node, &nodes, "s").is_empty());
        let mut s = one();
        s["run"] = json!("Install a full JDK 21 and make it discoverable");
        let p = parse(&with_steps(json!([s]))).unwrap_err().join("\n");
        assert!(
            p.contains("owner_steps[0].run: is not a bash command"),
            "{p}"
        );
        assert!(p.contains("leave `run` empty"), "{p}");
    }

    #[test]
    fn prose_is_told_from_commands_by_the_first_word() {
        for run in [
            "launchctl kickstart -k gui/501/relay",
            "A=1 B=\"two words\" cargo test",
            "DIR=$(mktemp -d /tmp/x y) && cd \"$DIR\"",
            "X=1",
            "./Scripts/Build.sh",
            "/Applications/Xcode.app/Contents/MacOS/Xcode",
            "\"/Applications/My App/tool\" --version",
            "~/bin/Tool",
            "$HOME/x",
            "cd /srv && make test",
            "# Install the thing\nbrew install openjdk@21",
            "cat > f <<'EOF'\nInstall this\nEOF",
            "Setup() { echo; }\nSetup",
            "(cd x && ls)",
            "{ ls; }",
            "! grep -q x f",
            "if [ -d x ]; then ls; fi",
            "for f in *; do echo \"$f\"; done",
            "Rscript x.R",
            "R --version",
            "install -m 755 a b",
            "open -a Xcode",
            "a-tool-only-a-node-has --flag",
            "xcode-select --install",
            "PlistBuddy -c Print f",
        ] {
            assert_eq!(prose_run(run), None, "{run}");
        }
        for run in [
            "Install a full JDK 21 (e.g. Temurin 21) and make it discoverable by Gradle toolchains",
            "Install a full JDK 21 and make it discoverable",
            "Open the settings, then turn it on",
            "Please run the installer",
            "please run the installer",
            "You can use brew for this",
            "ensure the relay is up",
            "Note: unlock the keychain first",
            "NOTE: unlock the keychain first",
            "1. Open Xcode",
            "- open Xcode",
            "A token is needed",
        ] {
            assert!(prose_run(run).is_some(), "{run}");
        }
    }

    #[test]
    fn step_env_refusals() {
        let step = |host: &str, dir: &str, run: &str| OwnerStep {
            host: host.into(),
            dir: dir.into(),
            run: run.into(),
            why: "w".into(),
            expect: "e".into(),
            ..Default::default()
        };
        let exists = |d: &str| d == "/repo";
        let env = StepEnv {
            coordinator_only: true,
            checkout: Some("/repo"),
            dir_exists: &exists,
        };
        let run = "git worktree add /tmp/m2739 origin/develop && cd /tmp/m2739 && .mason/scripts/link-artifacts.sh && mason run --exclusive -- gherkin/measure-removal.sh linux /tmp/out";
        let bad = step_env_gaps(&[step("any", "/tmp/m2739", run)], &env, "s");
        assert_eq!(bad.len(), 2, "{bad:?}");
        assert!(
            bad[0].contains("created by this step's own `run`"),
            "{bad:?}"
        );
        assert!(bad[1].contains("only coordinates"), "{bad:?}");
        let ok = step("marmot", "/repo", run);
        assert!(step_env_gaps(&[ok], &env, "s").is_empty());
        let bad = step_env_gaps(&[step("coordinator", "/nope", "ls")], &env, "s");
        assert!(
            bad[0].contains("does not exist on the coordinator"),
            "{bad:?}"
        );
        let two = [
            step("coordinator", "/repo", "mkdir /x"),
            step("coordinator", "/x", "ls"),
        ];
        assert!(step_env_gaps(&two, &env, "s").is_empty());
        let off = StepEnv {
            coordinator_only: false,
            ..env
        };
        assert!(step_env_gaps(&[step("any", "/repo", "FOO=1 cargo test")], &off, "s").is_empty());
    }

    #[test]
    fn hosts_are_checked_against_the_registered_nodes() {
        let c = parse(&with_steps(
            json!([one(), {"host": "coordinator", "run": "ls", "why": "w"},
                                          {"host": "ghost", "run": "ls", "why": "w"}]),
        ))
        .unwrap();
        let nodes = vec!["marmot".to_string()];
        let bad = unknown_hosts(&c.options[0].owner_steps, &nodes, "owner_steps");
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(
            bad[0].contains("\"ghost\"") && bad[0].contains("marmot"),
            "{bad:?}"
        );
        assert!(unknown_hosts(&c.options[0].owner_steps[..2], &nodes, "x").is_empty());
    }

    #[test]
    fn who_is_derived_and_survives_the_round_trip() {
        let names = |l: &[&str]| l.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(option_who(false, &names(&["retry"])), Who::Mason);
        assert_eq!(option_who(true, &names(&["retry"])), Who::Owner);
        assert_eq!(
            option_who(false, &names(&["open_session", "retry"])),
            Who::Owner
        );
        assert_eq!(
            option_who(true, &names(&["file_task", "open_session", "retry"])),
            Who::Both
        );
        let o = CardOption {
            label: "You do it".into(),
            who: Who::Both,
            ..Default::default()
        };
        assert_eq!(o.to_json()["who"], "both");
        let c = Card {
            ask: "a".into(),
            why: String::new(),
            options: vec![o.clone()],
            evidence: vec![],
            links: vec![],
            key: String::new(),
            origin: Origin::Agent,
            problems: vec![],
            multi_select: false,
        };
        assert_eq!(
            Card::from_json(&c.to_json()).unwrap().options[0].who,
            Who::Both
        );
        // A card stored before `who` existed: steps mean the owner acts.
        let old = json!({"ask": "a", "options": [{"label": "x y"},
            {"label": "z w", "owner_steps": [{"host": "any", "run": "ls", "why": "w"}]}]});
        let old = Card::from_json(&old).unwrap();
        assert_eq!(
            (old.options[0].who, old.options[1].who),
            (Who::Mason, Who::Owner)
        );
        assert!(who_label_problem("You do it", Who::Owner).is_none());
        assert!(who_label_problem("Do it", Who::Owner).is_some());
        assert!(who_label_problem("Do it", Who::Mason).is_none());
        assert!(who_label_problem("You do it", Who::Mason).is_some());
    }

    #[test]
    fn the_fallback_keeps_owner_steps() {
        let bad = json!({"ask": "x?", "options": [
            {"label": "Restart it now", "recommended": true, "owner_steps": [one(), {"run": ""}]},
            {"label": "b"}]});
        let c = fallback(&bad, &[]);
        assert_eq!(c.options[0].owner_steps.len(), 1);
        assert!(parse(&c.to_json()).is_ok(), "{c:?}");
        // An empty `run` with no `expect` is refused as written; the fallback keeps it as work by
        // hand, and moves prose out of `run`.
        let mut p = vec![];
        parse_steps(Some(&json!([{"run": "", "why": "look"}])), "s", &mut p);
        assert!(p.iter().any(|m| m.contains("s[0].expect")), "{p:?}");
        let prose = "Install a full JDK 21 and make it discoverable";
        let bad = json!({"ask": "x?", "options": [
            {"label": "Install it now", "recommended": true, "owner_steps": [
                {"run": "", "why": "look"}, {"run": prose, "why": "gradle"}]},
            {"label": "b"}]});
        let c = fallback(&bad, &[]);
        let steps = &c.options[0].owner_steps;
        assert_eq!(steps.len(), 2);
        assert!(steps.iter().all(|s| s.run.is_empty()), "{steps:?}");
        assert_eq!(steps[1].why, format!("{prose} (gradle)"));
        assert!(parse(&c.to_json()).is_ok(), "{c:?}");
    }

    #[test]
    fn a_step_may_be_a_page_to_open_with_a_check_and_old_steps_parse_as_before() {
        let mut p = vec![];
        let v = json!([
            {"url": "https://github.com/settings/personal-access-tokens/new", "why": "make a token",
             "check": "env:GITHUB_TOKEN"},
            {"host": "coordinator", "run": "chmod 600 f", "why": "w", "check": "file:/x/y"},
            {"host": "any", "run": "echo", "why": "w"}]);
        let steps = parse_steps(Some(&v), "steps", &mut p);
        assert!(p.is_empty(), "{p:?}");
        assert_eq!(steps[0].host, "any");
        assert!(steps[0].run.is_empty() && steps[0].url.starts_with("https://"));
        assert_eq!(steps[2].url, "");
        assert_eq!(steps[2].check, "");
        for s in &steps {
            assert_eq!(OwnerStep::from_json(&s.to_json()).as_ref(), Some(s));
        }
        // Without url or check the stored JSON is what it was before.
        assert_eq!(
            steps[2].to_json(),
            json!({"host": "any", "run": "echo", "why": "w"})
        );
    }

    #[test]
    fn a_step_with_neither_run_nor_url_or_with_an_unknown_check_is_refused() {
        for bad in [
            json!([{"host": "any", "why": "w"}]),
            json!([{"host": "any", "run": "x", "why": "w", "check": "shell:ls"}]),
            json!([{"host": "any", "run": "x", "why": "w", "check": "env:"}]),
            json!([{"host": "any", "why": "w", "url": "ftp://x"}]),
        ] {
            let mut p = vec![];
            parse_steps(Some(&bad), "steps", &mut p);
            assert!(!p.is_empty(), "{bad}");
        }
    }
}
