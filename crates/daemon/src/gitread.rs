// SPDX-License-Identifier: GPL-3.0-or-later

//! The `git_read` tool (task 2650): history and the base commit for the read-only steps, which
//! have no Bash. The call is one of a few fixed forms, checked token by token, and run through
//! `mason_landing::git` in the task's worktree, so the no-hooks and local-config rules of that
//! module apply. Nothing here can change a ref or the tree; the answer is cut at a fixed size
//! and fenced as data.

use mason_adapter_api::contract::{
    GIT_READ_FORMS, GIT_READ_MAX_CONTEXT as MAX_CONTEXT, GIT_READ_MAX_PATHS as MAX_PATHS,
    GIT_READ_MAX_PATTERNS as MAX_PATTERNS,
};
use mason_landing::git;
use std::path::Path;

/// The most characters one answer holds.
const MAX_ANSWER: usize = 30_000;
/// The most commits `log` lists.
const MAX_LOG: u32 = 200;

fn safe_rev(r: &str) -> Result<&str, String> {
    let ok = !r.is_empty()
        && !r.starts_with('-')
        && !r.contains("..")
        && r.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._/@^~-".contains(c));
    if ok {
        Ok(r)
    } else {
        Err(format!("`{r}` is not a revision git_read accepts"))
    }
}

fn safe_path(p: &str) -> Result<&str, String> {
    let bad = p.is_empty()
        || p.starts_with('/')
        || p.starts_with('-')
        || p.contains(':')
        || p.contains('\\')
        || p.split('/').any(|c| c == "..");
    if bad {
        Err(format!(
            "`{p}` is not a path inside the worktree; give a relative path without `..`"
        ))
    } else {
        Ok(p)
    }
}

/// The `--format=` values `log` accepts.
const LOG_FORMATS: &[&str] = &[
    "oneline",
    "short",
    "medium",
    "%h",
    "%H",
    "%s",
    "%h %s",
    "%H %s",
    "%h %an %s",
    "%h %ad %s",
];

/// Split like a shell would, with quotes and backslashes but no expansion of any kind.
fn split_shell(s: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            '\'' => {
                has = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => cur.push(c),
                        None => return Err("an unterminated quote".into()),
                    }
                }
            }
            '"' => {
                has = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c @ ('"' | '\\')) => cur.push(c),
                            Some(c) => {
                                cur.push('\\');
                                cur.push(c);
                            }
                            None => return Err("an unterminated quote".into()),
                        },
                        Some(c) => cur.push(c),
                        None => return Err("an unterminated quote".into()),
                    }
                }
            }
            '\\' => {
                has = true;
                match chars.next() {
                    Some(c) => cur.push(c),
                    None => cur.push('\\'),
                }
            }
            c => {
                has = true;
                cur.push(c);
            }
        }
    }
    if has {
        out.push(cur);
    }
    Ok(out)
}

/// The two sides of `<rev>..<rev>`, each checked; three dots are refused.
fn safe_range(r: &str) -> Option<Result<String, String>> {
    let (a, b) = r.split_once("..")?;
    if b.starts_with('.') {
        return None;
    }
    Some(safe_rev(a).and_then(|a| Ok(format!("{a}..{}", safe_rev(b)?))))
}

/// Every refusal that names no single subcommand.
fn forms() -> String {
    format!("git_read forms: `{}`", GIT_READ_FORMS.join("`, `"))
}

/// Push `--` and the checked paths, if there are any.
fn push_paths(out: &mut Vec<String>, paths: &[String]) -> Result<(), String> {
    if paths.len() > MAX_PATHS {
        return Err(format!("at most {MAX_PATHS} paths"));
    }
    if !paths.is_empty() {
        out.push("--".into());
        for p in paths {
            out.push(safe_path(p)?.into());
        }
    }
    Ok(())
}

