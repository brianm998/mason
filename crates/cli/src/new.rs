// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason new`: the New Project wizard in a terminal (task 2117, New Project wizard series).
//!
//! A line-based chat over the daemon's own endpoints (`POST /newproject`, the `/sessions/{id}`
//! messages, and `/newproject/{id}/...` for the assessment, steps, Create and the starter tasks).
//! The CLI holds no logic of its own: it prints what the daemon stores and sends what the owner
//! types. It never runs a setup step, and it never sends anything that looks like a secret.
//!
//! The daemon is reached through the [`Api`] trait so the loop can be tested with a scripted
//! daemon and a scripted keyboard.

use serde_json::{json, Value};
use std::io::{BufRead, Write};

/// One call to the daemon: `(method, path, body)` in, JSON out.
pub trait Api {
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String>;
}

impl Api for crate::client::Daemon {
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        crate::client::Daemon::call(self, method, path, body).map_err(|e| e.to_string())
    }
}

/// What the owner typed at the prompt.
#[derive(Debug, PartialEq, Eq)]
pub enum Cmd {
    Brief,
    Assess,
    Steps,
    Done(usize),
    Skip(usize),
    Changed(usize, String),
    Create,
    Tasks,
    /// Task keys; empty approves them all.
    Approve(Vec<String>),
    Stop,
    Quit,
    Help,
    /// The design-mode spec: state, problems, and the text when proposed.
    Spec,
    ApproveSpec,
    /// Leave design mode for a skeleton (asks first).
    Fallback,
    /// End the session and discard the draft (asks first).
    Cancel,
    /// The planning state and the filed tasks by milestone.
    Plan,
    RetryPlan,
    /// A message to the agent.
    Say(String),
    /// A command that was meant but not understood; the text says how it is used.
    Bad(String),
    /// A blank line.
    Nothing,
}

pub fn parse(line: &str) -> Cmd {
    let t = line.trim();
    if t.is_empty() {
        return Cmd::Nothing;
    }
    let Some(rest) = t.strip_prefix('/') else {
        return Cmd::Say(t.to_string());
    };
    let (word, arg) = match rest.split_once(char::is_whitespace) {
        Some((w, a)) => (w, a.trim()),
        None => (rest, ""),
    };
    let number = |a: &str| a.parse::<usize>().ok().filter(|n| *n > 0);
    match word {
        "brief" => Cmd::Brief,
        "assess" => Cmd::Assess,
        "steps" => Cmd::Steps,
        "create" => Cmd::Create,
        "tasks" => Cmd::Tasks,
        "stop" => Cmd::Stop,
        "spec" => Cmd::Spec,
        "approve-spec" => Cmd::ApproveSpec,
        "fallback" => Cmd::Fallback,
        "cancel" => Cmd::Cancel,
        "plan" => Cmd::Plan,
        "retry-plan" => Cmd::RetryPlan,
        "quit" | "exit" => Cmd::Quit,
        "help" | "?" => Cmd::Help,
        "done" | "skip" => match number(arg) {
            Some(n) if word == "done" => Cmd::Done(n),
            Some(n) => Cmd::Skip(n),
            None => Cmd::Bad(format!(
                "/{word} N: the number of a setup step (see /steps)"
            )),
        },
        "changed" => {
            let (n, note) = match arg.split_once(char::is_whitespace) {
                Some((n, note)) => (n, note.trim()),
                None => (arg, ""),
            };
            match number(n) {
                Some(n) => Cmd::Changed(n, note.to_string()),
                None => Cmd::Bad("/changed N <note>: step N was done another way; say how".into()),
            }
        }
        "approve" => Cmd::Approve(
            arg.split(|c: char| c == ',' || c.is_whitespace())
                .filter(|k| !k.is_empty())
                .map(String::from)
                .collect(),
        ),
        other => Cmd::Bad(format!("no command /{other}; /help lists them")),
    }
}

/// Whether text looks like a token or key the owner pasted by mistake. Deliberately cautious: a
/// false alarm costs one retyped line, a leaked token costs a rotated token.
pub fn looks_like_secret(text: &str) -> bool {
    if text.contains("-----BEGIN") {
        return true;
    }
    const PREFIXES: [&str; 11] = [
        "ghp_",
        "gho_",
        "ghs_",
        "ghu_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "sk-",
        "AKIA",
    ];
    text.split(|c: char| c.is_whitespace() || "\"'`=:,;()<>".contains(c))
        .map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric()))
        .any(|w| {
            let tokenish = w
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            if !tokenish {
                return false;
            }
            if w.len() >= 20 && PREFIXES.iter().any(|p| w.starts_with(p)) {
                return true;
            }
            // A long run of letters and digits with no word shape: a hash, key or token.
            w.len() >= 32
                && w.chars().any(|c| c.is_ascii_digit())
                && w.chars().any(|c| c.is_ascii_uppercase())
                && w.chars().any(|c| c.is_ascii_lowercase())
        })
}

const SECRET_REFUSAL: &str = "That looks like a token or key, so it was not sent. Never paste \
secrets here. Put the token in a file under ~/.config/mason (for GitHub, \
~/.config/mason/<project id>-github-token, mode 600: `chmod 600 <file>`) and tell the agent the \
reference (file:<path>), or set an environment variable and say its name.";

const HELP_TEXT: &str = "\
Anything you type is a message to the agent. Commands:
  /brief            the brief so far
  /assess           ask MASON to inventory this Mac and the nodes
  /steps            the setup steps and the result of each check
  /done N           you did step N (MASON runs its check)
  /skip N           skip step N
  /changed N note   you did step N another way
  /create           create the repository and register the project
  /tasks            the proposed starter tasks
  /approve [keys]   file the starter tasks (all, or the keys given, e.g. 1,3)
  /spec             design mode: the spec's state, problems, and STARTUP.md when proposed
  /approve-spec     design mode: approve the proposed spec
  /fallback         design mode: give up the spec and make a skeleton (asks first)
  /cancel           end the session and discard the draft (asks first)
  /plan             the planning state and the filed tasks by milestone
  /retry-plan       start the planning session again after it failed
  /stop             stop the agent's turn in flight
  /quit             leave; the session stays open (`mason new --resume <id>`)";

/// The options of `mason new`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Opts {
    pub root: Option<String>,
    pub model: Option<String>,
    pub account: Option<String>,
    pub list: bool,
    pub resume: Option<u64>,
    /// `--design` (or implied by `--prompt-file`).
    pub design: bool,
    /// `--skeleton`.
    pub skeleton: bool,
    /// `--prompt-file PATH`: the design description (`-` for standard input).
    pub prompt_file: Option<String>,
    /// Whether standard input is a terminal (set by `run_real`): only then is the start choice asked.
    pub interactive: bool,
    /// `$VISUAL` or `$EDITOR` (set by `run_real`).
    pub editor: Option<String>,
}

