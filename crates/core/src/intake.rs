// SPDX-License-Identifier: GPL-3.0-or-later

//! Intake classification: what the tracker poll does with an open issue that is not a task
//! yet. Pure: the caller states the facts, this says whether the issue is admitted, is a
//! candidate for the owner to look at (with why), or is filtered out and only counted.

/// What the poll knows about one open issue (never a pull request, never closed).
#[derive(Clone, Debug, Default)]
pub struct Facts<'a> {
    pub author: &'a str,
    pub labels: &'a [String],
    /// Filed by the owner ([`tracker_owner`]).
    pub by_owner: bool,
}

/// The project's rules.
#[derive(Clone, Debug, Default)]
pub struct Rules<'a> {
    /// The label that has MASON take an issue.
    pub label: &'a str,
    pub require_label: bool,
    /// Label globs (`*` matches any run of characters) whose issues are filtered.
    pub ignore_labels: &'a [String],
    pub ignore_authors: &'a [String],
    /// The tracker token's own account, when known.
    pub own_login: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Class {
    /// MASON takes it (the admission rule).
    Admitted,
    /// Not taken; the owner may want to look. Says why.
    Candidate(String),
    /// Not taken and not listed; names the rule that filtered it.
    Filtered(String),
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Whether `text` matches `glob`, where `*` stands for any run of characters. Case-insensitive.
pub fn glob_match(glob: &str, text: &str) -> bool {
    let (g, t) = (glob.to_lowercase(), text.to_lowercase());
    let parts: Vec<&str> = g.split('*').collect();
    if parts.len() == 1 {
        return g == t;
    }
    let mut rest = t.as_str();
    let last = parts.len() - 1;
    for (i, part) in parts.iter().enumerate() {
        if i == 0 {
            match rest.strip_prefix(part) {
                Some(r) => rest = r,
                None => return false,
            }
        } else if i == last {
            return rest.ends_with(part);
        } else {
            match rest.find(part) {
                Some(at) => rest = &rest[at + part.len()..],
                None => return false,
            }
        }
    }
    true
}

/// Whether a tracker login is the owner's: one of the logins stated for that tracker, or the
/// tracker token's own account. Never a name from another name space. With neither known,
/// nobody is.
pub fn tracker_owner(author: &str, owner_logins: &[String], own_login: Option<&str>) -> bool {
    !author.is_empty()
        && (owner_logins.iter().any(|l| same(l, author))
            || own_login.is_some_and(|o| same(o, author)))
}

/// The admission rule: the owner's issue or a labelled one, or with `require_label` only a
/// labelled one, whoever filed it.
pub fn admitted(owner: bool, labeled: bool, require_label: bool) -> bool {
    if require_label {
        labeled
    } else {
        owner || labeled
    }
}

pub fn classify(f: &Facts, r: &Rules) -> Class {
    let labeled = f.labels.iter().any(|l| same(l, r.label));
    if admitted(f.by_owner, labeled, r.require_label) {
        return Class::Admitted;
    }
    for l in f.labels {
        if let Some(g) = r.ignore_labels.iter().find(|g| glob_match(g, l)) {
            return Class::Filtered(format!("ignore_labels {g:?} (label {l:?})"));
        }
    }
    if let Some(a) = r.ignore_authors.iter().find(|a| same(a, f.author)) {
        return Class::Filtered(format!("ignore_authors {a:?}"));
    }
    if r.own_login
        .is_some_and(|o| !o.is_empty() && same(o, f.author))
    {
        return Class::Filtered("the tracker token's own account".into());
    }
    if f.author.to_lowercase().ends_with("[bot]") {
        return Class::Filtered("a bot account".into());
    }
    Class::Candidate(if f.by_owner {
        format!(
            "filed by the owner but not labelled `{}` (this project takes only labelled issues)",
            r.label
        )
    } else {
        format!("filed by an outsider and not labelled `{}`", r.label)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn rules<'a>(ign: &'a [String], req: bool) -> Rules<'a> {
        Rules {
            label: "mason",
            require_label: req,
            ignore_labels: ign,
            ..Default::default()
        }
    }

    #[test]
    fn globs() {
        assert!(glob_match("pipe:*", "pipe:failed"));
        assert!(glob_match("PIPE:*", "pipe:failed"));
        assert!(!glob_match("pipe:*", "mypipe:x"));
        assert!(glob_match("*:failed", "pipe:failed"));
        assert!(glob_match("a*c*e", "abcde"));
        assert!(!glob_match("a*c*e", "abde"));
        assert!(glob_match("bug", "Bug"));
        assert!(!glob_match("bug", "bugs"));
    }

    #[test]
    fn only_a_stated_login_or_the_token_account_is_the_owner() {
        let l = labels(&["Octo"]);
        assert!(tracker_owner("octo", &l, None));
        assert!(tracker_owner("Bot-User", &[], Some("bot-user")));
        assert!(!tracker_owner("someone", &l, Some("bot-user")));
        assert!(!tracker_owner("someone", &[], None));
        assert!(!tracker_owner("", &labels(&[""]), Some("")));
    }

    #[test]
    fn outsider_unlabelled_is_a_candidate() {
        let c = classify(
            &Facts {
                author: "stranger",
                labels: &[],
                by_owner: false,
            },
            &rules(&[], false),
        );
        assert_eq!(
            c,
            Class::Candidate("filed by an outsider and not labelled `mason`".into())
        );
    }

    #[test]
    fn admitted_cases() {
        let l = labels(&["mason"]);
        let f = |by_owner, labels: &'static [String]| Facts {
            author: "x",
            labels,
            by_owner,
        };
        let none: &'static [String] = &[];
        let lab: &'static [String] = Box::leak(l.into_boxed_slice());
        assert_eq!(
            classify(&f(true, none), &rules(&[], false)),
            Class::Admitted
        );
        assert_eq!(
            classify(&f(false, lab), &rules(&[], false)),
            Class::Admitted
        );
        assert_eq!(classify(&f(false, lab), &rules(&[], true)), Class::Admitted);
        assert!(matches!(
            classify(&f(true, none), &rules(&[], true)),
            Class::Candidate(_)
        ));
    }

    #[test]
    fn filters_count_but_do_not_list() {
        let ign = labels(&["pipe:*"]);
        let l = labels(&["pipe:failed"]);
        let c = classify(
            &Facts {
                author: "o",
                labels: &l,
                by_owner: false,
            },
            &rules(&ign, false),
        );
        assert!(matches!(c, Class::Filtered(_)));
        let bot = Facts {
            author: "dependabot[bot]",
            labels: &[],
            by_owner: false,
        };
        assert!(matches!(
            classify(&bot, &rules(&[], false)),
            Class::Filtered(_)
        ));
        let me = Facts {
            author: "Me",
            labels: &[],
            by_owner: false,
        };
        let mut r = rules(&[], false);
        r.own_login = Some("me");
        assert!(matches!(classify(&me, &r), Class::Filtered(_)));
        let authors = labels(&["spam"]);
        r.ignore_authors = &authors;
        let sp = Facts {
            author: "SPAM",
            labels: &[],
            by_owner: false,
        };
        assert!(matches!(classify(&sp, &r), Class::Filtered(_)));
    }

    #[test]
    fn a_labelled_issue_is_admitted_even_under_an_ignore_rule() {
        let ign = labels(&["pipe:*"]);
        let l = labels(&["pipe:x", "mason"]);
        let f = Facts {
            author: "s",
            labels: &l,
            by_owner: false,
        };
        assert_eq!(classify(&f, &rules(&ign, false)), Class::Admitted);
    }
}