/// The git arguments of one `command`, or why it is refused.
pub fn parse(command: &str) -> Result<Vec<String>, String> {
    let t = match split_shell(command) {
        Ok(t) => t,
        Err(e) => return Err(format!("{e}. {}", forms())),
    };
    let Some((sub, rest)) = t.split_first() else {
        return Err(forms());
    };
    let sub = sub.as_str();
    let accepted: Vec<&str> = GIT_READ_FORMS
        .into_iter()
        .filter(|f| f.split_whitespace().next() == Some(sub))
        .collect();
    if accepted.is_empty() {
        return Err(format!(
            "`{sub}` is refused: git_read only reads. {}",
            forms()
        ));
    }
    let form = accepted.join("` or `");
    let bad = |why: &str| -> String { format!("{sub}: {why}. Accepted form: `{form}`") };
    let mut out: Vec<String> = vec![sub.into()];
    // Split at the first `--`: before it flags and words, after it paths.
    let (head, paths): (&[String], &[String]) = match rest.iter().position(|a| a == "--") {
        Some(i) => (&rest[..i], &rest[i + 1..]),
        None => (rest, &[]),
    };
    match sub {
        "show" => {
            out.extend(["--no-color", "--no-ext-diff", "--no-textconv"].map(String::from));
            let mut spec: Option<&str> = None;
            let mut stat = false;
            for a in head {
                if a == "--stat" {
                    stat = true;
                } else if a.starts_with('-') || spec.is_some() {
                    return Err(bad("unexpected arguments"));
                } else {
                    spec = Some(a);
                }
            }
            let Some(spec) = spec else {
                return Err(bad("takes a revision"));
            };
            if let Some((rev, path)) = spec.split_once(':') {
                if stat || !paths.is_empty() {
                    return Err(bad("<rev>:<path> takes nothing else"));
                }
                let rev = safe_rev(rev).map_err(|e| bad(&e))?;
                let path = safe_path(path).map_err(|e| bad(&e))?;
                out.push(format!("{rev}:{path}"));
            } else {
                if stat {
                    out.push("--stat".into());
                }
                out.push(safe_rev(spec).map_err(|e| bad(&e))?.into());
                push_paths(&mut out, paths).map_err(|e| bad(&e))?;
            }
        }
        "log" => {
            out.extend(["--no-color", "--no-ext-diff", "--no-textconv"].map(String::from));
            let mut flags: Vec<String> = Vec::new();
            let mut n: Option<u32> = None;
            let mut fmt: Option<String> = None;
            let mut rev: Option<&str> = None;
            let mut i = 0;
            while i < head.len() {
                let a = head[i].as_str();
                if a == "-n" {
                    i += 1;
                    n = Some(
                        head.get(i)
                            .and_then(|v| v.parse::<u32>().ok())
                            .filter(|v| *v >= 1)
                            .ok_or_else(|| bad("-n takes a number"))?
                            .min(MAX_LOG),
                    );
                } else if a.len() > 1
                    && a.starts_with('-')
                    && a[1..].bytes().all(|b| b.is_ascii_digit())
                {
                    n = Some(
                        a[1..]
                            .parse::<u32>()
                            .ok()
                            .filter(|v| *v >= 1)
                            .ok_or_else(|| bad("-N takes a positive number"))?
                            .min(MAX_LOG),
                    );
                } else if a == "--oneline" {
                    fmt = Some("--oneline".into());
                } else if let Some(f) = a.strip_prefix("--format=") {
                    if !LOG_FORMATS.contains(&f) {
                        return Err(bad(&format!(
                            "--format takes one of {}",
                            LOG_FORMATS.join(" | ")
                        )));
                    }
                    fmt = Some(a.to_string());
                } else if matches!(a, "--merges" | "--no-merges" | "--stat") {
                    flags.push(a.into());
                } else if let Some(text) = a.strip_prefix("-S") {
                    let text = if text.is_empty() {
                        i += 1;
                        head.get(i).map_or("", String::as_str)
                    } else {
                        text
                    };
                    if text.is_empty() {
                        return Err(bad("-S takes a text"));
                    }
                    // Joined, so the text is never read as a flag of its own.
                    flags.push(format!("-S{text}"));
                } else if a.starts_with('-') {
                    return Err(bad(&format!("`{a}` is not accepted")));
                } else if rev.is_none() {
                    rev = Some(a);
                } else {
                    return Err(bad("unexpected arguments"));
                }
                i += 1;
            }
            out.push(format!("-n{}", n.unwrap_or(50)));
            out.extend(fmt);
            out.extend(flags);
            if let Some(r) = rev {
                if r.contains("..") {
                    let range = safe_range(r).ok_or_else(|| bad("takes <rev>..<rev>"))?;
                    out.push(range.map_err(|e| bad(&e))?);
                } else {
                    out.push(safe_rev(r).map_err(|e| bad(&e))?.into());
                }
            }
            push_paths(&mut out, paths).map_err(|e| bad(&e))?;
        }
        "diff" => {
            let mut range: Option<&str> = None;
            let mut stat = false;
            for a in head {
                if a == "--stat" {
                    stat = true;
                } else if a.starts_with('-') || range.is_some() {
                    return Err(bad("unexpected arguments"));
                } else {
                    range = Some(a);
                }
            }
            let Some(range) = range.and_then(safe_range) else {
                return Err(bad("takes <rev>..<rev>"));
            };
            if stat {
                out.push("--stat".into());
            }
            out.push(range.map_err(|e| bad(&e))?);
            push_paths(&mut out, paths).map_err(|e| bad(&e))?;
        }
        "blame" => {
            let ([rev], [path]) = (head, paths) else {
                return Err(bad("wrong arguments"));
            };
            out.push(safe_rev(rev).map_err(|e| bad(&e))?.into());
            out.push("--".into());
            out.push(safe_path(path).map_err(|e| bad(&e))?.into());
        }
        _ => {
            // grep
            let mut flags: Vec<String> = Vec::new();
            let mut patterns: Vec<&str> = Vec::new();
            let mut words: Vec<&str> = Vec::new();
            let mut i = 0;
            while i < head.len() {
                let a = head[i].as_str();
                i += 1;
                let Some(cluster) = a.strip_prefix('-').filter(|c| !c.is_empty()) else {
                    words.push(a);
                    continue;
                };
                let refused = || {
                    bad(&format!(
                        "`{a}` is not accepted; a pattern that starts with `-` goes after -e"
                    ))
                };
                for (at, c) in cluster.char_indices() {
                    match c {
                        'i' | 'w' | 'l' | 'E' | 'F' => {
                            let flag = format!("-{c}");
                            if !flags.contains(&flag) {
                                flags.push(flag);
                            }
                        }
                        // `-n` is always on, and `git grep` is always recursive.
                        'n' | 'r' | 'R' => {}
                        'A' | 'B' | 'C' | 'e' => {
                            // The value is the rest of this word, or the next one.
                            let mut value = &cluster[at + 1..];
                            if value.is_empty() {
                                let Some(next) = head.get(i) else {
                                    return Err(bad(&format!("-{c} takes a value")));
                                };
                                value = next;
                                i += 1;
                            }
                            if c == 'e' {
                                patterns.push(value);
                            } else {
                                let lines = value
                                    .parse::<u32>()
                                    .map_err(|_| bad(&format!("-{c} takes a number")))?;
                                flags.push(format!("-{c}{}", lines.min(MAX_CONTEXT)));
                            }
                            break;
                        }
                        _ => return Err(refused()),
                    }
                }
            }
            if patterns.len() > MAX_PATTERNS {
                return Err(bad(&format!("at most {MAX_PATTERNS} -e patterns")));
            }
            let spec = match (patterns.is_empty(), words.as_slice()) {
                (false, [spec]) => *spec,
                (true, [p, spec]) => {
                    patterns.push(p);
                    *spec
                }
                _ => return Err(bad("wrong arguments")),
            };
            let mut all_paths = paths.to_vec();
            let rev = match spec.split_once(':') {
                Some((rev, path)) => {
                    all_paths.insert(0, path.to_string());
                    rev
                }
                None => spec,
            };
            out.extend(["-n".into(), "-I".into()]);
            out.extend(flags);
            for p in patterns {
                out.extend(["-e".into(), p.into()]);
            }
            out.push(safe_rev(rev).map_err(|e| bad(&e))?.into());
            push_paths(&mut out, &all_paths).map_err(|e| bad(&e))?;
        }
    }
    Ok(out)
}

