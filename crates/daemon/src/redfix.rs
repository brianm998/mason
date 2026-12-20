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

use mason_core::Task;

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

/// Whether a title is one the base-red routes filed before the marker existed.
fn legacy_title(title: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marked_body_is_a_red_fix_and_names_its_signature() {
        let body = format!("Something is red.\n\n{}\n", mark_line("cargo-workspace@0123456789"));
        assert!(is_red_fix_text("anything at all", &body));
        assert_eq!(signature_of(&body), Some("cargo-workspace@0123456789"));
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
            "CI/lint red on develop",
            "CI/windows red on develop: compile error in update.rs",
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
            "Project card: read red when develop's CI is red",
        ] {
            assert!(!is_red_fix_text(t, "no marker here"), "{t}");
        }
    }
}
