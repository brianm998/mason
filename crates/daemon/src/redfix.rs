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

use mason_core::{ProjectId, Task};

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

/// May a landing batch of red fixes run less than a normal batch (the red check, lint, the build
/// and what the change selects, the rest owed as a debt)? `Err` says why it runs the full set:
/// a member is no red fix, an owner testing override stands on a member, the change cannot be
/// read, or it touches a protected path or the testing and landing definition (`.mason/`).
pub fn light_batch(
    all_red_fixes: bool,
    overridden: bool,
    paths: Option<&[String]>,
    protect_extra: &[String],
) -> Result<(), String> {
    if !all_red_fixes {
        return Err("a member is not a red fix".into());
    }
    if overridden {
        return Err("a member carries a testing override".into());
    }
    let Some(paths) = paths else {
        return Err("the batch's change cannot be read".into());
    };
    for p in paths {
        if let Some(why) = crate::protect::protected_because(p, protect_extra) {
            return Err(format!("`{p}` is protected ({why})"));
        }
        if p.starts_with(".mason/") {
            return Err(format!(
                "`{p}` is part of the testing or landing definition"
            ));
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
        let plain = p(&["crates/daemon/src/foo.rs", "docs/x.md"]);
        assert_eq!(light_batch(true, false, Some(&plain), &[]), Ok(()));
        assert!(light_batch(false, false, Some(&plain), &[]).is_err());
        assert!(light_batch(true, true, Some(&plain), &[]).is_err());
        assert!(light_batch(true, false, None, &[]).is_err());
        let protected = p(&["crates/daemon/src/protect.rs"]);
        assert!(light_batch(true, false, Some(&protected), &[]).is_err());
        let def = p(&[".mason/landing.toml"]);
        assert!(light_batch(true, false, Some(&def), &[]).is_err());
        assert!(light_batch(true, false, Some(&plain), &["docs/**".to_string()]).is_err());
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
