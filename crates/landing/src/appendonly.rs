// SPDX-License-Identifier: GPL-3.0-or-later

//! Append-only files (`append_only = [...]` in `landing.toml`, task 2373). A file such as
//! `crates/store/migrations.lock` may only grow: the lines the base has must come first and
//! unchanged, so one change cannot rewrite an old entry and the hash that guards it together.
//! Comment lines (starting with `#`) and blank lines are ignored.

/// The lines that count: not blank, not a comment.
fn lines(text: &str) -> Vec<&str> {
    text.lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .collect()
}

/// The first way `new` is not the base's lines followed by more: `None` when it is.
pub fn first_violation(base: &str, new: &str) -> Option<String> {
    let (b, n) = (lines(base), lines(new));
    for (i, old) in b.iter().enumerate() {
        match n.get(i) {
            None => return Some(format!("line {} was removed: {old}", i + 1)),
            Some(now) if now != old => {
                return Some(format!(
                    "line {} changed: it was `{old}` and is now `{now}`",
                    i + 1
                ))
            }
            Some(_) => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "# header\na\nb\n\nc\n";

    #[test]
    fn appended_line_passes() {
        assert_eq!(first_violation(BASE, "# header\na\nb\nc\nd\n"), None);
    }

    #[test]
    fn unchanged_passes() {
        assert_eq!(first_violation(BASE, BASE), None);
    }

    #[test]
    fn comments_and_blanks_are_ignored() {
        assert_eq!(first_violation(BASE, "# other\na\n\n# x\nb\nc\n"), None);
    }

    #[test]
    fn edited_line_is_named() {
        let v = first_violation(BASE, "a\nB\nc\n").unwrap();
        assert!(
            v.contains("line 2") && v.contains("`b`") && v.contains("`B`"),
            "{v}"
        );
    }

    #[test]
    fn removed_line_is_named() {
        let v = first_violation(BASE, "a\nb\n").unwrap();
        assert!(v.contains("removed") && v.contains('c'), "{v}");
    }

    #[test]
    fn reordered_lines_are_sent_back() {
        assert!(first_violation(BASE, "b\na\nc\n").is_some());
    }

    #[test]
    fn absent_base_accepts_anything() {
        assert_eq!(first_violation("", "x\ny\n"), None);
    }
}
