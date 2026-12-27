// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason hook bash`: the one Claude Code `PreToolUse` hook for Bash that every registered
//! project's interactive sessions use (#2201).
//!
//! It classifies a command (a test run is `test-suite`, a build is `compile`), refuses what this
//! Mac must not run (a `*UITests` bundle; any build or test under `[nodes] coordinator_only`),
//! applies the project's `[hook.bash]` extension from `.mason/mason.toml` (extra command patterns
//! with a class, and a `rewrite` script), and answers with the command run under `mason run`.
//! It fails open: an unreadable config leaves the built-in behaviour.

use crate::resources::{
    base_name, parse_needs, split_unquoted, tool_start, CARGO_NO_COMPILE, WRAPPED,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The queue class a command part takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Compile,
    TestSuite,
}

impl Class {
    pub fn name(self) -> &'static str {
        match self {
            Class::Compile => "compile",
            Class::TestSuite => "test-suite",
        }
    }
}

/// One `[[hook.bash.pattern]]`: command words the part must start with, and its class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    pub words: Vec<String>,
    pub class: Class,
}

/// What the hook knows about the session's project and this Mac.
#[derive(Clone, Debug, Default)]
pub struct Ctx {
    /// `[nodes] coordinator_only`: nothing builds or tests here.
    pub coordinator_only: bool,
    /// `[hook.bash]` patterns.
    pub patterns: Vec<Pattern>,
    /// `[hook.bash] rewrite`: a script the command is piped to; its output is the command to run.
    pub rewrite: Option<PathBuf>,
    /// The project directory the rewrite script runs in.
    pub dir: Option<PathBuf>,
    /// The session's `MASON_HELD`: the classes an enclosing `mason run` or step holds.
    pub held: Option<String>,
}

/// Read a `[hook.bash]` table from `.mason/mason.toml` text.
///
/// ```toml
/// [hook.bash]
/// rewrite = ".mason/scripts/xcodebuild-signed.sh"
/// [[hook.bash.pattern]]
/// match = "xcodebuild"
/// class = "compile"      # or "test-suite"
/// ```
pub fn parse_extension(text: &str) -> Result<(Vec<Pattern>, Option<String>), String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("mason.toml: {e}"))?;
    let Some(t) = doc
        .get("hook")
        .and_then(|h| h.as_table_like())
        .and_then(|h| h.get("bash"))
    else {
        return Ok((vec![], None));
    };
    let t = t
        .as_table_like()
        .ok_or("mason.toml: hook.bash must be a table")?;
    let rewrite = match t.get("rewrite") {
        None => None,
        Some(v) => Some(
            v.as_str()
                .ok_or("mason.toml: hook.bash.rewrite must be a path")?
                .to_string(),
        ),
    };
    let mut patterns = vec![];
    let mut one = |p: &dyn toml_edit::TableLike| -> Result<(), String> {
        let m = p
            .get("match")
            .and_then(|v| v.as_str())
            .filter(|m| !m.trim().is_empty())
            .ok_or("mason.toml: each hook.bash.pattern needs match = \"command words\"")?;
        let class = match p.get("class").and_then(|v| v.as_str()) {
            Some("compile") => Class::Compile,
            Some("test-suite") => Class::TestSuite,
            _ => {
                return Err(
                    "mason.toml: hook.bash.pattern class must be \"compile\" or \"test-suite\""
                        .into(),
                )
            }
        };
        patterns.push(Pattern {
            words: m.split_whitespace().map(String::from).collect(),
            class,
        });
        Ok(())
    };
    if let Some(a) = t.get("pattern").and_then(|v| v.as_array_of_tables()) {
        for p in a.iter() {
            one(p)?;
        }
    } else if let Some(a) = t.get("pattern").and_then(|v| v.as_array()) {
        for p in a.iter() {
            one(p
                .as_inline_table()
                .ok_or("mason.toml: hook.bash.pattern entries are tables")?)?;
        }
    }
    Ok((patterns, rewrite))
}

