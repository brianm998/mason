// SPDX-License-Identifier: GPL-3.0-or-later

//! A failed tool call, as the stream parsers report it (task 2273): which program a shell call
//! ran, its exit code and the error's first telling line. The daemon normalises these into a
//! signature and groups them across tasks; nothing here judges whether the error matters.

use mason_adapter_api::AgentEvent;

/// The most characters of an error line kept.
pub const LINE_MAX: usize = 300;

/// Words that mark the line of an output that says what went wrong.
const ERRORISH: [&str; 16] = [
    "error",
    "fail",
    "denied",
    "not found",
    "refused",
    "unauthorized",
    "forbidden",
    "not logged",
    "permission",
    "invalid",
    "cannot",
    "can't",
    "no such",
    "403",
    "not allowed",
    "missing",
];

/// Tokens that start a shell segment without being the program that did the work.
const SKIP: [&str; 9] = [
    "cd", "export", "set", "pushd", "popd", "source", ".", "unset", "true",
];

/// Tokens that wrap a program: the program is the token after them.
const WRAPPERS: [&str; 6] = ["sudo", "env", "time", "command", "exec", "nice"];

/// The program a shell command line ran: the first word of the first segment that is not a
/// `cd`, an `export` or an assignment, without its directory. `bash -c '...'` is looked into.
/// Empty when there is none.
pub fn program(command: &str) -> String {
    let mut cmd = command.replace("&&", "\n").replace("||", "\n");
    cmd = cmd.replace([';', '|'], "\n");
    for seg in cmd.lines() {
        let seg = seg.trim().trim_start_matches(['(', '{', '!']).trim();
        let mut words = seg.split_whitespace().peekable();
        while let Some(w) = words.next() {
            let is_assign = w.split_once('=').is_some_and(|(k, _)| {
                !k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || c == '_')
            });
            if is_assign || WRAPPERS.contains(&w) {
                continue;
            }
            if SKIP.contains(&w) {
                break;
            }
            let base = w.rsplit('/').next().unwrap_or(w);
            if matches!(base, "bash" | "sh" | "zsh") {
                if let Some(flag) = words.peek() {
                    if flag.starts_with('-') && flag.contains('c') {
                        words.next();
                        let rest: Vec<&str> = words.collect();
                        let inner = rest.join(" ");
                        let inner = inner.trim_matches(|c| c == '\'' || c == '"');
                        let p = program(inner);
                        return if p.is_empty() { base.to_string() } else { p };
                    }
                }
            }
            return base.trim_matches(|c| c == '\'' || c == '"').to_string();
        }
    }
    String::new()
}

/// The exit code an output names on a line of its own (`Exit code 69`), and the first line
/// that says what went wrong: the first one with an error word, else the first one not empty.
pub fn first_line(text: &str) -> (Option<i64>, String) {
    let mut exit = None;
    let mut first = None;
    let mut telling = None;
    for l in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(n) = l
            .strip_prefix("Exit code ")
            .and_then(|n| n.trim().parse::<i64>().ok())
        {
            if exit.is_none() {
                exit = Some(n);
            }
            continue;
        }
        if first.is_none() {
            first = Some(l);
        }
        let low = l.to_lowercase();
        if telling.is_none() && ERRORISH.iter().any(|w| low.contains(w)) {
            telling = Some(l);
            break;
        }
    }
    let line = telling.or(first).unwrap_or("");
    (exit, crate::claude::clip(line, LINE_MAX))
}

/// The event for one failed call. `command` is the shell command line, if the tool ran one;
/// `exit` an exit code the stream gave apart from the text.
pub fn event(tool: &str, command: Option<&str>, exit: Option<i64>, text: &str) -> AgentEvent {
    let (named, line) = first_line(text);
    AgentEvent::ToolError {
        tool: tool.to_string(),
        command: command.map(program).unwrap_or_default(),
        exit: exit.or(named),
        line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_skips_cd_assignments_and_wrappers() {
        assert_eq!(program("gh auth status"), "gh");
        assert_eq!(
            program("cd /x/y && FOO=1 /opt/local/bin/gh pr view 3"),
            "gh"
        );
        assert_eq!(
            program("sudo env A=b xcodebuild test -scheme X"),
            "xcodebuild"
        );
        assert_eq!(program("bash -lc 'mason task show 3'"), "mason");
        assert_eq!(program("cd /tmp"), "");
        assert_eq!(program("  "), "");
    }

    #[test]
    fn the_first_line_names_the_exit_code_and_the_error() {
        let (exit, line) =
            first_line("Exit code 1\nchecking hosts\nYou are not logged into any GitHub hosts.\n");
        assert_eq!(exit, Some(1));
        assert_eq!(line, "You are not logged into any GitHub hosts.");
        let (exit, line) = first_line("just one line\nand another");
        assert_eq!(exit, None);
        assert_eq!(line, "just one line");
    }
}
