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
    let o = match parse_opts(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    let stdin = std::io::stdin();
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
            id
        }
        None => {
            let mut b = serde_json::Map::new();
            for (k, v) in [("model", &o.model), ("account", &o.account)] {
                if let Some(v) = v {
                    b.insert(k.into(), json!(v));
                }
            }
            if let Some(root) = &o.root {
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
        "notice" | "status" => t.dim(&format!("  · {text}")),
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
                    "brief": {"name": "notes", "host": "local", "_x": 1}, "ready": true,
                    "assessment": null}),
                ("GET", "/newproject/5/steps") => json!({"steps": [], "blocking": []}),
                ("POST", "/newproject/5/create") => {
                    *self.created.borrow_mut() = true;
                    json!({"project": "notes", "dir": "/tmp/notes", "warnings": []})
                }
                ("GET", "/newproject/5/tasks") => json!({"tasks": [
                    {"key": "task:1", "title": "Walking skeleton"}]}),
                ("POST", "/newproject/5/tasks/approve") => json!({
                    "filed": [{"key": "task:1", "task": 41}]}),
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
}
