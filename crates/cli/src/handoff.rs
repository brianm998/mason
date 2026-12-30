// SPDX-License-Identifier: GPL-3.0-or-later

use serde_json::Value;
use std::process::Command;

const NO_APP: i32 = 3;

trait Opener {
    fn handles(&self, scheme: &str) -> bool;
    fn open(&self, link: &str) -> bool;
    fn desktop(&self, folder: &str, argv: &[&str]) -> Result<(), String>;
}

struct System;

impl Opener for System {
    fn handles(&self, scheme: &str) -> bool {
        #[cfg(target_os = "macos")]
        let result = Command::new("/usr/bin/osascript").args(["-l", "JavaScript", "-e",
            "ObjC.import('AppKit'); function run(a) { return !!$.NSWorkspace.sharedWorkspace.URLForApplicationToOpenURL($.NSURL.URLWithString(a[0])).isNil() ? 'missing' : 'found' }",
            &format!("{scheme}://")]).output().map(|o| o.status.success() && o.stdout.starts_with(b"found"));
        #[cfg(windows)]
        let result = Command::new("reg")
            .args(["query", &format!("HKCR\\{scheme}"), "/v", "URL Protocol"])
            .output()
            .map(|o| o.status.success());
        #[cfg(all(unix, not(target_os = "macos")))]
        let result = Command::new("xdg-mime")
            .args(["query", "default", &format!("x-scheme-handler/{scheme}")])
            .output()
            .map(|o| o.status.success() && !o.stdout.trim_ascii().is_empty());
        result.unwrap_or(false)
    }

    fn open(&self, link: &str) -> bool {
        #[cfg(target_os = "macos")]
        let mut cmd = Command::new("/usr/bin/open");
        #[cfg(windows)]
        let mut cmd = {
            let mut c = Command::new("rundll32.exe");
            c.arg("url.dll,FileProtocolHandler");
            c
        };
        #[cfg(all(unix, not(target_os = "macos")))]
        let mut cmd = Command::new("xdg-open");
        cmd.arg(link).status().is_ok_and(|s| s.success())
    }

    #[cfg(target_os = "macos")]
    fn desktop(&self, folder: &str, argv: &[&str]) -> Result<(), String> {
        // BSD script gives the command a PTY, execs argv directly and returns its exit status.
        let out = Command::new("/usr/bin/script")
            .args(["-q", "/dev/null"])
            .args(argv)
            .current_dir(folder)
            .output()
            .map_err(|e| e.to_string())?;
        if out.status.success() {
            return Ok(());
        }
        let output = String::from_utf8_lossy(&out.stdout);
        Err(if output.contains("signing in") {
            "Claude requires signing in".into()
        } else {
            format!("claude --desktop failed ({})", out.status)
        })
    }

    #[cfg(not(target_os = "macos"))]
    fn desktop(&self, _: &str, _: &[&str]) -> Result<(), String> {
        Err("Claude desktop resume requires macOS".into())
    }
}

fn encode(value: &str) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            write!(out, "%{b:02X}").unwrap();
        }
    }
    out
}

/// Open the answer's session in the app: the exit code, and whether the app resumed the agent's
/// own session (so it was given no prompt).
pub fn run(answer: &Value) -> (i32, bool) {
    launch(answer, mason_platform::host::name().as_deref(), &System)
}

/// The line `mason session handoff --json` prints: the daemon's answer, and whether it resumed.
pub fn report(answer: &Value, code: i32, resumed: bool) -> Value {
    let mut out = answer.clone();
    out["opened"] = Value::Bool(code == 0);
    out["resumed"] = Value::Bool(resumed);
    out
}