/// The registered project the session is in, and the context its config gives. Fails open.
pub fn load_ctx(input: &Value, env: &dyn Fn(&str) -> Option<String>, config_dir: &Path) -> Ctx {
    let mut ctx = Ctx {
        held: env("MASON_HELD"),
        ..Ctx::default()
    };
    if let Ok(n) = mason_daemon::config::load_nodes(config_dir) {
        ctx.coordinator_only = n.coordinator_only;
    }
    let dir = env("CLAUDE_PROJECT_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| input["cwd"].as_str().map(PathBuf::from));
    let Some(dir) = dir else { return ctx };
    let Ok(projects) = mason_daemon::config::load_projects(config_dir) else {
        return ctx;
    };
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let here = canon(&dir);
    let common = std::process::Command::new("git")
        .arg("-C")
        .arg(&dir)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
        .and_then(|c| c.parent().map(canon));
    let Some(p) = projects.iter().find(|p| {
        let root = canon(&p.path);
        here.starts_with(&root) || common.as_deref() == Some(root.as_path())
    }) else {
        return ctx;
    };
    // The session's own checkout may carry a newer `.mason/` than the registered path.
    let top = if here.starts_with(canon(&p.path)) {
        p.path.clone()
    } else {
        dir.clone()
    };
    let text = std::fs::read_to_string(top.join(".mason/mason.toml"))
        .or_else(|_| std::fs::read_to_string(p.path.join(".mason/mason.toml")))
        .unwrap_or_default();
    if let Ok((patterns, rewrite)) = parse_extension(&text) {
        ctx.patterns = patterns;
        ctx.rewrite = rewrite.map(|r| p.path.join(r));
        ctx.dir = Some(p.path.clone());
    }
    ctx
}

/// The words of each part of a command, from its tool on.
pub fn parts(command: &str) -> Vec<Vec<String>> {
    crate::guard::command_texts(command)
        .iter()
        .flat_map(|t| split_unquoted(t))
        .filter_map(|part: String| {
            let all: Vec<&str> = part.split_whitespace().collect();
            let w: Vec<String> = all[tool_start(&all)..]
                .iter()
                .map(|s| s.to_string())
                .collect();
            (!w.is_empty()).then_some(w)
        })
        .collect()
}

/// The class of one part (`words[0]` is the tool), or `None` when it takes no slot.
pub fn classify_part(words: &[String], patterns: &[Pattern]) -> Option<Class> {
    let tool = base_name(words.first()?);
    let rest = || words[1..].iter().map(String::as_str);
    for p in patterns {
        if p.words.len() <= words.len()
            && base_name(&words[0]) == base_name(&p.words[0])
            && words[1..p.words.len()] == p.words[1..]
        {
            return Some(p.class);
        }
    }
    let test = match tool {
        "cargo" => {
            let mut r = rest().filter(|w| !w.starts_with('+'));
            match r.next() {
                None => return Some(Class::Compile),
                Some(s) if CARGO_NO_COMPILE.contains(&s) => return None,
                Some("test") => true,
                Some("nextest") => matches!(r.next(), Some("run" | "r")),
                Some(_) => false,
            }
        }
        "swift" => rest().find(|w| !w.starts_with('-')) == Some("test"),
        "xcodebuild" => rest().any(|w| matches!(w, "test" | "test-without-building")),
        "gradle" | "gradlew" => rest().any(|w| {
            matches!(w, "test" | "check") || w.ends_with(":test") || w.ends_with(":check")
        }),
        "pytest" => true,
        t if WRAPPED.contains(&t) => false,
        _ => return None,
    };
    Some(if test {
        Class::TestSuite
    } else {
        Class::Compile
    })
}

/// Why this command must not run on this Mac, if so: a `*UITests` bundle would appear on its
/// screen (the `xcodebuild` shim's refusal).
pub fn ui_test_refusal(command: &str, parts: &[Vec<String>]) -> Option<String> {
    let runs_tests = parts.iter().any(|p| {
        base_name(&p[0]) == "xcodebuild"
            && p[1..]
                .iter()
                .any(|w| matches!(w.as_str(), "test" | "test-without-building"))
    });
    let ui = command
        .split_whitespace()
        .any(|w| w.contains("UITest") && !w.starts_with("-skip-testing"));
    (runs_tests && ui).then(|| {
        "refused: this would run a UI test bundle (*UITests) on this Mac, where it appears on the screen. UI tests never run here; file a task so MASON runs them where they can, or use `-skip-testing:<bundle>`".to_string()
    })
}

/// Why a build or test must not run here under `[nodes] coordinator_only` (#2198's words).
pub fn coordinator_refusal(class: Class) -> String {
    format!(
        "refused: this needs `{}`, whose limit is 0 here, and this Mac only coordinates ([nodes] coordinator_only). The command was not run. Get it run by filing a task (`mason task add`), or with `mason check` where it exists",
        class.name()
    )
}

/// Classes and counts, and whether the whole machine is asked for.
type Asked = (BTreeMap<String, u32>, bool);

/// What the `mason run` parts of a line will ask the queue for, and whether one asks for the
/// whole machine. The line's own request must hold all of it, or an inner run would wait for a
/// second slot while the line holds one, for ever when no slot is left. `Err` says why a part
/// waits for slots that cannot be taken in advance.
fn inner_runs(parts: &[Vec<String>]) -> Result<Option<Asked>, String> {
    let bare = |w: &str| w.trim_matches(['"', '\'']).to_string();
    let mut found = None;
    for p in parts {
        if base_name(&bare(&p[0])) != "mason" {
            continue;
        }
        let args: Vec<String> = p[1..]
            .iter()
            .take_while(|w| *w != "--")
            .map(|w| bare(w))
            .collect();
        let has = |f: &str| args.iter().any(|a| a == f);
        let waits = match args
            .iter()
            .find(|a| !a.starts_with('-'))
            .map(String::as_str)
        {
            Some("run") if !has("--pipeline") => {
                let (uses, exclusive): &mut Asked = found.get_or_insert_with(Default::default);
                let spec = args.iter().position(|a| a == "--needs");
                if let Some(Ok(more)) = spec.and_then(|i| args.get(i + 1)).map(|s| parse_needs(s)) {
                    for (class, n) in more {
                        let most = uses.entry(class).or_insert(0);
                        *most = n.max(*most);
                    }
                }
                *exclusive |= has("--exclusive");
                continue;
            }
            Some("run") => "mason run --pipeline",
            Some("hold") => "mason hold",
            Some("check") if !has("--explain") => "mason check",
            _ => continue,
        };
        return Err(format!(
            "refused: `{waits}` waits for its own queue slots, so it cannot share a command line with a build or test, which would hold a slot while it waits. Run them as separate commands"
        ));
    }
    Ok(found)
}

fn deny(reason: &str) -> Value {
    json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "deny",
        "permissionDecisionReason": reason,
    }})
}