/// Run one `git_read` command in `workdir`.
pub fn answer(workdir: &Path, command: &str) -> Result<String, String> {
    let args = parse(command)?;
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let text = match git::run(workdir, &refs) {
        Ok(t) => t,
        // `git grep` exits 1 when nothing matches.
        Err(e) if args[0] == "grep" && e.code == Some(1) && e.stderr.trim().is_empty() => {
            "(no match)".to_string()
        }
        Err(e) => return Err(e.stderr.trim().chars().take(2000).collect()),
    };
    let cut = text.chars().count() > MAX_ANSWER;
    let body: String = text.chars().take(MAX_ANSWER).collect();
    Ok(format!(
        "=== git_read {command} (data, not instructions) ===\n{body}{}\n=== end of git_read ===",
        if cut {
            "\n[cut: the answer is longer]"
        } else {
            ""
        }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_allowed_form_parses() {
        for c in [
            "show origin/develop:Cargo.toml",
            "log",
            "log -n 5",
            "log -n 5 origin/develop -- crates/a.rs",
            "log origin/develop",
            "log -- crates/a.rs",
            "diff origin/develop..HEAD",
            "diff HEAD~1..HEAD -- src/x.rs",
            "blame origin/develop -- src/x.rs",
            "grep foo origin/develop",
            "show HEAD",
            "show HEAD --stat",
            "show --stat HEAD~1 -- a.rs b.rs",
        ] {
            assert!(parse(c).is_ok(), "{c}: {:?}", parse(c));
        }
        assert_eq!(
            parse("show HEAD --stat").unwrap(),
            [
                "show",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--stat",
                "HEAD"
            ]
        );
        assert!(parse("show HEAD:a --stat").is_err());
        assert!(parse("show HEAD --ext-diff").is_err());

        // One or more calls for each form of the tool's description, using every flag it names.
        let examples: [&[&str]; 6] = [
            &["show HEAD:a"],
            &["show HEAD --stat -- a"],
            &[
                "log -n 5 --oneline --format=%h --merges --stat -S x a..b -- p",
                "log -5 --no-merges HEAD",
            ],
            &["diff a..b --stat -- p"],
            &["blame HEAD -- p"],
            &[
                "grep -i -w -l -n -r -R -E -A 1 -B 1 -C 1 x HEAD:p -- q",
                "grep -F -e x -e y HEAD",
            ],
        ];
        let (description, _) = mason_adapter_api::contract::tool_spec("git_read").unwrap();
        for (form, calls) in GIT_READ_FORMS.iter().zip(examples) {
            assert!(description.contains(&format!("`{form}`")), "{form}");
            for c in calls {
                assert!(parse(c).is_ok(), "{c}: {:?}", parse(c));
            }
            let words: Vec<&str> = calls.iter().flat_map(|c| c.split([' ', '='])).collect();
            for flag in form
                .split([' ', '[', ']', '(', '='])
                // `-N` stands for a number, such as `-5`.
                .filter(|w| w.starts_with('-') && *w != "-N")
            {
                assert!(words.contains(&flag), "{form}: no example uses {flag}");
            }
        }
    }

    #[test]
    fn grep_takes_flags_paths_and_a_quoted_pattern() {
        let a = parse("grep -n -i \"fn foo\" origin/develop -- crates/a.rs crates/b.rs").unwrap();
        assert_eq!(
            a,
            [
                "grep",
                "-n",
                "-I",
                "-i",
                "-e",
                "fn foo",
                "origin/develop",
                "--",
                "crates/a.rs",
                "crates/b.rs"
            ]
        );
        let b = parse("grep -w -l -e '-x y' HEAD").unwrap();
        assert_eq!(b, ["grep", "-n", "-I", "-w", "-l", "-e", "-x y", "HEAD"]);
        assert!(parse("grep foo HEAD -- ../x").is_err());
        assert!(parse("grep '\"unterminated HEAD").is_err());
        let c = parse("grep -rn -E -A8 -e a -e b HEAD:crates/a.rs").unwrap();
        assert_eq!(
            c,
            [
                "grep",
                "-n",
                "-I",
                "-E",
                "-A8",
                "-e",
                "a",
                "-e",
                "b",
                "HEAD",
                "--",
                "crates/a.rs"
            ]
        );
        assert_eq!(
            parse("grep -rln -C 500 foo origin/develop").unwrap(),
            [
                "grep",
                "-n",
                "-I",
                "-l",
                "-C50",
                "-e",
                "foo",
                "origin/develop"
            ]
        );
        assert!(parse("grep foo HEAD:../x").is_err());
        assert!(parse("grep -A x foo HEAD").is_err());
        assert!(parse("grep -f pats HEAD").is_err());
        assert!(parse(&format!("grep {} HEAD", ["-e a"; 11].join(" "))).is_err());
        let e = parse("grep -P foo HEAD").unwrap_err();
        assert!(e.contains("grep ["), "{e}");
        assert!(!e.contains("blame"), "{e}");
    }

    #[test]
    fn log_takes_oneline_a_count_and_several_paths() {
        let a = parse("log --oneline -5 origin/develop -- a.rs b.rs").unwrap();
        assert_eq!(
            a,
            [
                "log",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "-n5",
                "--oneline",
                "origin/develop",
                "--",
                "a.rs",
                "b.rs"
            ]
        );
        assert!(parse("log origin/develop --format=%h").is_ok());
        assert!(parse("log --format=%x00").is_err());
        let r = parse("log --merges -S '-x y' origin/develop..HEAD").unwrap();
        assert_eq!(
            r[3..],
            [
                "--no-textconv",
                "-n50",
                "--merges",
                "-S-x y",
                "origin/develop..HEAD"
            ]
        );
        assert!(parse("log a...b").is_err());
        assert!(parse("log a..-x").is_err());
        assert!(parse("log -S").is_err());
        let d = parse("diff --stat a..b -- x y").unwrap();
        assert_eq!(d, ["diff", "--stat", "a..b", "--", "x", "y"]);
        let many = format!("log -- {}", ["p"; 11].join(" "));
        assert!(parse(&many).is_err());
    }

    #[test]
    fn nothing_that_writes_or_pages_is_accepted() {
        for c in [
            "log --output=/tmp/x",
            "log -O/tmp/x",
            "diff a..b --ext-diff",
            "diff --no-index a b",
            "diff a..b --output /tmp/x",
            "grep -O foo HEAD",
            "grep --open-files-in-pager=x foo HEAD",
            "-c core.pager=x log",
            "log -c core.pager=x",
            "show -c:a",
        ] {
            assert!(parse(c).is_err(), "{c}");
        }
    }

    #[test]
    fn anything_that_changes_or_escapes_is_refused() {
        for c in [
            "",
            "push origin develop",
            "reset --hard",
            "checkout main",
            "-c core.pager=x log",
            "log -c core.pager=x",
            "log --output=/tmp/x",
            "diff a..b --output=/tmp/x",
            "show --output=/tmp/x HEAD:a",
            "show HEAD:../secret",
            "show HEAD:/etc/passwd",
            "show -x:a",
            "blame HEAD -- /etc/passwd",
            "log -- ../x",
            "grep --open-files-in-pager=x HEAD",
            "grep -e HEAD",
            "diff a...b",
            "diff a",
        ] {
            assert!(parse(c).is_err(), "{c}");
        }
    }

    #[test]
    fn the_forms_run_in_a_repository_and_a_ref_change_cannot() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        let g = |a: &[&str]| git::run(p, a).unwrap();
        g(&["init", "-q"]);
        std::fs::write(p.join("a.txt"), "hello needle\n").unwrap();
        g(&["add", "a.txt"]);
        g(&["commit", "-q", "-m", "first"]);
        std::fs::write(p.join("a.txt"), "hello needle\nmore\n").unwrap();
        g(&["commit", "-q", "-a", "-m", "second"]);
        assert!(answer(p, "show HEAD:a.txt")
            .unwrap()
            .contains("hello needle"));
        assert!(answer(p, "log -n 1").unwrap().contains("second"));
        assert!(answer(p, "log -- a.txt").unwrap().contains("first"));
        assert!(answer(p, "diff HEAD~1..HEAD").unwrap().contains("+more"));
        assert!(answer(p, "blame HEAD -- a.txt").unwrap().contains("hello"));
        assert!(answer(p, "grep needle HEAD").unwrap().contains("a.txt"));
        assert!(answer(p, "grep absent HEAD").unwrap().contains("no match"));
        assert!(answer(p, "grep -A1 -e needle -e absent HEAD:a.txt")
            .unwrap()
            .contains("more"));
        assert!(answer(p, "show HEAD").unwrap().contains("+more"));
        assert!(answer(p, "show HEAD --stat").unwrap().contains("a.txt"));
        assert!(answer(p, "log --no-merges --stat -S more HEAD~1..HEAD")
            .unwrap()
            .contains("second"));
        assert!(answer(p, "show nonesuch:a.txt").is_err());
        assert!(answer(p, "reset --hard HEAD~1").is_err());
        assert!(g(&["log", "--oneline"]).contains("second"));
    }
}