fn launch(answer: &Value, host: Option<&str>, opener: &impl Opener) -> (i32, bool) {
    let field = |key: &str| answer[key].as_str().unwrap_or_default();
    if field("host").is_empty() || host != Some(field("host")) {
        eprintln!(
            "This folder is on another host. Run the handoff on {}.",
            field("host")
        );
        return (1, false);
    }
    let provider = field("provider");
    if !matches!(provider, "claude" | "codex") || !opener.handles(provider) {
        eprintln!("No local app is registered for {provider}. Use the terminal instead.");
        return (NO_APP, false);
    }
    let folder = field("folder");
    let prompt = encode(field("prompt"));
    // A thread link resumes; so does `claude --desktop --resume`, which returns early.
    let resumed = provider == "codex" && answer["session"].is_string();
    let link = match (provider, answer["session"].as_str()) {
        ("codex", Some(id)) => format!("codex://threads/{}", encode(id)),
        ("codex", None) => format!(
            "codex://threads/new?path={}&prompt={prompt}",
            encode(folder)
        ),
        (_, session) => {
            if let Some(id) = session {
                match opener.desktop(folder, &["claude", "--desktop", "--resume", id]) {
                    Ok(()) => return (0, true),
                    Err(e) => eprintln!("{e}. Opening a new Claude session with the brief."),
                }
            }
            format!("claude://code/new?folder={}&q={prompt}", encode(folder))
        }
    };
    if opener.open(&link) {
        (0, resumed)
    } else {
        eprintln!("Could not open the {provider} app. Use the terminal instead.");
        (NO_APP, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        no_app: bool,
        desktop_fails: bool,
        calls: RefCell<Vec<Vec<String>>>,
    }

    impl Opener for Fake {
        fn handles(&self, _: &str) -> bool {
            !self.no_app
        }
        fn open(&self, link: &str) -> bool {
            self.calls
                .borrow_mut()
                .push(vec!["open".into(), link.into()]);
            true
        }
        fn desktop(&self, folder: &str, argv: &[&str]) -> Result<(), String> {
            let mut call = vec![folder.to_string()];
            call.extend(argv.iter().map(|a| a.to_string()));
            self.calls.borrow_mut().push(call);
            if self.desktop_fails {
                Err("Claude requires signing in".into())
            } else {
                Ok(())
            }
        }
    }

    fn answer(provider: &str, session: Option<&str>) -> Value {
        json!({"provider": provider, "session": session, "host": "here",
            "folder": "/w/a b&c=d?é", "prompt": "Read x & go #1"})
    }

    fn run_with(fake: Fake, answer: &Value) -> (i32, Vec<Vec<String>>) {
        let (code, _) = launch(answer, Some("here"), &fake);
        (code, fake.calls.into_inner())
    }

    const FOLDER: &str = "%2Fw%2Fa%20b%26c%3Dd%3F%C3%A9";
    const PROMPT: &str = "Read%20x%20%26%20go%20%231";

    #[test]
    fn claude_resumes_on_the_desktop_and_a_new_chat_is_a_link() {
        let (code, calls) = run_with(Fake::default(), &answer("claude", Some("abc")));
        assert_eq!(code, 0);
        assert_eq!(
            calls,
            [["/w/a b&c=d?é", "claude", "--desktop", "--resume", "abc"]]
        );
        let (code, calls) = run_with(Fake::default(), &answer("claude", None));
        assert_eq!(code, 0);
        let link = format!("claude://code/new?folder={FOLDER}&q={PROMPT}");
        assert_eq!(calls, [vec!["open".to_string(), link]]);
    }

    #[test]
    fn codex_opens_its_thread_or_a_new_one() {
        let (code, calls) = run_with(Fake::default(), &answer("codex", Some("a/b")));
        assert_eq!(code, 0);
        assert_eq!(calls, [["open", "codex://threads/a%2Fb"]]);
        let (code, calls) = run_with(Fake::default(), &answer("codex", None));
        assert_eq!(code, 0);
        let link = format!("codex://threads/new?path={FOLDER}&prompt={PROMPT}");
        assert_eq!(calls, [vec!["open".to_string(), link]]);
    }

    #[test]
    fn a_failed_claude_resume_opens_the_new_session_link() {
        let fake = Fake {
            desktop_fails: true,
            ..Fake::default()
        };
        let (code, calls) = run_with(fake, &answer("claude", Some("abc")));
        assert_eq!(code, 0);
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!(
            calls[1][1],
            format!("claude://code/new?folder={FOLDER}&q={PROMPT}")
        );
    }

    #[test]
    fn a_missing_app_or_provider_has_its_own_exit_code() {
        let fake = Fake {
            no_app: true,
            ..Fake::default()
        };
        assert_eq!(run_with(fake, &answer("codex", None)), (NO_APP, vec![]));
        let other = answer("opencode", None);
        assert_eq!(run_with(Fake::default(), &other), (NO_APP, vec![]));
    }

    #[test]
    fn a_folder_on_another_host_is_refused() {
        let fake = Fake::default();
        assert_eq!(launch(&answer("codex", None), Some("there"), &fake).0, 1);
        assert_eq!(launch(&answer("codex", None), None, &fake).0, 1);
        assert!(fake.calls.into_inner().is_empty());
    }

    #[test]
    fn only_a_resumed_session_is_reported_as_resumed() {
        let resumed = |fake: Fake, a: &Value| launch(a, Some("here"), &fake);
        let fails = || Fake {
            desktop_fails: true,
            ..Fake::default()
        };
        let claude = answer("claude", Some("abc"));
        assert_eq!(resumed(Fake::default(), &claude), (0, true));
        assert_eq!(resumed(fails(), &claude), (0, false));
        assert_eq!(
            resumed(Fake::default(), &answer("claude", None)),
            (0, false)
        );
        assert_eq!(
            resumed(Fake::default(), &answer("codex", Some("a"))),
            (0, true)
        );
        let out = report(&claude, NO_APP, false);
        assert_eq!(out["folder"], claude["folder"]);
        assert_eq!(
            (&out["opened"], &out["resumed"]),
            (&json!(false), &json!(false))
        );
    }
}