pub fn parse_opts(mut args: Vec<String>) -> Result<Opts, String> {
    let mut o = Opts::default();
    let take = |name: &str, args: &mut Vec<String>| -> Result<Option<String>, String> {
        match args.iter().position(|a| a == name) {
            None => Ok(None),
            Some(i) => {
                args.remove(i);
                if i < args.len() {
                    Ok(Some(args.remove(i)))
                } else {
                    Err(format!("{name} needs a value"))
                }
            }
        }
    };
    o.root = take("--root", &mut args)?;
    o.model = take("--model", &mut args)?;
    o.account = take("--account", &mut args)?;
    o.prompt_file = take("--prompt-file", &mut args)?;
    for (flag, field) in [("--design", &mut o.design), ("--skeleton", &mut o.skeleton)] {
        if let Some(i) = args.iter().position(|a| a == flag) {
            args.remove(i);
            *field = true;
        }
    }
    if o.design && o.skeleton {
        return Err("--design and --skeleton exclude each other".into());
    }
    if o.skeleton && o.prompt_file.is_some() {
        return Err("--prompt-file describes a design: it cannot go with --skeleton".into());
    }
    if o.prompt_file.is_some() {
        o.design = true;
    }
    if let Some(r) = take("--resume", &mut args)? {
        o.resume = Some(
            r.trim_start_matches('#')
                .parse()
                .map_err(|_| format!("--resume needs a session number, not {r:?}"))?,
        );
    }
    if let Some(i) = args.iter().position(|a| a == "--list") {
        args.remove(i);
        o.list = true;
    }
    match args.first() {
        Some(extra) => Err(format!("unexpected argument {extra:?}")),
        None => Ok(o),
    }
}

/// What the terminal can do with the output.
pub struct Term<'a> {
    pub out: &'a mut dyn Write,
    /// Dim notices with ANSI codes (only on a terminal).
    pub color: bool,
}

impl Term<'_> {
    fn say(&mut self, s: &str) {
        let _ = writeln!(self.out, "{s}");
    }
    fn dim(&mut self, s: &str) {
        if self.color {
            let _ = writeln!(self.out, "\x1b[2m{s}\x1b[0m");
        } else {
            let _ = writeln!(self.out, "{s}");
        }
    }
}

/// How to wait for a turn: the real one sleeps between polls, a test does not need to.
pub type Pause = fn();

fn pause_real() {
    std::thread::sleep(std::time::Duration::from_millis(300));
}

