// SPDX-License-Identifier: GPL-3.0-or-later

//! The rules of release notes (task 1697): ids on every line, the two renderers, the fallback
//! list, the monitor-only list and the regeneration decision.

use mason_releases::notes::*;
use mason_releases::NotesStyle;

fn input() -> Input {
    Input {
        train: "app".into(),
        style: NotesStyle::Changelog,
        baseline: Some("v1.0-b3".into()),
        tasks: vec![
            TaskItem {
                id: 12,
                title: "Add dark mode".into(),
                summary: "A dark theme.".into(),
            },
            TaskItem {
                id: 15,
                title: "Fix the crash on launch".into(),
                summary: String::new(),
            },
        ],
        commits: vec![CommitItem {
            sha: "abc1234".into(),
            subject: "Bump the toolchain".into(),
        }],
        previous_notes: "Thanks for using the app.".into(),
    }
}

#[test]
fn a_line_without_a_known_id_is_dropped_and_the_ids_are_kept() {
    let i = input();
    let out = "\
new | Dark mode is here | #12
fixed | The app no longer crashes on launch | 15, #999
changed | Something nobody landed | #999
Here is the summary you asked for.
internal | Toolchain bump | abc1234
- new | Bulleted too | #12";
    let lines = parse(out, &i.known_ids());
    let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "Dark mode is here",
            "The app no longer crashes on launch",
            "Toolchain bump",
            "Bulleted too"
        ]
    );
    assert_eq!(
        lines[1].ids,
        ["#15"],
        "the unknown id is removed, the known one kept"
    );
    assert_eq!(lines[2].section, Section::Internal);
    assert_eq!(lines[2].ids, ["abc1234"]);
}

#[test]
fn the_user_facing_body_has_no_ids_and_no_internal_lines() {
    let i = input();
    let lines = parse(
        "new | Dark mode is here | #12\ninternal | Toolchain bump | abc1234",
        &i.known_ids(),
    );
    let body = render_user_facing(&lines, false);
    assert_eq!(body, "- Dark mode is here");
    assert!(!body.contains("#12") && !body.contains("abc1234"), "{body}");
    assert!(render_user_facing(&lines, true).contains("#12"));
}

#[test]
fn the_changelog_groups_new_fixed_changed_and_internal() {
    let i = input();
    let lines = parse(
        "internal | Toolchain bump | abc1234\nfixed | Crash fixed | #15\nnew | Dark mode | #12",
        &i.known_ids(),
    );
    let body = render_changelog(&lines, false);
    let at = |h: &str| body.find(h).unwrap_or_else(|| panic!("{h} in {body}"));
    assert!(at("### New") < at("### Fixed") && at("### Fixed") < at("### Internal"));
    assert!(
        !body.contains("### Changed"),
        "an empty section is left out"
    );
    assert!(!body.contains("(#"), "no ids by default: {body}");
}

#[test]
fn the_fallback_is_the_plain_list_of_titles() {
    let (lines, body) = fallback(&input());
    assert_eq!(
        body,
        "- Add dark mode\n- Fix the crash on launch\n- Bump the toolchain"
    );
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0].ids, ["#12"]);
    assert_eq!(lines[2].ids, ["abc1234"]);
}

#[test]
fn the_since_list_is_the_lines_of_what_landed_after_the_build() {
    let i = input();
    let lines = parse(
        "new | Dark mode | #12\nfixed | Crash fixed | #15",
        &i.known_ids(),
    );
    assert_eq!(new_since(&lines, &["#15".into()]), ["Crash fixed"]);
    assert!(new_since(&lines, &[]).is_empty());
}

#[test]
fn only_a_newer_unedited_draft_is_regenerated() {
    assert_eq!(decide(5, false, 4), Regen::Regenerate);
    assert_eq!(decide(5, true, 4), Regen::Flag);
    assert_eq!(decide(4, false, 4), Regen::Keep);
    assert_eq!(decide(3, true, 4), Regen::Keep);
}
