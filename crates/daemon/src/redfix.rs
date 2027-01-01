// SPDX-License-Identifier: GPL-3.0-or-later

//! Which tasks fix a red on the base: develop, its CI, or a release build.
//!
//! Every route that files a fix for a red (the red-develop watch, the base checks, the CI
//! watch, landing's base-red filers, the release-fix loop) writes one marker line into the
//! task's body: `mason-red-fix: <signature>`. The signature names the red (its check and the
//! commit it was seen at), so routes that meet the same red find the open task again instead of
//! filing another. Everything that treats a red fix differently (admission, scheduling,
//! landing) asks [`is_red_fix`] and nothing else.
//!
//! Tasks filed before the marker existed are still known by their titles.

use crate::scope::REGRESSION_FILE;
use mason_core::{ProjectId, Task};
use mason_landing::git;
use std::path::Path;

/// The marker that starts the line.
pub const MARK: &str = "mason-red-fix:";

/// The marker line for a red with this signature.
pub fn mark_line(signature: &str) -> String {
    format!("{MARK} {}", signature.trim())
}

/// The signature a body's marker names, if it has one.
pub fn signature_of(body: &str) -> Option<&str> {
    body.lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix(MARK))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// The signature of a red: its check (a suite, or a CI workflow) and the base commit it was seen
/// at, as ten hex characters: `cargo-workspace@0123456789`.
pub fn signature(check: &str, sha: &str) -> String {
    let sha = sha.trim();
    format!("{}@{}", check.trim(), sha.get(..10).unwrap_or(sha))
}

/// The signature of a red release build: `release:<train>@<build>`.
pub fn release_signature(train: &str, build: &str) -> String {
    format!("release:{}@{}", train.trim(), build.trim())
}

/// The open task of `project` that carries `signature` (the oldest one), if any.
pub fn open_task<'a>(
    tasks: impl IntoIterator<Item = &'a Task>,
    project: ProjectId,
    signature: &str,
) -> Option<&'a Task> {
    tasks
        .into_iter()
        .filter(|t| t.project == project && !t.state.is_terminal())
        .filter(|t| signature_of(&t.body) == Some(signature))
        .min_by_key(|t| t.id.0)
}

/// `body` with each of `lines` added once, at the end; `None` when all are in it already.
pub fn with_lines(body: &str, lines: &[String]) -> Option<String> {
    let have: Vec<&str> = body.lines().map(str::trim_end).collect();
    let mut new: Vec<&str> = vec![];
    for l in lines {
        let l = l.trim_end();
        if !l.is_empty() && !have.contains(&l) && !new.contains(&l) {
            new.push(l);
        }
    }
    if new.is_empty() {
        return None;
    }
    Some(format!("{}\n\n{}\n", body.trim_end(), new.join("\n")))
}

/// Add `lines` to the open task `task` once each. Title and priority stay: joining never
/// lowers a priority.
pub fn join(d: &std::sync::Arc<crate::daemon::Daemon>, task: u64, lines: &[String]) {
    let Ok(w) = d.world() else { return };
    let Some(t) = w.tasks.get(&mason_core::TaskId(task)) else {
        return;
    };
    if t.state.is_terminal() {
        return;
    }
    if let Some(body) = with_lines(&t.body, lines) {
        let _ = d.emit(mason_core::EventKind::TrackerEdited {
            task: t.id,
            title: t.title.clone(),
            body,
            priority: t.priority,
        });
    }
}

/// Whether a title is one the base-red routes filed before the marker existed.
fn legacy_title(title: &str) -> bool {
    // A CI red of a non-gate job is no red fix; a gate job's task carries the marker.
    if title.starts_with("CI/") {
        return false;
    }
    title.starts_with("Fix the base")
        || title.contains(" is red on ")
        || title.contains(" red on develop")
        || title.starts_with("build fails on ")
        || is_fails_on_sha(title)
}

/// `<test> fails on <hex sha>`, as the base checks title them.
fn is_fails_on_sha(title: &str) -> bool {
    let Some((_, sha)) = title.rsplit_once(" fails on ") else {
        return false;
    };
    let sha = sha.trim();
    sha.len() >= 7 && sha.chars().all(|c| c.is_ascii_hexdigit())
}

/// Whether a task with this title and body fixes a red on the base.
pub fn is_red_fix_text(title: &str, body: &str) -> bool {
    signature_of(body).is_some() || legacy_title(title)
}