/// `mason new` against a daemon: the entry point `main` calls. Returns the exit code.
pub fn run_real(args: Vec<String>, d: &crate::client::Daemon) -> i32 {
    let mut o = match parse_opts(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    let stdin = std::io::stdin();
    o.interactive = std::io::IsTerminal::is_terminal(&stdin);
    o.editor = ["VISUAL", "EDITOR"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.trim().is_empty());
    let mut out = std::io::stdout();
    let color = std::io::IsTerminal::is_terminal(&std::io::stdout());
    let mut t = Term {
        out: &mut out,
        color,
    };
    match run(&o, d, &mut stdin.lock(), &mut t, pause_real) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

pub fn run(
    o: &Opts,
    api: &dyn Api,
    input: &mut dyn BufRead,
    t: &mut Term,
    pause: Pause,
) -> Result<(), String> {
    if o.list {
        return list(api, t);
    }
    let mut state = Seen::default();
    let id = match o.resume {
        Some(id) => {
            let r = api.call("GET", &format!("/sessions/{id}"), None)?;
            if r["session"]["kind"] != "newproject" {
                return Err(format!("session #{id} is not a New Project session"));
            }
            t.say(&format!("resuming session #{id}"));
            // Show what was said before, so the owner has the thread.
            catch_up(api, id, t, &mut state, pause, true)?;
            if let Ok(r) = api.call("GET", &format!("/newproject/{id}"), None) {
                if let Some(l) = resume_line(&r) {
                    t.say(&l);
                }
            }
            id
        }
        None => {
            let mut b = serde_json::Map::new();
            for (k, v) in [("model", &o.model), ("account", &o.account)] {
                if let Some(v) = v {
                    b.insert(k.into(), json!(v));
                }
            }
            let design = choose_mode(o, input, t)?;
            let root_note = o
                .root
                .as_ref()
                .map(|root| format!("The project goes in the root {root}."));
            if design {
                let text = read_description(o, input, t)?;
                if looks_like_secret(&text) {
                    return Err(SECRET_REFUSAL.into());
                }
                b.insert("mode".into(), json!("design"));
                let prompt = match &root_note {
                    Some(n) => format!("{text}\n\n{n}"),
                    None => text,
                };
                b.insert("prompt".into(), json!(prompt));
            } else if let Some(root) = &o.root {
                b.insert(
                    "prompt".into(),
                    json!(format!(
                        "I want to start a new project. Please begin the interview. \
                         The project goes in the root {root}."
                    )),
                );
            }
            let r = api.call("POST", "/newproject", Some(&Value::Object(b)))?;
            let id = r["session"]["id"]
                .as_u64()
                .ok_or("the daemon did not say which session it opened")?;
            t.say(&format!(
                "New Project session #{id}. Type to answer; /help lists the commands."
            ));
            catch_up(api, id, t, &mut state, pause, false)?;
            id
        }
    };
    let mut line = String::new();
    loop {
        let _ = write!(t.out, "> ");
        let _ = t.out.flush();
        line.clear();
        if input.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            t.say(&format!(
                "(input ended; session #{id} stays open: `mason new --resume {id}`)"
            ));
            return Ok(());
        }
        match parse(&line) {
            Cmd::Nothing => {}
            Cmd::Quit => {
                t.say(&format!(
                    "Left session #{id} open. Continue with `mason new --resume {id}`."
                ));
                return Ok(());
            }
            Cmd::Help => t.say(HELP_TEXT),
            Cmd::Bad(m) => t.say(&m),
            Cmd::Fallback | Cmd::Cancel => {
                let cancel = parse(&line) == Cmd::Cancel;
                let q = if cancel {
                    "End this session and discard the draft? [y/N]"
                } else {
                    "Give up the spec and make a skeleton project instead? [y/N]"
                };
                if !confirm(q, input, t)? {
                    t.say("not done");
                    continue;
                }
                let cmd = if cancel { Cmd::Cancel } else { Cmd::Fallback };
                match command(api, id, cmd, t, &mut state, pause) {
                    Ok(()) if cancel => return Ok(()),
                    Ok(()) => {}
                    Err(e) => t.say(&format!("error: {e}")),
                }
            }
            cmd => {
                // One command failing (a refusal, a missing step) does not end the chat.
                if let Err(e) = command(api, id, cmd, t, &mut state, pause) {
                    t.say(&format!("error: {e}"));
                }
            }
        }
    }
}

/// What has been printed, so a block is printed again only when it changes.
#[derive(Default)]
struct Seen {
    last_msg: u64,
    brief: String,
    assessment: String,
    steps: String,
}

fn list(api: &dyn Api, t: &mut Term) -> Result<(), String> {
    let r = api.call("GET", "/sessions?state=open", None)?;
    let mut n = 0;
    for s in r["sessions"].as_array().cloned().unwrap_or_default() {
        if s["kind"] != "newproject" {
            continue;
        }
        n += 1;
        t.say(&format!(
            "#{:<4} {:<8} {} turns · {} {}",
            s["id"],
            s["state"].as_str().unwrap_or("?"),
            s["turns"],
            s["account"].as_str().unwrap_or("?"),
            s["model"]
                .as_str()
                .filter(|m| !m.is_empty())
                .unwrap_or("default model"),
        ));
    }
    if n == 0 {
        t.say("no open New Project sessions");
    }
    Ok(())
}

fn command(
    api: &dyn Api,
    id: u64,
    cmd: Cmd,
    t: &mut Term,
    seen: &mut Seen,
    pause: Pause,
) -> Result<(), String> {
    match cmd {
        Cmd::Say(text) => {
            if looks_like_secret(&text) {
                t.say(SECRET_REFUSAL);
                return Ok(());
            }
            api.call(
                "POST",
                &format!("/sessions/{id}/messages"),
                Some(&json!({"text": text})),
            )?;
            catch_up(api, id, t, seen, pause, false)?;
        }
        Cmd::Brief => {
            let r = api.call("GET", &format!("/newproject/{id}"), None)?;
            t.say(&brief_block(&r));
        }
        Cmd::Assess => {
            let r = api.call(
                "POST",
                &format!("/newproject/{id}/assess"),
                Some(&json!({})),
            )?;
            if r["sent_to_agent"] == false {
                t.say(&format!(
                    "The inventory was stored but not sent to the agent: {}",
                    r["not_sent"]
                        .as_str()
                        .unwrap_or("it is busy; ask again in a moment")
                ));
            }
            catch_up(api, id, t, seen, pause, false)?;
            let r = api.call("GET", &format!("/newproject/{id}"), None)?;
            t.say(&assessment_block(&r));
        }
        Cmd::Steps => {
            let r = api.call("GET", &format!("/newproject/{id}/steps"), None)?;
            t.say(&steps_block(&r));
        }
        Cmd::Done(n) => mark(api, id, n, "done", "", t, seen, pause)?,
        Cmd::Skip(n) => mark(api, id, n, "skipped", "", t, seen, pause)?,
        Cmd::Changed(n, note) => {
            if looks_like_secret(&note) {
                t.say(SECRET_REFUSAL);
                return Ok(());
            }
            mark(api, id, n, "changed", &note, t, seen, pause)?
        }
        Cmd::Create => match api.call(
            "POST",
            &format!("/newproject/{id}/create"),
            Some(&json!({})),
        ) {
            Ok(r) => {
                t.say(&format!(
                    "Created project {} in {}",
                    r["project"].as_str().unwrap_or("?"),
                    r["dir"].as_str().unwrap_or("?")
                ));
                if let Some(u) = r["url"].as_str().filter(|u| !u.is_empty()) {
                    t.say(&format!("  repository: {u}"));
                }
                if let Some(p) = r["proof_task"].as_u64() {
                    t.say(&format!("  proof task #{p} filed as proposed"));
                }
                for w in r["warnings"].as_array().cloned().unwrap_or_default() {
                    t.say(&format!("  warning: {}", w.as_str().unwrap_or("")));
                }
                t.say("Next: /tasks to review the starter tasks, /approve to file them.");
            }
            Err(e) => return Err(format!("not created: {e}")),
        },
        Cmd::Tasks => {
            let r = api.call("GET", &format!("/newproject/{id}/tasks"), None)?;
            t.say(&tasks_block(&r));
        }
        Cmd::Approve(keys) => {
            let body = if keys.is_empty() {
                json!({})
            } else {
                json!({"keys": keys})
            };
            let r = api.call(
                "POST",
                &format!("/newproject/{id}/tasks/approve"),
                Some(&body),
            )?;
            let filed = r["filed"].as_array().cloned().unwrap_or_default();
            if filed.is_empty() {
                t.say("No tasks were filed (all were filed already, or none was proposed).");
            }
            for f in &filed {
                t.say(&format!(
                    "filed task #{} (starter task {})",
                    f["task"],
                    f["key"].as_str().unwrap_or("?")
                ));
            }
            if let Some(p) = r["canceled_proof"].as_u64() {
                t.say(&format!(
                    "proof task #{p} canceled: the starter tasks replace it"
                ));
            }
        }
        Cmd::Stop => {
            let r = api.call("POST", &format!("/sessions/{id}/stop"), Some(&json!({})))?;
            t.say(if r["stopped"] == true {
                "stopped the turn; the session stays open"
            } else {
                "no turn in flight"
            });
        }
        Cmd::Spec => {
            let r = api.call("GET", &format!("/newproject/{id}/spec"), None)?;
            t.say(&spec_block(&r));
        }
        Cmd::ApproveSpec => {
            let r = api.call(
                "POST",
                &format!("/newproject/{id}/spec/approve"),
                Some(&json!({})),
            )?;
            t.say(&format!(
                "spec {}",
                r["state"].as_str().unwrap_or("approved")
            ));
            if r["sent_to_agent"] == false {
                t.say(&format!(
                    "The agent was not told: {}",
                    r["not_sent"]
                        .as_str()
                        .unwrap_or("it is busy; say so in a message")
                ));
            }
            catch_up(api, id, t, seen, pause, false)?;
        }
        Cmd::Fallback => {
            let r = api.call(
                "POST",
                &format!("/newproject/{id}/fallback"),
                Some(&json!({})),
            )?;
            t.say(&format!(
                "now a {} session: STARTUP.md is no longer required",
                r["mode"].as_str().unwrap_or("skeleton")
            ));
            catch_up(api, id, t, seen, pause, false)?;
        }
        Cmd::Cancel => {
            api.call("POST", &format!("/sessions/{id}/end"), Some(&json!({})))?;
            t.say(&format!("session #{id} ended and its draft discarded"));
        }
        Cmd::Plan => {
            let r = api.call("GET", &format!("/newproject/{id}"), None)?;
            let project = r["brief"]["id"].as_str().filter(|p| !p.is_empty());
            // The states of the filed tasks come from the project's own plan view.
            let detail = match (project, r["plan"].is_null()) {
                (Some(p), false) => api.call("GET", &format!("/projects/{p}/plan"), None).ok(),
                _ => None,
            };
            t.say(&plan_block(&r["plan"], detail.as_ref()));
        }
        Cmd::RetryPlan => {
            let r = api.call(
                "POST",
                &format!("/newproject/{id}/plan/retry"),
                Some(&json!({})),
            )?;
            t.say(&format!(
                "planning started again{}",
                r["session"]
                    .as_u64()
                    .map(|s| format!(" (session #{s})"))
                    .unwrap_or_default()
            ));
        }
        Cmd::Quit | Cmd::Help | Cmd::Bad(_) | Cmd::Nothing => {}
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn mark(
    api: &dyn Api,
    id: u64,
    n: usize,
    state: &str,
    note: &str,
    t: &mut Term,
    seen: &mut Seen,
    pause: Pause,
) -> Result<(), String> {
    let r = api.call(
        "POST",
        &format!("/newproject/{id}/steps/{n}"),
        Some(&json!({"state": state, "note": note})),
    )?;
    let c = &r["check"];
    let text = c["text"].as_str().unwrap_or("");
    match c["status"].as_str() {
        Some(s) => t.say(&format!("step {n} {state}: check {s}{}", suffix(text))),
        None => t.say(&format!("step {n} {state}")),
    }
    catch_up(api, id, t, seen, pause, false)
}

fn suffix(text: &str) -> String {
    if text.is_empty() {
        String::new()
    } else {
        format!(": {text}")
    }
}

/// Print what the session said since the last call, waiting while a turn is in flight, then
/// print the brief, assessment and steps if they changed.
fn catch_up(
    api: &dyn Api,
    id: u64,
    t: &mut Term,
    seen: &mut Seen,
    pause: Pause,
    from_start: bool,
) -> Result<(), String> {
    if from_start {
        seen.last_msg = 0;
    }
    loop {
        let r = api.call(
            "GET",
            &format!("/sessions/{id}?after={}", seen.last_msg),
            None,
        )?;
        for m in r["session"]["messages"]
            .as_array()
            .cloned()
            .unwrap_or_default()
        {
            seen.last_msg = m["id"].as_u64().unwrap_or(seen.last_msg);
            print_message(&m, t);
        }
        if r["session"]["state"] != "working" {
            break;
        }
        pause();
    }
    // Blocks that changed.
    if let Ok(r) = api.call("GET", &format!("/newproject/{id}"), None) {
        let b = brief_block(&r);
        if b != seen.brief {
            if !seen.brief.is_empty() || b != brief_block(&json!({})) {
                t.say(&b);
            }
            seen.brief = b;
        }
        let a = assessment_block(&r);
        if a != seen.assessment {
            if !r["assessment"].is_null() {
                t.say(&a);
            }
            seen.assessment = a;
        }
    }
    if let Ok(r) = api.call("GET", &format!("/newproject/{id}/steps"), None) {
        let s = steps_block(&r);
        if s != seen.steps {
            if !r["steps"].as_array().is_none_or(Vec::is_empty) {
                t.say(&s);
            }
            seen.steps = s;
        }
    }
    Ok(())
}

fn print_message(m: &Value, t: &mut Term) {
    let text = m["text"].as_str().unwrap_or("");
    match m["kind"].as_str().or(m["role"].as_str()).unwrap_or("") {
        "owner" => {}
        "agent" => t.say(&format!("agent: {text}")),
        "tool" => {
            let first = text.lines().next().unwrap_or("");
            t.dim(&format!("  · {first}"));
        }
        "notice" | "status" => match staged_notice(m) {
            Some(l) => t.say(&l),
            None => t.dim(&format!("  · {text}")),
        },
        "" => t.dim(&format!("  · {text}")),
        _ => t.dim(&format!("  · {}", text.lines().next().unwrap_or(""))),
    }
}

fn brief_block(r: &Value) -> String {
    let mut s = String::from("--- brief ---");
    let mut any = false;
    if let Some(o) = r["brief"].as_object() {
        for (k, v) in o {
            if k.starts_with('_') || v.is_null() || v == "" {
                continue;
            }
            any = true;
            let v = match v {
                Value::String(x) => x.clone(),
                other => other.to_string(),
            };
            s.push_str(&format!("\n  {k}: {v}"));
        }
    }
    if !any {
        s.push_str("\n  (nothing recorded yet)");
    }
    if r["ready"] == true {
        s.push_str("\n  ready to create: /create");
    }
    if let Some(b) = r["blocked"].as_str() {
        s.push_str(&format!("\n  blocked: {b}"));
    }
    s
}

fn assessment_block(r: &Value) -> String {
    let a = &r["assessment"];
    if a.is_null() {
        return "--- assessment ---\n  (none yet: /assess)".into();
    }
    let mut s = format!(
        "--- assessment (placement {}{}) ---",
        a["placement"].as_str().unwrap_or("?"),
        if a["blocking"] == true {
            ", BLOCKING"
        } else {
            ""
        }
    );
    for m in a["machines"].as_array().cloned().unwrap_or_default() {
        s.push_str(&format!(
            "\n  {}: {} · {}",
            m["machine"].as_str().unwrap_or("?"),
            m["verdict"].as_str().unwrap_or("?"),
            m["why"].as_str().unwrap_or("")
        ));
    }
    s
}

fn steps_block(r: &Value) -> String {
    let steps = r["steps"].as_array().cloned().unwrap_or_default();
    if steps.is_empty() {
        return "--- setup steps ---\n  (none)".into();
    }
    let mut s = String::from("--- setup steps ---");
    for v in &steps {
        let st = &v["step"];
        let what = ["run", "url"]
            .iter()
            .filter_map(|k| st[k].as_str().filter(|x| !x.is_empty()))
            .collect::<Vec<_>>()
            .join(" ");
        let check = match v["check"]["status"].as_str() {
            Some(c) => format!(
                " · check {c}{}",
                suffix(v["check"]["text"].as_str().unwrap_or(""))
            ),
            None => String::new(),
        };
        s.push_str(&format!(
            "\n  {}. [{}] {}{}{}",
            v["n"],
            v["state"].as_str().unwrap_or("pending"),
            what,
            if st["why"].as_str().unwrap_or("").is_empty() {
                String::new()
            } else {
                format!(" — {}", st["why"].as_str().unwrap_or(""))
            },
            check
        ));
    }
    if let Some(b) = r["blocking"].as_array().filter(|b| !b.is_empty()) {
        let list: Vec<String> = b.iter().map(|n| n.to_string()).collect();
        s.push_str(&format!("\n  Create waits for step(s) {}", list.join(", ")));
    }
    s
}

fn tasks_block(r: &Value) -> String {
    let tasks = r["tasks"].as_array().cloned().unwrap_or_default();
    if tasks.is_empty() {
        return "--- starter tasks ---\n  (none proposed yet)".into();
    }
    let mut s = String::from("--- starter tasks ---");
    for t in &tasks {
        let filed = t["filed"]
            .as_u64()
            .map(|n| format!(" (filed as #{n})"))
            .unwrap_or_default();
        s.push_str(&format!(
            "\n  {}. {}{}",
            t["key"].as_str().unwrap_or("?"),
            t["title"].as_str().unwrap_or(""),
            filed
        ));
    }
    s
}

/// Parse the answer to "Design it now ... [D/s]": `Some(true)` design, `Some(false)` skeleton,
/// `None` unclear. An empty answer takes the default, design.
pub fn parse_mode_answer(a: &str) -> Option<bool> {
    match a.trim().to_lowercase().as_str() {
        "" | "d" | "design" | "y" | "yes" => Some(true),
        "s" | "skeleton" | "n" | "no" => Some(false),
        _ => None,
    }
}

/// Design or skeleton: the flags, else (on a terminal) the question, else skeleton.
fn choose_mode(o: &Opts, input: &mut dyn BufRead, t: &mut Term) -> Result<bool, String> {
    if o.design {
        return Ok(true);
    }
    if o.skeleton || !o.interactive {
        return Ok(false);
    }
    loop {
        let _ = write!(
            t.out,
            "Design it now and start building, or just create a skeleton? [D/s] "
        );
        let _ = t.out.flush();
        let mut a = String::new();
        if input.read_line(&mut a).map_err(|e| e.to_string())? == 0 {
            return Err("no answer to the start question; use --design or --skeleton".into());
        }
        match parse_mode_answer(&a) {
            Some(d) => return Ok(d),
            None => t.say("Answer d (design) or s (skeleton)."),
        }
    }
}

/// Ask a yes/no question; anything but yes is no.
fn confirm(q: &str, input: &mut dyn BufRead, t: &mut Term) -> Result<bool, String> {
    let _ = write!(t.out, "{q} ");
    let _ = t.out.flush();
    let mut a = String::new();
    input.read_line(&mut a).map_err(|e| e.to_string())?;
    Ok(matches!(a.trim().to_lowercase().as_str(), "y" | "yes"))
}

/// The header of the editor file. Lines starting with `#~` are comments and are removed.
pub const EDITOR_HEADER: &str = "\
#~ Describe the project you want designed. Lines starting with #~ are removed.
#~ Say: the problem (who has it, what hurts), the approach you have in mind,
#~ and the open questions you want to work out together. Several paragraphs are fine.
#~ Save and close the editor to start; an empty description cancels.
";

/// Drop the `#~` comment lines and trim the blank lines around what is left.
pub fn strip_comments(text: &str) -> String {
    text.lines()
        .filter(|l| !l.trim_start().starts_with("#~"))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Read lines until one holding only `.`; the text between is the description.
pub fn read_until_dot(input: &mut dyn BufRead) -> Result<String, String> {
    let mut text = String::new();
    loop {
        let mut l = String::new();
        if input.read_line(&mut l).map_err(|e| e.to_string())? == 0 {
            break;
        }
        if l.trim_end_matches(['\r', '\n']) == "." {
            break;
        }
        text.push_str(&l);
    }
    Ok(text.trim().to_string())
}

/// The design description: from `--prompt-file`, else the editor, else typed lines ending in `.`.
/// Refuses an empty one.
fn read_description(o: &Opts, input: &mut dyn BufRead, t: &mut Term) -> Result<String, String> {
    let text = if let Some(p) = &o.prompt_file {
        let raw = if p == "-" {
            let mut s = String::new();
            input
                .read_to_string(&mut s)
                .map_err(|e| format!("reading standard input: {e}"))?;
            s
        } else {
            std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?
        };
        raw.trim().to_string()
    } else if let Some(editor) = &o.editor {
        let path = std::env::temp_dir().join(format!("mason-new-{}.md", std::process::id()));
        std::fs::write(&path, EDITOR_HEADER).map_err(|e| e.to_string())?;
        let status = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("{editor} \"$1\""))
            .arg("sh")
            .arg(&path)
            .status();
        let raw = std::fs::read_to_string(&path);
        let _ = std::fs::remove_file(&path);
        match status {
            Ok(s) if s.success() => {}
            Ok(s) => return Err(format!("the editor {editor:?} exited with {s}")),
            Err(e) => return Err(format!("could not run the editor {editor:?}: {e}")),
        }
        strip_comments(&raw.map_err(|e| e.to_string())?)
    } else {
        t.say(
            "No $VISUAL or $EDITOR is set. Describe the project (several paragraphs are fine); \
             end with a line holding only a single `.`:",
        );
        read_until_dot(input)?
    };
    if text.is_empty() {
        return Err("the description is empty: nothing was started".into());
    }
    Ok(text)
}

/// The line shown on resume for a design session.
fn resume_line(r: &Value) -> Option<String> {
    if r["mode"] != "design" {
        return None;
    }
    let mut s = format!(
        "design session: spec {}",
        r["spec"]["state"].as_str().unwrap_or("draft")
    );
    if let Some(w) = r["spec"]["why"].as_str().filter(|w| !w.is_empty()) {
        s.push_str(&format!(" ({w})"));
    }
    if let Some(p) = r["plan"]["state"].as_str() {
        s.push_str(&format!("; plan {p}"));
    }
    Some(s)
}

/// A staged `spec`, `spec_blocked`, `plan_filed` or `plan_failed` notice, in words; `None` for
/// any other notice.
fn staged_notice(m: &Value) -> Option<String> {
    let meta = &m["meta"];
    Some(match meta["what"].as_str()? {
        "spec" => format!(
            "spec proposed{}: /spec to read it, /approve-spec to approve it",
            meta["summary"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| format!(" ({s})"))
                .unwrap_or_default()
        ),
        "spec_blocked" => format!(
            "spec blocked: {}. /cancel, /fallback, or keep talking",
            meta["why"].as_str().unwrap_or("no reason given")
        ),
        "plan_filed" => {
            let n = meta["tasks"].as_array().map_or(0, Vec::len);
            format!(
                "plan filed: {n} tasks{}; /plan lists them",
                meta["project"]
                    .as_str()
                    .map(|p| format!(" in {p}"))
                    .unwrap_or_default()
            )
        }
        "plan_failed" => format!(
            "planning failed: {}. /retry-plan tries again",
            meta["why"].as_str().unwrap_or("no reason given")
        ),
        _ => return None,
    })
}

fn spec_block(r: &Value) -> String {
    let state = r["state"].as_str().unwrap_or("draft");
    let mut s = format!("--- spec: {state} ---");
    if let Some(w) = r["why"].as_str().filter(|w| !w.is_empty()) {
        s.push_str(&format!("\n  blocked: {w}"));
    }
    let problems = r["problems"].as_array().cloned().unwrap_or_default();
    if problems.is_empty() {
        s.push_str("\n  no problems found");
    }
    for p in &problems {
        s.push_str(&format!("\n  problem: {}", p.as_str().unwrap_or("")));
    }
    match (state, r["text"].as_str()) {
        ("proposed", Some(text)) => {
            s.push_str("\n--- STARTUP.md ---\n");
            s.push_str(text.trim_end());
            s.push_str("\n--- end ---\n/approve-spec approves it; say what to change otherwise.");
        }
        ("approved", _) => s.push_str("\n  approved: /create when the brief is ready"),
        _ => {}
    }
    s
}

fn plan_block(plan: &Value, detail: Option<&Value>) -> String {
    if plan.is_null() {
        return "--- plan ---\n  (no plan yet: it starts after Create in a design session)".into();
    }
    let mut s = format!("--- plan: {} ---", plan["state"].as_str().unwrap_or("?"));
    if let Some(w) = plan["why"].as_str().filter(|w| !w.is_empty()) {
        s.push_str(&format!("\n  failed: {w}\n  /retry-plan tries again"));
    }
    let tasks = detail
        .and_then(|d| d["tasks"].as_array())
        .or_else(|| plan["tasks"].as_array())
        .cloned()
        .unwrap_or_default();
    let mut milestones: Vec<String> = vec![];
    for t in &tasks {
        let m = match &t["milestone"] {
            Value::Null => "no milestone".to_string(),
            Value::String(x) => x.clone(),
            other => format!("milestone {other}"),
        };
        if !milestones.contains(&m) {
            milestones.push(m);
        }
    }
    milestones.sort();
    for m in &milestones {
        s.push_str(&format!("\n  {m}:"));
        for t in tasks.iter().filter(|t| {
            let tm = match &t["milestone"] {
                Value::Null => "no milestone".to_string(),
                Value::String(x) => x.clone(),
                other => format!("milestone {other}"),
            };
            &tm == m
        }) {
            s.push_str(&format!(
                "\n    #{} {}{}",
                t["id"],
                t["title"].as_str().unwrap_or(""),
                t["state"]
                    .as_str()
                    .map(|x| format!(" [{x}]"))
                    .unwrap_or_default()
            ));
        }
    }
    if tasks.is_empty() && plan["why"].is_null() {
        s.push_str("\n  (no tasks filed yet)");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn commands_parse() {
        let table: Vec<(&str, Cmd)> = vec![
            ("/done 2", Cmd::Done(2)),
            ("/skip 4", Cmd::Skip(4)),
            (
                "/changed 3 used brew instead",
                Cmd::Changed(3, "used brew instead".into()),
            ),
            ("/changed 3", Cmd::Changed(3, String::new())),
            ("/approve 1,3", Cmd::Approve(vec!["1".into(), "3".into()])),
            ("/approve 1 3", Cmd::Approve(vec!["1".into(), "3".into()])),
            ("/approve", Cmd::Approve(vec![])),
            ("/create", Cmd::Create),
            ("/brief", Cmd::Brief),
            ("/assess", Cmd::Assess),
            ("/steps", Cmd::Steps),
            ("/tasks", Cmd::Tasks),
            ("/stop", Cmd::Stop),
            ("/quit", Cmd::Quit),
            ("  ", Cmd::Nothing),
            ("a CLI for notes", Cmd::Say("a CLI for notes".into())),
            (
                "it is for macOS/iOS",
                Cmd::Say("it is for macOS/iOS".into()),
            ),
        ];
        for (line, want) in table {
            assert_eq!(parse(line), want, "{line:?}");
        }
        for bad in ["/done", "/done x", "/done 0", "/changed", "/nope"] {
            assert!(matches!(parse(bad), Cmd::Bad(_)), "{bad:?}");
        }
    }

    #[test]
    fn secrets_are_recognised_and_plain_text_is_not() {
        for s in [
            &format!("{}{}", "ghp", "_abcdefghijklmnopqrstuvwxyz0123456789"),
            &format!(
                "my token is {}{}",
                "github", "_pat_11ABCDEFG0abcdefghijklmnop_xyz"
            ),
            &format!("{}IN OPENSSH PRIVATE KEY{}", "-----BEG", "-----"),
            &format!("key={}{}", "Zk3fJ9aQ2xLm8Vb7", "Nc4Rt1Yh6Wp5Us0Eo"),
            &format!("{}{}", "sk", "-abcdefghijklmnopqrstuv"),
        ] {
            assert!(looks_like_secret(s), "{s}");
        }
        for s in [
            "a note taking app for macOS and iOS in SwiftUI",
            "put it in ~/.config/mason/notes-github-token",
            "the project id is notes-app",
            "file:/Users/me/.config/mason/notes-github-token",
            "use the sk- prefix",
        ] {
            assert!(!looks_like_secret(s), "{s}");
        }
    }

    #[test]
    fn options_parse() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let o = parse_opts(v(&["--root", "/r", "--model", "opus", "--account", "a"])).unwrap();
        assert_eq!(o.root.as_deref(), Some("/r"));
        assert_eq!(
            (o.model.as_deref(), o.account.as_deref()),
            (Some("opus"), Some("a"))
        );
        assert_eq!(parse_opts(v(&["--resume", "#7"])).unwrap().resume, Some(7));
        assert!(parse_opts(v(&["--list"])).unwrap().list);
        assert!(parse_opts(v(&["--resume", "x"])).is_err());
        assert!(parse_opts(v(&["--root"])).is_err());
        assert!(parse_opts(v(&["stray"])).is_err());
    }

    /// A scripted daemon: records every call; answers like the real endpoints.
    struct Fake {
        calls: RefCell<Vec<(String, String, Value)>>,
        created: RefCell<bool>,
    }

    impl Fake {
        fn new() -> Fake {
            Fake {
                calls: RefCell::new(vec![]),
                created: RefCell::new(false),
            }
        }
        fn paths(&self) -> Vec<String> {
            self.calls
                .borrow()
                .iter()
                .map(|(m, p, _)| format!("{m} {p}"))
                .collect()
        }
    }

    impl Api for Fake {
        fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
            self.calls.borrow_mut().push((
                method.into(),
                path.into(),
                body.cloned().unwrap_or(Value::Null),
            ));
            let base = path.split('?').next().unwrap_or(path);
            Ok(match (method, base) {
                ("POST", "/newproject") => json!({"session": {"id": 5, "kind": "newproject"}}),
                ("GET", "/sessions/5") if path.contains("after=0") => json!({"session": {
                "state": "open", "kind": "newproject",
                "messages": [
                    {"id": 1, "role": "owner", "kind": "owner", "text": "hi"},
                    {"id": 2, "role": "agent", "kind": "agent", "text": "What do you want to build?"},
                    {"id": 3, "role": "agent", "kind": "tool", "text": "update_brief {..}"},
                ]}}),
                ("GET", "/sessions/5") => {
                    json!({"session": {"state": "open", "kind": "newproject", "messages": []}})
                }
                ("POST", "/sessions/5/messages") => json!({"ok": true}),
                ("GET", "/newproject/5") => json!({
                    "brief": {"name": "notes", "id": "notes", "host": "local", "_x": 1},
                    "ready": true, "assessment": null, "mode": "design",
                    "spec": {"state": "proposed", "problems": [], "why": null},
                    "plan": {"state": "filed", "why": null, "tasks": []}}),
                ("GET", "/newproject/5/steps") => json!({"steps": [], "blocking": []}),
                ("POST", "/newproject/5/create") => {
                    *self.created.borrow_mut() = true;
                    json!({"project": "notes", "dir": "/tmp/notes", "warnings": []})
                }
                ("GET", "/newproject/5/tasks") => json!({"tasks": [
                    {"key": "task:1", "title": "Walking skeleton"}]}),
                ("POST", "/newproject/5/tasks/approve") => json!({
                    "filed": [{"key": "task:1", "task": 41}]}),
                ("GET", "/newproject/5/spec") => json!({
                    "state": "proposed", "text": "# Notes\n\n## Problem\nLost.\n",
                    "problems": ["Goals is empty"], "why": null}),
                ("POST", "/newproject/5/spec/approve") => json!({
                    "state": "approved", "sent_to_agent": true, "not_sent": null}),
                ("POST", "/newproject/5/fallback") => json!({
                    "mode": "skeleton", "sent_to_agent": true, "not_sent": null}),
                ("POST", "/sessions/5/end") => json!({"ended": true}),
                ("POST", "/newproject/5/plan/retry") => json!({"session": 9}),
                ("GET", "/projects/notes/plan") => json!({"tasks": [
                    {"id": 11, "title": "Add", "milestone": 1, "state": "merged"},
                    {"id": 12, "title": "List", "milestone": 1, "state": "developing"},
                    {"id": 13, "title": "Sync", "milestone": 2, "state": "queued"}]}),
                _ => return Err(format!("unexpected {method} {path}")),
            })
        }
    }

    fn drive(api: &Fake, opts: &Opts, keys: &str) -> String {
        let mut out: Vec<u8> = vec![];
        let mut input = std::io::Cursor::new(keys.as_bytes().to_vec());
        {
            let mut t = Term {
                out: &mut out,
                color: false,
            };
            run(opts, api, &mut input, &mut t, || {}).unwrap();
        }
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_session_opens_prints_the_turn_creates_and_files_tasks() {
        let api = Fake::new();
        let out = drive(
            &api,
            &Opts::default(),
            "a notes app\n/create\n/tasks\n/approve\n/quit\n",
        );
        assert!(out.contains("New Project session #5"), "{out}");
        assert!(out.contains("agent: What do you want to build?"), "{out}");
        assert!(out.contains("update_brief"), "{out}");
        assert!(out.contains("name: notes"), "{out}");
        assert!(!out.contains("_x"), "{out}");
        assert!(out.contains("Created project notes in /tmp/notes"), "{out}");
        assert!(out.contains("filed task #41"), "{out}");
        assert!(out.contains("mason new --resume 5"), "{out}");
        assert!(*api.created.borrow());
        let paths = api.paths();
        assert!(paths.contains(&"POST /sessions/5/messages".to_string()));
        assert!(paths.contains(&"POST /newproject/5/tasks/approve".to_string()));
    }

    #[test]
    fn approve_sends_only_the_keys_named() {
        let api = Fake::new();
        drive(&api, &Opts::default(), "/approve task:1,task:2\n");
        let calls = api.calls.borrow();
        let (_, _, body) = calls
            .iter()
            .find(|(_, p, _)| p.ends_with("/tasks/approve"))
            .unwrap();
        assert_eq!(body["keys"], json!(["task:1", "task:2"]));
    }

    #[test]
    fn a_pasted_token_is_not_sent() {
        let api = Fake::new();
        let out = drive(
            &api,
            &Opts::default(),
            &format!(
                "{}{}\n/changed 1 {}{}\n/quit\n",
                "ghp",
                "_abcdefghijklmnopqrstuvwxyz0123456789",
                "github",
                "_pat_11ABCDEFG0abcdefghijklmnop_xyz"
            ),
        );
        assert!(out.contains("looks like a token"), "{out}");
        assert!(out.contains("~/.config/mason"), "{out}");
        assert!(!api
            .paths()
            .iter()
            .any(|p| p.contains("/messages") || p.contains("/steps/1")));
        for (_, _, body) in api.calls.borrow().iter() {
            assert!(!body.to_string().contains("ghp_"));
        }
    }

    #[test]
    fn resume_replays_the_thread_and_list_names_open_sessions() {
        let api = Fake::new();
        let out = drive(
            &api,
            &Opts {
                resume: Some(5),
                ..Opts::default()
            },
            "/quit\n",
        );
        assert!(out.contains("resuming session #5"), "{out}");
        assert!(out.contains("What do you want to build?"), "{out}");
        assert!(!api.paths().contains(&"POST /newproject".to_string()));
    }

    #[test]
    fn a_failing_command_does_not_end_the_chat() {
        let api = Fake::new();
        let out = drive(&api, &Opts::default(), "/done 9\n/quit\n");
        assert!(out.contains("error:"), "{out}");
        assert!(out.contains("Left session #5 open"), "{out}");
    }

    fn find<'a>(calls: &'a [(String, String, Value)], m: &str, p: &str) -> &'a Value {
        &calls
            .iter()
            .find(|(cm, cp, _)| cm == m && cp == p)
            .unwrap_or_else(|| panic!("no {m} {p} in {calls:?}"))
            .2
    }

    #[test]
    fn comment_lines_are_stripped_from_the_editor_file() {
        let text = format!(
            "{EDITOR_HEADER}\nFirst paragraph.\n\n# A heading\nSecond.\n  #~ indented comment\n\n"
        );
        assert_eq!(
            strip_comments(&text),
            "First paragraph.\n\n# A heading\nSecond."
        );
        assert_eq!(strip_comments(EDITOR_HEADER), "");
    }

    #[test]
    fn the_dot_reader_stops_at_a_lone_dot_or_the_end() {
        let mut i = std::io::Cursor::new("one\n\ntwo\n.\nignored\n");
        assert_eq!(read_until_dot(&mut i).unwrap(), "one\n\ntwo");
        let mut i = std::io::Cursor::new("a.\n..\nb");
        assert_eq!(read_until_dot(&mut i).unwrap(), "a.\n..\nb");
    }

    #[test]
    fn the_start_answer_parses() {
        for (a, want) in [
            ("", Some(true)),
            ("d\n", Some(true)),
            ("D", Some(true)),
            ("s", Some(false)),
            ("Skeleton", Some(false)),
            ("maybe", None),
        ] {
            assert_eq!(parse_mode_answer(a), want, "{a:?}");
        }
    }

    #[test]
    fn start_flags_parse_and_exclude_each_other() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(parse_opts(v(&["--design"])).unwrap().design);
        assert!(parse_opts(v(&["--skeleton"])).unwrap().skeleton);
        let o = parse_opts(v(&["--prompt-file", "f.md"])).unwrap();
        assert!(o.design);
        assert_eq!(o.prompt_file.as_deref(), Some("f.md"));
        assert!(parse_opts(v(&["--design", "--skeleton"])).is_err());
        assert!(parse_opts(v(&["--skeleton", "--prompt-file", "f"])).is_err());
    }

    #[test]
    fn the_question_is_asked_only_on_a_terminal_without_a_flag() {
        let ask = |o: &Opts, keys: &str| {
            let mut out: Vec<u8> = vec![];
            let mut t = Term {
                out: &mut out,
                color: false,
            };
            let mut i = std::io::Cursor::new(keys.as_bytes().to_vec());
            let r = choose_mode(o, &mut i, &mut t);
            (r, String::from_utf8(out).unwrap())
        };
        let tty = Opts {
            interactive: true,
            ..Opts::default()
        };
        let (r, out) = ask(&tty, "\n");
        assert_eq!(r, Ok(true));
        assert!(out.contains("[D/s]"), "{out}");
        assert_eq!(ask(&tty, "x\ns\n").0, Ok(false));
        assert_eq!(
            ask(
                &Opts {
                    interactive: true,
                    design: true,
                    ..Opts::default()
                },
                ""
            )
            .0,
            Ok(true)
        );
        assert_eq!(
            ask(
                &Opts {
                    interactive: true,
                    skeleton: true,
                    ..Opts::default()
                },
                ""
            )
            .0,
            Ok(false)
        );
        // Not a terminal, no flag: skeleton, nothing asked.
        let (r, out) = ask(&Opts::default(), "");
        assert_eq!((r, out.as_str()), (Ok(false), ""));
    }

    #[test]
    fn a_design_session_sends_mode_and_the_files_text_and_refuses_an_empty_one() {
        let dir = std::env::temp_dir().join(format!("mason-new-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("d.md");
        std::fs::write(&f, "Para one.\n\nPara two.\n").unwrap();
        let api = Fake::new();
        let o = Opts {
            design: true,
            prompt_file: Some(f.display().to_string()),
            ..Opts::default()
        };
        drive(&api, &o, "/quit\n");
        let calls = api.calls.borrow();
        let body = find(&calls, "POST", "/newproject");
        assert_eq!(body["mode"], "design");
        assert_eq!(body["prompt"], "Para one.\n\nPara two.");
        drop(calls);

        std::fs::write(&f, "  \n").unwrap();
        let api = Fake::new();
        let mut out: Vec<u8> = vec![];
        let mut t = Term {
            out: &mut out,
            color: false,
        };
        let mut i = std::io::Cursor::new(Vec::new());
        let e = run(&o, &api, &mut i, &mut t, || {}).unwrap_err();
        assert!(e.contains("empty"), "{e}");
        assert!(api.paths().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn without_an_editor_the_description_is_typed_up_to_a_dot() {
        let api = Fake::new();
        let o = Opts {
            design: true,
            ..Opts::default()
        };
        let out = drive(&api, &o, "Line one\n\nLine two\n.\n/quit\n");
        assert!(out.contains("single `.`"), "{out}");
        let calls = api.calls.borrow();
        assert_eq!(
            find(&calls, "POST", "/newproject")["prompt"],
            "Line one\n\nLine two"
        );
    }

    #[test]
    fn a_skeleton_start_sends_no_mode() {
        let api = Fake::new();
        drive(
            &api,
            &Opts {
                skeleton: true,
                ..Opts::default()
            },
            "/quit\n",
        );
        let calls = api.calls.borrow();
        assert!(find(&calls, "POST", "/newproject").get("mode").is_none());
    }

    #[test]
    fn spec_commands_send_their_requests_and_render() {
        let api = Fake::new();
        let out = drive(&api, &Opts::default(), "/spec\n/approve-spec\n/quit\n");
        assert!(out.contains("--- spec: proposed ---"), "{out}");
        assert!(out.contains("problem: Goals is empty"), "{out}");
        assert!(out.contains("## Problem"), "{out}");
        assert!(out.contains("spec approved"), "{out}");
        let calls = api.calls.borrow();
        assert_eq!(
            find(&calls, "POST", "/newproject/5/spec/approve"),
            &json!({})
        );
        assert!(calls
            .iter()
            .any(|(m, p, _)| m == "GET" && p == "/newproject/5/spec"));
    }

    #[test]
    fn fallback_and_cancel_ask_first() {
        let api = Fake::new();
        let out = drive(&api, &Opts::default(), "/fallback\nn\n/cancel\n\n/quit\n");
        assert!(out.matches("[y/N]").count() == 2, "{out}");
        assert!(!api
            .paths()
            .iter()
            .any(|p| p.contains("fallback") || p.contains("/end")));

        let api = Fake::new();
        let out = drive(
            &api,
            &Opts::default(),
            "/fallback\ny\n/cancel\nyes\n/quit\n",
        );
        assert!(out.contains("now a skeleton session"), "{out}");
        assert!(out.contains("session #5 ended"), "{out}");
        // Cancel ends the chat: /quit was never read.
        assert!(!out.contains("Left session"), "{out}");
        let calls = api.calls.borrow();
        assert_eq!(find(&calls, "POST", "/newproject/5/fallback"), &json!({}));
        assert_eq!(find(&calls, "POST", "/sessions/5/end"), &json!({}));
    }

    #[test]
    fn plan_lists_tasks_by_milestone_with_states_and_retry_posts() {
        let api = Fake::new();
        let out = drive(&api, &Opts::default(), "/plan\n/retry-plan\n/quit\n");
        assert!(out.contains("--- plan: filed ---"), "{out}");
        assert!(out.contains("milestone 1:"), "{out}");
        assert!(out.contains("#12 List [developing]"), "{out}");
        assert!(out.contains("#13 Sync [queued]"), "{out}");
        assert!(out.contains("planning started again (session #9)"), "{out}");
        assert!(api
            .paths()
            .contains(&"POST /newproject/5/plan/retry".to_string()));
    }

    #[test]
    fn a_failed_plan_shows_its_reason() {
        let b = plan_block(
            &json!({"state": "failed", "why": "no tasks filed", "tasks": []}),
            None,
        );
        assert!(b.contains("failed: no tasks filed"), "{b}");
        assert!(b.contains("/retry-plan"), "{b}");
        assert!(plan_block(&Value::Null, None).contains("no plan yet"));
    }

    #[test]
    fn staged_notices_print_in_words_and_others_stay_dim() {
        let n = |meta: Value| json!({"kind": "notice", "text": "raw", "meta": meta});
        let cases = [
            (
                json!({"what": "spec", "summary": "the spec"}),
                "spec proposed (the spec)",
            ),
            (
                json!({"what": "spec_blocked", "why": "too big"}),
                "spec blocked: too big",
            ),
            (
                json!({"what": "plan_filed", "tasks": [1, 2], "project": "notes"}),
                "plan filed: 2 tasks in notes",
            ),
            (
                json!({"what": "plan_failed", "why": "boom"}),
                "planning failed: boom",
            ),
        ];
        for (meta, want) in cases {
            let mut out: Vec<u8> = vec![];
            let mut t = Term {
                out: &mut out,
                color: true,
            };
            print_message(&n(meta), &mut t);
            let s = String::from_utf8(out).unwrap();
            assert!(s.contains(want), "{s}");
            assert!(!s.contains("\x1b"), "{s}");
        }
        let mut out: Vec<u8> = vec![];
        let mut t = Term {
            out: &mut out,
            color: false,
        };
        print_message(&n(json!({"what": "brief"})), &mut t);
        assert_eq!(String::from_utf8(out).unwrap(), "  · raw\n");
    }

    #[test]
    fn resume_shows_the_spec_state() {
        let api = Fake::new();
        let out = drive(
            &api,
            &Opts {
                resume: Some(5),
                ..Opts::default()
            },
            "/quit\n",
        );
        assert!(
            out.contains("design session: spec proposed; plan filed"),
            "{out}"
        );
    }

    #[test]
    fn help_lists_the_new_commands() {
        for c in [
            "/spec",
            "/approve-spec",
            "/fallback",
            "/cancel",
            "/plan",
            "/retry-plan",
        ] {
            assert!(HELP_TEXT.contains(c), "{c}");
            assert!(!matches!(parse(c), Cmd::Bad(_) | Cmd::Say(_)), "{c}");
        }
    }
}