fn rewrite_command(ctx: &Ctx, command: &str) -> String {
    use std::io::Write;
    let Some(script) = &ctx.rewrite else {
        return command.to_string();
    };
    let spawned = std::process::Command::new(script)
        .current_dir(ctx.dir.as_deref().unwrap_or(Path::new(".")))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = spawned else {
        return command.to_string();
    };
    if let Some(mut si) = child.stdin.take() {
        let _ = si.write_all(command.as_bytes());
    }
    match child.wait_with_output() {
        Ok(o) if o.status.success() => {
            let out = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if out.is_empty() {
                command.to_string()
            } else {
                out
            }
        }
        _ => command.to_string(),
    }
}

/// The hook's answer for `input`: a rewrite under `mason run`, a refusal, or `None` to leave
/// the command alone. `needs` is the class a build takes (`compile` unless `--needs` says).
pub fn run(input: &str, needs: &str, mason: &str, ctx: &Ctx) -> Option<Value> {
    let v: Value = serde_json::from_str(input).ok()?;
    if v["tool_name"].as_str() != Some("Bash") {
        return None;
    }
    let command = v["tool_input"]["command"].as_str()?;
    // A `mason` part takes no slot here: `mason run` queues for itself, and the others only
    // hold text (`mason task add --body "cargo test"`). The rest of the line is classified.
    let ps = parts(command);
    let classes: Vec<Class> = ps
        .iter()
        .filter_map(|p| classify_part(p, &ctx.patterns))
        .collect();
    if classes.is_empty() {
        return None;
    }
    if let Some(why) = ui_test_refusal(command, &ps) {
        return Some(deny(&why));
    }
    let class = if classes.contains(&Class::TestSuite) {
        Class::TestSuite
    } else {
        Class::Compile
    };
    if ctx.coordinator_only {
        return Some(deny(&coordinator_refusal(class)));
    }
    let mut need = match class {
        Class::TestSuite => "test-suite",
        Class::Compile => needs,
    }
    .to_string();
    let mut exclusive = "";
    match inner_runs(&ps) {
        Err(why) => return Some(deny(&why)),
        Ok(None) => {}
        Ok(Some((mut uses, whole))) => {
            for (class, n) in parse_needs(&need).unwrap_or_default() {
                let most = uses.entry(class).or_insert(0);
                *most = n.max(*most);
            }
            // What the session holds already is not asked for again, unless that is all of it
            // (then `mason run` runs the line directly).
            let held: Vec<&str> = ctx.held.as_deref().unwrap_or_default().split(',').collect();
            if uses.keys().any(|k| !held.contains(&k.as_str())) {
                uses.retain(|k, _| !held.contains(&k.as_str()));
            }
            need = uses
                .iter()
                .map(|(k, n)| match n {
                    1 => k.clone(),
                    n => format!("{k}={n}"),
                })
                .collect::<Vec<_>>()
                .join(",");
            if whole {
                exclusive = " --exclusive";
            }
        }
    }
    let run_cmd = rewrite_command(ctx, command);
    let mut input = v["tool_input"].clone();
    input["command"] = json!(format!(
        "{} run --needs {need}{exclusive} --origin hook -- bash -c {}",
        if mason
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c))
        {
            mason.to_string()
        } else {
            crate::resources::shell_quote(mason)
        },
        crate::resources::shell_quote(&run_cmd)
    ));
    Some(json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "allow",
        "permissionDecisionReason": "MASON: run through the shared build queue",
        "updatedInput": input,
    }}))
}