/// Whether `t` fixes a red on the base.
pub fn is_red_fix(t: &Task) -> bool {
    is_red_fix_text(&t.title, &t.body)
}

/// The check a signature names: `cargo-workspace@0123456789` is `cargo-workspace`. A release
/// signature (`release:train@build`) names no suite and gives `None`.
pub fn check_of(signature: &str) -> Option<&str> {
    let (check, _) = signature.rsplit_once('@')?;
    let check = check.trim();
    (!check.is_empty() && !check.starts_with("release:")).then_some(check)
}

/// Every signature a body's markers name: a task that several reds joined has one per check.
pub fn signatures_of(body: &str) -> impl Iterator<Item = &str> {
    body.lines()
        .map(str::trim)
        .filter_map(|l| l.strip_prefix(MARK))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// The checks the bodies' markers name, once each, in order.
pub fn checks_of<'a>(bodies: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for b in bodies {
        for c in signatures_of(b).filter_map(check_of) {
            if !out.iter().any(|x| x == c) {
                out.push(c.to_string());
            }
        }
    }
    out
}

/// A member of a red-fix batch, as [`light_batch`] reads it.
pub struct Member<'a> {
    /// The task's body: its red markers and its list of failing tests.
    pub body: &'a str,
    /// The paths the member's own change touches.
    pub paths: Vec<String>,
}

/// A file at the base and at the batch's head; `None` where it is not there.
pub struct Versions {
    pub base: Option<String>,
    pub head: Option<String>,
}

/// One test group of the regression set: `-p PACKAGE TARGET [-- FILTERS]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub package: String,
    /// `--lib`, `--bins` or `--test NAME`.
    pub target: String,
    pub filters: Vec<String>,
    pub exact: bool,
}

/// What a light run accepted, and so must include.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Light {
    /// The groups the change adds to the regression list.
    pub added: Vec<Group>,
    /// The exit script the change edits.
    pub script: Option<String>,
    /// Each protected file accepted and why, for the batch's note.
    pub accepted: Vec<String>,
}

/// May a landing batch of red fixes run less than a normal batch (the red check, lint, the build
/// and what the change selects, the rest owed as a debt)? `Err` says why it runs the full set:
/// a member is no red fix, an owner testing override stands on a member, the change cannot be
/// read, or it touches a protected path or the testing and landing definition (`.mason/`).
///
/// Two edits of protected files are accepted: lines added to the regression list, and one exit
/// script that is on the base and is the red its task was filed to fix. An owner's own `protect`
/// glob still refuses both.
pub fn light_batch(
    all_red_fixes: bool,
    overridden: bool,
    paths: Option<&[String]>,
    protect_extra: &[String],
    members: &[Member],
    versions: &dyn Fn(&str) -> Versions,
) -> Result<Light, String> {
    if !all_red_fixes {
        return Err("a member is not a red fix".into());
    }
    if overridden {
        return Err("a member carries a testing override".into());
    }
    let Some(paths) = paths else {
        return Err("the batch's change cannot be read".into());
    };
    let mut light = Light::default();
    for p in paths {
        let list = p == REGRESSION_FILE;
        let script = exit_script_id(p);
        let owners = protect_extra
            .iter()
            .any(|g| crate::protect::glob(g, p.trim_start_matches("./")));
        if !owners && list {
            let v = versions(p);
            light.added = added_groups(&v).map_err(|why| format!("`{p}` {why}"))?;
            light.accepted.push(format!("`{p}` (only adds lines)"));
        } else if let Some(id) = script.filter(|_| !owners) {
            if light.script.is_some() {
                return Err(format!("`{p}` is a second exit script"));
            }
            let v = versions(p);
            if v.base.is_none() {
                return Err(format!("`{p}` is a new exit script"));
            }
            if v.head.is_none() {
                return Err(format!("`{p}` is deleted"));
            }
            let mut touching = members.iter().filter(|m| m.paths.contains(p)).peekable();
            if touching.peek().is_none() || !touching.all(|m| names_script(m.body, id)) {
                return Err(format!(
                    "`{p}` is not the red its task was filed to fix (a gate: the exit tests)"
                ));
            }
            light.script = Some(p.clone());
            light
                .accepted
                .push(format!("`{p}` (the red its task was filed to fix)"));
        } else if let Some(why) = crate::protect::protected_because(p, protect_extra) {
            return Err(format!("`{p}` is protected ({why})"));
        } else if p.starts_with(".mason/") {
            return Err(format!(
                "`{p}` is part of the testing or landing definition"
            ));
        }
    }
    Ok(light)
}

