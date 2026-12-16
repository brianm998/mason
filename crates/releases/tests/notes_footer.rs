// SPDX-License-Identifier: GPL-3.0-or-later

//! `[train.notes] footer` (task 2526): the key parses, a non-string is refused, and the
//! footer is filled and appended once.

use mason_releases::notes::{fill_footer, with_footer};
use mason_releases::*;

fn toml(notes: &str) -> String {
    format!(
        "# SPDX-License-Identifier: GPL-3.0-or-later\nschema = 1\n\n[[train]]\nname = \"scratch\"\n\
         tag = \"v{{version}}-{{build}}\"\nprovider = \"script\"\nscope = {{ paths = [\"src\"] }}\n\n\
         [train.build]\ninput = \"BUILD\"\n\n[train.script]\ncommand = \"scripts/release.sh\"\n\n\
         [train.notes]\n{notes}\n"
    )
}

#[test]
fn config_accepts_a_footer_path() {
    let c = parse(&toml("footer = \".mason/notes-footer.md\"")).unwrap();
    assert_eq!(
        c.trains[0].notes_footer.as_deref(),
        Some(".mason/notes-footer.md")
    );
    assert_eq!(
        parse(&toml("style = \"changelog\"")).unwrap().trains[0].notes_footer,
        None
    );
}

#[test]
fn config_refuses_a_footer_that_is_not_a_string_or_leaves_the_repo() {
    for bad in ["footer = 3", "footer = \"/etc/x\"", "footer = \"../x.md\""] {
        let e = parse(&toml(bad)).unwrap_err();
        assert!(
            e.iter().any(|p| p.field.ends_with("notes.footer")),
            "{bad}: {e:?}"
        );
    }
}

#[test]
fn footer_is_appended_once_with_placeholders_filled() {
    let f = fill_footer(
        "Get {tag} ({version}, build {build})\n",
        "1.2.3",
        7,
        "v1.2.3-7",
    );
    assert_eq!(f, "Get v1.2.3-7 (1.2.3, build 7)");
    // A regenerate builds from the recorded body again, never from the draft's body.
    let once = with_footer("- a", Some(&f));
    assert_eq!(once, "- a\n\nGet v1.2.3-7 (1.2.3, build 7)");
    assert_eq!(with_footer("- a", Some(&f)), once);
    assert_eq!(once.matches("Get v1.2.3").count(), 1);
}