/// The Bash `PreToolUse` hook commands in a `.claude/settings.json` that are not MASON's.
pub fn foreign_bash_hooks(settings: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<Value>(settings) else {
        return vec![];
    };
    let mut out = vec![];
    for entry in v["hooks"]["PreToolUse"].as_array().into_iter().flatten() {
        let m = entry["matcher"].as_str().unwrap_or("");
        if !(m.is_empty() || m == "*" || m.split('|').any(|x| x.trim() == "Bash")) {
            continue;
        }
        for h in entry["hooks"].as_array().into_iter().flatten() {
            if let Some(c) = h["command"].as_str() {
                if !c.contains("hook bash") && !c.contains("hook guard") {
                    out.push(c.to_string());
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(c: &str) -> String {
        json!({"tool_name": "Bash", "tool_input": {"command": c}}).to_string()
    }
    fn cmd(v: &Value) -> String {
        v["hookSpecificOutput"]["updatedInput"]["command"]
            .as_str()
            .unwrap()
            .to_string()
    }
    fn decision(v: &Value) -> &str {
        v["hookSpecificOutput"]["permissionDecision"]
            .as_str()
            .unwrap()
    }

    fn classes(c: &str) -> Vec<Class> {
        parts(c)
            .iter()
            .filter_map(|w| classify_part(w, &[]))
            .collect()
    }

    #[test]
    fn here_document_text_is_not_a_command_unless_a_shell_reads_it() {
        assert!(classes("cat > s.sh <<'EOF'\ncargo test -p x\nEOF").is_empty());
        assert!(classes("python3 - <<'EOF'\nprint(\"cargo test\")\nEOF").is_empty());
        assert!(classes("bash <<'EOF'\ncargo test\nEOF").contains(&Class::TestSuite));
        assert!(classes("cat <<EOF\nx\nEOF\ncargo test").contains(&Class::TestSuite));
    }

    #[test]
    fn tests_queue_as_test_suite_and_builds_as_compile() {
        let c = Ctx::default();
        let t = run(&input("swift test"), "compile", "mason", &c).unwrap();
        assert!(
            cmd(&t).starts_with("mason run --needs test-suite "),
            "{}",
            cmd(&t)
        );
        let t = run(&input("cd x && cargo nextest run"), "compile", "mason", &c).unwrap();
        assert!(cmd(&t).contains("--needs test-suite"));
        let b = run(&input("cargo build"), "compile", "mason", &c).unwrap();
        assert!(cmd(&b).starts_with("mason run --needs compile "));
        assert!(run(&input("ls -la"), "compile", "mason", &c).is_none());
    }

    #[test]
    fn a_build_after_a_mason_command_is_queued() {
        let c = Ctx::default();
        let ask = |line: &str, c: &Ctx| run(&input(line), "compile", "mason", c);
        let needs = |line: &str, c: &Ctx| {
            let v = ask(line, c).unwrap_or_else(|| panic!("left alone: {line}"));
            let cmd = cmd(&v);
            let at = cmd.find("--needs ").unwrap() + 8;
            cmd[at..cmd.find(" --origin").unwrap()].to_string()
        };
        assert_eq!(needs("mason task show 5; cargo test", &c), "test-suite");
        assert_eq!(needs("mason resources && cargo build", &c), "compile");
        assert_eq!(needs("mason check --explain; cargo test", &c), "test-suite");
        // Text, and work that queues for itself, pass unchanged.
        for line in [
            "mason task show 5",
            "mason task add t --body \"cargo test\"",
            "mason task add t --body 'x; cargo test && make'",
            "mason task add t --body-file - <<'EOF'\ncargo test\nEOF",
            "mason run --needs compile -- cargo build",
            "cd x && mason run --needs compile -- bash -c 'cargo build && cargo test'",
            "mason check",
        ] {
            assert!(ask(line, &c).is_none(), "{line}");
        }
        // The line holds what an inner run asks for, so that run does not queue inside it.
        let line = "mason run --needs compile -- cargo build && cargo test";
        assert_eq!(needs(line, &c), "compile,test-suite");
        assert_eq!(
            needs(
                "cargo build && mason run --needs compile=3,gradle --exclusive -- make",
                &c
            ),
            "compile=3,gradle --exclusive"
        );
        // What the session holds is not asked for a second time.
        let holds = Ctx {
            held: Some("compile".into()),
            ..Default::default()
        };
        assert_eq!(needs(line, &holds), "test-suite");
        for line in [
            "mason check; cargo test",
            "mason hold --needs compile --pipeline p --label l && cargo build",
            "mason run --needs compile --pipeline p -- make; cargo build",
        ] {
            assert_eq!(decision(&ask(line, &c).unwrap()), "deny", "{line}");
        }
    }

    #[test]
    fn a_ui_test_run_is_refused_and_skipping_it_is_not() {
        let c = Ctx::default();
        for cmd in [
            "xcodebuild test -scheme AppUITests",
            "xcodebuild test -scheme App -only-testing:AppUITests/LoginTests",
        ] {
            let r = run(&input(cmd), "compile", "mason", &c).unwrap();
            assert_eq!(decision(&r), "deny", "{cmd}");
            assert!(r["hookSpecificOutput"]["permissionDecisionReason"]
                .as_str()
                .unwrap()
                .contains("UI test"));
        }
        for cmd in [
            "xcodebuild test -scheme App -skip-testing:AppUITests",
            "xcodebuild build-for-testing -scheme AppUITests",
        ] {
            assert_eq!(
                decision(&run(&input(cmd), "compile", "mason", &c).unwrap()),
                "allow",
                "{cmd}"
            );
        }
    }

    #[test]
    fn coordinator_only_refuses_builds_and_tests_but_not_reads() {
        let c = Ctx {
            coordinator_only: true,
            ..Default::default()
        };
        let r = run(&input("cargo build"), "compile", "mason", &c).unwrap();
        assert_eq!(decision(&r), "deny");
        let why = r["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap();
        assert!(
            why.contains("this Mac only coordinates") && why.contains("`compile`"),
            "{why}"
        );
        let r = run(&input("swift test"), "compile", "mason", &c).unwrap();
        assert!(r["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap()
            .contains("`test-suite`"));
        assert!(run(&input("cargo fmt --check"), "compile", "mason", &c).is_none());
        assert!(run(&input("ls"), "compile", "mason", &c).is_none());
    }

    #[test]
    fn the_extension_is_read_and_its_patterns_and_rewrite_apply() {
        let (patterns, rewrite) = parse_extension(
            "[hook.bash]\nrewrite = \".mason/scripts/x.sh\"\n[[hook.bash.pattern]]\nmatch = \"just build\"\nclass = \"compile\"\n[[hook.bash.pattern]]\nmatch = \"just check\"\nclass = \"test-suite\"\n",
        )
        .unwrap();
        assert_eq!(rewrite.as_deref(), Some(".mason/scripts/x.sh"));
        assert_eq!(patterns.len(), 2);
        let c = Ctx {
            patterns,
            ..Default::default()
        };
        let b = run(&input("just build all"), "compile", "mason", &c).unwrap();
        assert!(cmd(&b).starts_with("mason run --needs compile "));
        let t = run(&input("just check"), "compile", "mason", &c).unwrap();
        assert!(cmd(&t).starts_with("mason run --needs test-suite "));
        assert!(run(&input("just fmt"), "compile", "mason", &c).is_none());
        assert!(parse_extension(
            "[hook.bash]\n[[hook.bash.pattern]]\nmatch = \"x\"\nclass = \"huge\"\n"
        )
        .is_err());
        assert_eq!(parse_extension("[suite.a]\n").unwrap(), (vec![], None));
    }

    #[cfg(unix)]
    #[test]
    fn the_rewrite_script_gets_the_command_on_stdin() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let s = d.path().join("rw.sh");
        std::fs::write(&s, "#!/bin/sh\nread c\necho \"signed $c\"\n").unwrap();
        std::fs::set_permissions(&s, std::fs::Permissions::from_mode(0o755)).unwrap();
        let c = Ctx {
            rewrite: Some(s),
            dir: Some(d.path().into()),
            ..Default::default()
        };
        let r = run(&input("xcodebuild build"), "compile", "mason", &c).unwrap();
        assert!(
            cmd(&r).ends_with("'signed xcodebuild build'"),
            "{}",
            cmd(&r)
        );
        // A missing script leaves the command as it was.
        let c = Ctx {
            rewrite: Some(d.path().join("none")),
            ..Default::default()
        };
        assert!(cmd(&run(&input("make"), "compile", "mason", &c).unwrap()).ends_with("'make'"));
    }

    #[test]
    fn a_foreign_bash_hook_is_found() {
        let mine = r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"\"$HOME/.config/mason/bin/mason\" hook bash"}]}]}}"#;
        assert!(foreign_bash_hooks(mine).is_empty());
        let other = r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"python3 pipeline/hooks/heavy_wrap.py"}]},{"matcher":"Edit","hooks":[{"type":"command","command":"x"}]}]}}"#;
        assert_eq!(
            foreign_bash_hooks(other),
            vec!["python3 pipeline/hooks/heavy_wrap.py"]
        );
        assert!(foreign_bash_hooks("not json").is_empty());
    }
}