/// `sNNNN` when `path` is `scripts/exit/sNNNN.sh`: no helper, no `-real` or `-manual` script.
fn exit_script_id(path: &str) -> Option<&str> {
    let id = path.strip_prefix("scripts/exit/")?.strip_suffix(".sh")?;
    let digits = id.strip_prefix('s')?;
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

/// Whether the task with this body was filed to fix the exit script `id`: its red marker names
/// it, or its list of failing tests does.
fn names_script(body: &str, id: &str) -> bool {
    let path = format!("scripts/exit/{id}.sh");
    signatures_of(body).filter_map(check_of).any(|c| c == id)
        || body
            .lines()
            .filter_map(|l| l.trim().strip_prefix("- "))
            .filter_map(|l| l.split_whitespace().next())
            .map(|w| w.trim_matches('`'))
            .any(|w| w == id || w == path)
}

/// The groups `v.head` adds to the regression list `v.base`. `Err` when the change does more
/// than add lines, or adds a line that is not a plain test group or that changes what the lines
/// already there run.
fn added_groups(v: &Versions) -> Result<Vec<Group>, String> {
    let (Some(base), Some(head)) = (&v.base, &v.head) else {
        return Err("is new or deleted".into());
    };
    let mut old = base.split_terminator('\n').peekable();
    let mut new = vec![];
    for line in head.split_terminator('\n') {
        if old.peek() == Some(&line) {
            old.next();
        } else {
            new.push(line);
        }
    }
    if old.peek().is_some() {
        return Err("has a removed or changed line".into());
    }
    let before: Vec<Group> = base
        .lines()
        .filter_map(|l| group_of(l).ok().flatten())
        .collect();
    let mut out = vec![];
    for line in new {
        let Some(g) = group_of(line).map_err(|()| format!("adds `{line}`, not a test group"))?
        else {
            continue;
        };
        // `--exact` holds for every name of the group, so it must not arrive on old names.
        if g.exact
            && before
                .iter()
                .any(|b| b.package == g.package && b.target == g.target && !b.exact)
        {
            return Err(format!("adds `--exact` to the names of `{line}`'s group"));
        }
        out.push(g);
    }
    Ok(out)
}

/// A line of the regression list: `Ok(None)` for a blank or comment line, `Err` for a line that
/// is not `-p PACKAGE (--test NAME | --lib | --bins) [-- filters]` in plain words.
fn group_of(line: &str) -> Result<Option<Group>, ()> {
    let line = line.split('#').next().unwrap_or_default();
    let plain = |w: &str| {
        w.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-:".contains(&b))
    };
    let mut words = line.split_whitespace();
    let mut package = None;
    let mut target = None;
    let mut filters = vec![];
    let mut exact = false;
    let mut any = false;
    while let Some(w) = words.next() {
        any = true;
        let name = |w: Option<&str>| {
            w.filter(|n| plain(n) && !n.starts_with('-'))
                .map(String::from)
                .ok_or(())
        };
        match w {
            "-p" if package.is_none() => package = Some(name(words.next())?),
            "--lib" | "--bins" if target.is_none() => target = Some(w.to_string()),
            "--test" if target.is_none() => {
                target = Some(format!("--test {}", name(words.next())?))
            }
            "--" => {
                for f in words.by_ref() {
                    if f == "--exact" {
                        exact = true;
                    } else {
                        filters.push(name(Some(f))?);
                    }
                }
            }
            _ => return Err(()),
        }
    }
    match (package, target) {
        (Some(package), Some(target)) => Ok(Some(Group {
            package,
            target,
            filters,
            exact,
        })),
        _ if !any => Ok(None),
        _ => Err(()),
    }
}

/// Whether the tree checked out in `wt` has what `g` names: the package, its target, and for
/// each part of each filter a function or module of that name there. A filter that matches
/// nothing runs no test and stays green, so the added line would prove nothing.
pub fn group_exists(wt: &Path, g: &Group) -> Result<(), String> {
    let manifests = git::run(wt, &["ls-files", "--", "Cargo.toml", "*/Cargo.toml"])
        .map_err(|e| format!("the manifests cannot be listed: {e}"))?;
    let named = format!("name = \"{}\"", g.package);
    let dir = manifests
        .lines()
        .find(|m| {
            std::fs::read_to_string(wt.join(m)).is_ok_and(|t| t.lines().any(|l| l.trim() == named))
        })
        .map(|m| m.strip_suffix("Cargo.toml").unwrap_or_default())
        .ok_or_else(|| format!("no package {} in the tree", g.package))?;
    let there = |p: &str| wt.join(format!("{dir}{p}")).exists();
    let sources: Vec<String> = match g.target.strip_prefix("--test ") {
        Some(t) => [format!("tests/{t}.rs"), format!("tests/{t}")]
            .into_iter()
            .filter(|p| there(p))
            .collect(),
        None if g.target == "--lib" && there("src/lib.rs") => vec!["src".into()],
        None if g.target == "--bins" && (there("src/main.rs") || there("src/bin")) => {
            vec!["src".into()]
        }
        None => vec![],
    };
    if sources.is_empty() {
        return Err(format!("{} has no target {}", g.package, g.target));
    }
    let sources: Vec<String> = sources.iter().map(|p| format!("{dir}{p}")).collect();
    for part in g.filters.iter().flat_map(|f| f.split("::")) {
        if part.is_empty() {
            continue;
        }
        let (function, module) = (format!("fn {part}"), format!("mod {part}"));
        let mut args = vec![
            "grep", "-q", "-w", "-e", &function, "-e", &module, "HEAD", "--",
        ];
        args.extend(sources.iter().map(String::as_str));
        if git::run(wt, &args).is_err() {
            return Err(format!("{} {} has no `{part}`", g.package, g.target));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_names_its_check() {
        assert_eq!(
            check_of("cargo-workspace@0123456789"),
            Some("cargo-workspace")
        );
        assert_eq!(check_of("release:mason@7"), None);
        assert_eq!(check_of("nosha"), None);
        let a = format!("x\n{}\n", mark_line("lint@0123456789"));
        let b = format!("{}\n", mark_line("lint@abcdef0123"));
        let c = format!("{}\n", mark_line("exit-scripts-landing@abcdef0123"));
        assert_eq!(
            checks_of([a.as_str(), b.as_str(), "no marker", c.as_str()]),
            vec!["lint".to_string(), "exit-scripts-landing".to_string()]
        );
    }

    #[test]
    fn only_plain_red_fix_batches_run_light() {
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let none = |_: &str| Versions {
            base: None,
            head: None,
        };
        let plain = p(&["crates/daemon/src/foo.rs", "docs/x.md"]);
        let run = |red, over, paths: Option<&[String]>, extra: &[String]| {
            light_batch(red, over, paths, extra, &[], &none)
        };
        assert_eq!(run(true, false, Some(&plain), &[]), Ok(Light::default()));
        assert!(run(false, false, Some(&plain), &[]).is_err());
        assert!(run(true, true, Some(&plain), &[]).is_err());
        assert!(run(true, false, None, &[]).is_err());
        for path in [
            "crates/daemon/src/protect.rs",
            ".mason/landing.toml",
            ".mason/mason.toml",
            ".github/workflows/ci.yml",
            "scripts/exit/lib.sh",
            "scripts/exit/s12-real.sh",
        ] {
            assert!(run(true, false, Some(&p(&[path])), &[]).is_err(), "{path}");
        }
        assert!(run(true, false, Some(&plain), &["docs/**".to_string()]).is_err());

        // The regression list: added lines only.
        let old = "# set\n-p a --lib -- one # why\n-p a --test it -- m::two --exact\n";
        let list = |head: &str, extra: &[String]| {
            let head = head.to_string();
            light_batch(
                true,
                false,
                Some(&p(&[REGRESSION_FILE])),
                extra,
                &[],
                &|_| Versions {
                    base: Some(old.into()),
                    head: Some(head.clone()),
                },
            )
        };
        let added = list(&format!("{old}# new\n-p a --lib -- t::three\n"), &[]).unwrap();
        assert_eq!(
            added.added,
            [Group {
                package: "a".into(),
                target: "--lib".into(),
                filters: vec!["t::three".into()],
                exact: false,
            }]
        );
        assert!(added.accepted[0].contains("only adds lines"));
        assert!(list(&format!("-p b --lib\n{old}"), &[]).is_ok());
        assert!(list(&format!("{old}-p a --test it -- x --exact\n"), &[]).is_ok());
        for head in [
            old.replace("# set\n", ""),
            old.replace("# set", "# the set"),
            old.replace("-- one", "-- one three"),
            format!("{old}-p a --lib -- three --exact\n"),
            format!("{old}-p a --lib -- --skip one\n"),
            format!("{old}-p $(x) --lib\n"),
            format!("{old}-p a\n"),
        ] {
            assert!(list(&head, &[]).is_err(), "{head}");
        }
        assert!(list(old, &[".mason/**".to_string()]).is_err());

        // An exit script: only the one its task was filed to fix, and only when it is on the base.
        let own = format!("red\n- `s10`\n\n{}\n", mark_line("exit-scripts@0123456789"));
        let script = |body: &str, paths: &[&str], base: bool, head: bool| {
            let member = Member {
                body,
                paths: p(paths),
            };
            light_batch(true, false, Some(&p(paths)), &[], &[member], &|_| {
                Versions {
                    base: base.then(String::new),
                    head: head.then(String::new),
                }
            })
        };
        let s10 = "scripts/exit/s10.sh";
        let got = script(&own, &[s10], true, true).unwrap();
        assert_eq!(got.script.as_deref(), Some(s10));
        assert!(script("- s10 (suite exit-scripts)", &[s10], true, true).is_ok());
        assert!(script(&mark_line("s10@0123456789"), &[s10], true, true).is_ok());
        assert!(script(&own, &["scripts/exit/s11.sh"], true, true).is_err());
        assert!(script(&own, &[s10], false, true).is_err(), "new");
        assert!(script(&own, &[s10], true, false).is_err(), "deleted");
        let two = "- `s10`\n- `s11`\n";
        assert!(script(two, &[s10, "scripts/exit/s11.sh"], true, true).is_err());
        let toml = [s10, ".mason/mason.toml"];
        assert!(script(&own, &toml, true, true).is_err());
    }

    #[test]
    fn a_marked_body_is_a_red_fix_and_names_its_signature() {
        let body = format!(
            "Something is red.\n\n{}\n",
            mark_line("cargo-workspace@0123456789")
        );
        assert!(is_red_fix_text("anything at all", &body));
        assert_eq!(signature_of(&body), Some("cargo-workspace@0123456789"));
    }

    #[test]
    fn a_ci_title_with_a_marker_is_a_red_fix() {
        let body = format!("x\n{}\n", mark_line("ci@0123456789"));
        assert!(is_red_fix_text("CI/lint red on develop", &body));
    }

    #[test]
    fn signatures_and_joined_lines() {
        assert_eq!(signature("ci", "0123456789abcdef"), "ci@0123456789");
        assert_eq!(signature("ci", "abc"), "ci@abc");
        assert_eq!(release_signature("mason", "7"), "release:mason@7");
        let b = with_lines("body\n", &["- `a`".into(), "- `a`".into()]).unwrap();
        assert_eq!(b, "body\n\n- `a`\n");
        assert_eq!(with_lines(&b, &["- `a`".into()]), None);
        assert!(with_lines(&b, &["- `b`".into()])
            .unwrap()
            .contains("\n- `a`\n\n- `b`\n"));
    }

    #[test]
    fn an_empty_marker_names_no_signature() {
        assert_eq!(signature_of("mason-red-fix:   \n"), None);
    }

    #[test]
    fn legacy_titles_are_red_fixes() {
        for t in [
            "Fix the base: it is red on its own",
            "`ios-unit` is red on 574b891a89: make: *** [ios-test] Error 1",
            "build fails on 19bbaf1a6a",
            "module_list::every_file_in_tests_it_is_a_module_of_the_it_binary fails on 10cb7cac39",
            "s1035 fails on 10cb7cac39",
        ] {
            assert!(is_red_fix_text(t, ""), "{t}");
        }
    }

    #[test]
    fn ordinary_titles_are_not_red_fixes() {
        for t in [
            "Landing: a fix-forward rung repairs a red batch on its integration branch",
            "A base-red freeze holds only the tasks it affects",
            "flaky: cargo-workspace landing_floor::a_batch_that_does_not_build fails sometimes",
            "the build fails on windows",
            "CI/lint red on develop",
            "CI/windows red on develop: compile error in update.rs",
            "Project card: read red when develop's CI is red",
        ] {
            assert!(!is_red_fix_text(t, "no marker here"), "{t}");
        }
    }
}
