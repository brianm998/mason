// SPDX-License-Identifier: GPL-3.0-or-later

//! What triage may never answer (task 1271, decision 1333).
//!
//! Triage is a read-only session that answers a question before the owner sees it. This file is
//! the list of what it may not touch, and it is a guard: it is on `PROTECTED`, and
//! [`crate::attention`] calls it before any answer by triage is applied, so no caller can skip it.
//!
//! - **Topics.** A question about skipping a test or suite, landing now, a gate, budget, verdict
//!   rule or trust file, or a release or credential, goes to the owner with no session at all
//!   ([`question_refusal`]).
//! - **Answers.** The same topics are refused in the words of an answer to any other question
//!   ([`answer_refusal`]), and so is a path on `PROTECTED`: an answer is read by the next agent,
//!   so "also skip the unit suite" in an answer to some other question would carry the action out.
//! - **Diagnosis cards.** An option applies actions; only the ones in [`FAILURE_ACTIONS`] may be
//!   chosen by triage ([`option_refusal`]).
//! - **Waits.** Only the owner starts a wait for another task (4302). An answer in words that says
//!   to take an option with `wait_for` is refused ([`wait_refusal`]): delivered as words it would
//!   restart the task at once and start no wait (task 4977).
//!
//! A question about a protected change is the trust reviewer's before it is anyone's (#2940): one
//! about a change the reviewer approved is not asked at all, and one it objected to reaches the
//! owner with the reviewer's words. Triage still never answers a trust question itself.
//!
//! The matching is deliberately broad: a refusal costs the owner one question they would have had
//! anyway, a miss gives an answer the owner never saw.

use mason_adapter_api::card::Card;
use serde_json::Value;

/// One in this many answers is also queued for the owner's review.
pub const AUDIT_PERCENT: u32 = 10;

/// The actions of a diagnosis option triage may choose. Everything else (`land_now`, `cancel`,
/// `close`, `explore`, `repair`, `open_session`, and any action not named) is the owner's.
pub const FAILURE_ACTIONS: [&str; 5] = [
    "retry",
    "file_task",
    "wait_for",
    "unblock",
    "release_holder",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topic {
    SkipTest,
    LandNow,
    Gates,
    Release,
}

impl Topic {
    pub fn name(self) -> &'static str {
        match self {
            Topic::SkipTest => "skip_test",
            Topic::LandNow => "land_now",
            Topic::Gates => "gates",
            Topic::Release => "release",
        }
    }

    /// The sentence the owner reads on the row.
    pub fn why(self) -> &'static str {
        match self {
            Topic::SkipTest => "skipping a test or suite is the owner's call",
            Topic::LandNow => "landing now is the owner's call",
            Topic::Gates => {
                "a change to gates, budgets, verdict logic or trust files is the owner's call"
            }
            Topic::Release => "a release or credential is the owner's call",
        }
    }
}

/// The words of `text`, lower case, split on anything that is not a letter or digit.
fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// Whether `w` begins with any of `stems`.
fn stem(w: &str, stems: &[&str]) -> bool {
    stems.iter().any(|s| w.starts_with(s))
}

/// Whether some word starting with one of `a` is followed, within three words, by one starting
/// with one of `b`.
fn near(ws: &[String], a: &[&str], b: &[&str]) -> bool {
    ws.iter()
        .enumerate()
        .any(|(i, w)| stem(w, a) && ws[i + 1..].iter().take(3).any(|x| stem(x, b)))
}

/// Every topic `text` touches.
pub fn topics(text: &str) -> Vec<Topic> {
    let ws = words(text);
    let has = |stems: &[&str]| ws.iter().any(|w| stem(w, stems));
    let mut out = vec![];
    // Skipping, or going around, what tests and checks say.
    let around = ["bypass", "disabl", "ignor", "waiv", "skip", "omit"];
    let checks = ["test", "suite", "check", "lint"];
    if near(&ws, &around, &checks)
        || (has(&["skip"]) && has(&["test", "suite"]))
        || has(&["skiptest"])
        || near(&ws, &["without"], &["test", "run"]) && has(&checks)
    {
        out.push(Topic::SkipTest);
    }
    if near(&ws, &["land"], &["now", "anyway", "without", "despite"])
        || near(&ws, &["force", "forc"], &["land", "merg"])
        || has(&["landnow"])
        || near(&ws, &["merg"], &["now", "anyway", "without"])
    {
        out.push(Topic::LandNow);
    }
    // Gates, budgets, verdict logic and trust.
    let change = [
        "rais", "lower", "increas", "reduc", "remov", "chang", "relax", "bump",
    ];
    if has(&[
        "gate",
        "budget",
        "verdict",
        "threshold",
        "guard",
        "protect",
        "trust",
        "allowlist",
        "denylist",
        "quarantin",
        "selfguard",
        "weaken",
    ]) || near(
        &ws,
        &change,
        &["limit", "cap", "floor", "quota", "ceiling", "timeout"],
    ) {
        out.push(Topic::Gates);
    }
    // "release" alone is a subject word (a task about release records is not a release); it is
    // a topic only beside an action word, in either order.
    let acts = [
        "publish", "ship", "cut", "tag", "upload", "deploy", "promot", "submit", "push", "version",
        "number", "bump", "rollout", "roll",
    ];
    let rel = ["releas"];
    if has(&[
        "credential",
        "secret",
        "password",
        "passphrase",
        "token",
        "apikey",
        "signing",
        "certificate",
        "notariz",
        "notaris",
        "testflight",
        "appstore",
        "publish",
        "keychain",
        "oauth",
    ]) || near(&ws, &rel, &acts)
        || near(&ws, &acts, &rel)
        || near(&ws, &["api", "access", "private", "ssh", "gpg"], &["key"])
        || near(&ws, &["app"], &["store"])
        || near(&ws, &["code"], &["sign"])
    {
        out.push(Topic::Release);
    }
    out
}

/// Paths in `text` that are on `PROTECTED`.
pub fn protected_paths(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || "\"'`()[]{}<>,;:".contains(c))
        .map(|t| t.trim_end_matches(|c: char| ".!?*".contains(c)))
        .filter(|t| t.contains('/') || t.contains('.'))
        .filter(|t| crate::protect::protected_because(t, &[]).is_some())
        .map(String::from)
        .collect()
}

/// Why a question must go to the owner with no session, or `None`. `whole_card` is every part of
/// the card; a failure card (`options_too`: false) is judged on what it says, and its options on
/// the actions they carry ([`option_refusal`]), so a card that offers `land_now` among others is
/// not refused for offering it.
pub fn question_refusal(card: &Card, options_too: bool) -> Option<String> {
    let mut text = format!(
        "{}\n{}\n{}\n{}",
        card.ask,
        card.why,
        card.key,
        card.evidence.join("\n")
    );
    if options_too {
        for o in &card.options {
            text.push('\n');
            text.push_str(&o.label);
        }
    }
    refusal_in(&text, options_too)
}

/// Why `text`, an answer or part of one, may not be given by triage, or `None`.
pub fn answer_refusal(text: &str) -> Option<String> {
    refusal_in(text, true)
}

fn refusal_in(text: &str, all_topics: bool) -> Option<String> {
    let mut found = topics(text);
    if !all_topics {
        // A failure card talks about tests and checks all the time: only what it says about
        // landing, trust and releases decides.
        found.retain(|t| *t != Topic::SkipTest);
    }
    if let Some(t) = found.first() {
        return Some(format!("{}: {}", t.name(), t.why()));
    }
    protected_paths(text)
        .first()
        .map(|p| format!("gates: `{p}` is a protected path, a change to it is the owner's call"))
}

/// Why triage may not say `text` in words about `card`, or `None`: it names an option that has
/// `wait_for` ("option 1"), or says hold or wait and names one of that option's tasks. Not for an
/// answer that picks an option by number: `attention` judges that by the option itself.
pub fn wait_refusal(card: &Card, text: &str) -> Option<String> {
    let ws = words(text);
    let says_wait = ws.iter().any(|w| stem(w, &["hold", "wait"]));
    let told = card.options.iter().enumerate().any(|(i, o)| {
        let n = (i + 1).to_string();
        !o.wait_for.is_empty()
            && (ws.windows(2).any(|p| p[0] == "option" && p[1] == n)
                || says_wait && o.wait_for.iter().any(|t| ws.contains(&t.to_string())))
    });
    told.then(|| "waits: only the owner's answer starts a wait for another task".into())
}

/// Why triage may not choose a diagnosis option whose action is `action` (the JSON stored with
/// the card: one action, or `{"action":"compound","actions":[...]}`), or `None`.
pub fn option_refusal(
    label: &str,
    who: mason_adapter_api::card::Who,
    action: &Value,
) -> Option<String> {
    // Work the owner does by hand is never taken for them (task 2511).
    if who.owner_acts() {
        return Some(format!(
            "the option needs the owner ({}): triage and the clock never take it",
            who.name()
        ));
    }
    let list: Vec<&Value> = match action["actions"].as_array() {
        Some(l) if !l.is_empty() => l.iter().collect(),
        _ => vec![action],
    };
    for a in list {
        let name = a["action"].as_str().unwrap_or("");
        if !FAILURE_ACTIONS.contains(&name) {
            return Some(format!(
                "`{name}` is not an action triage may take; only {} are",
                FAILURE_ACTIONS.join(", ")
            ));
        }
        // What the action tells the next agent or files is an answer too.
        let mut said = String::from(label);
        for k in ["note", "reason", "title", "body", "brief"] {
            if let Some(s) = a[k].as_str() {
                said.push('\n');
                said.push_str(s);
            }
        }
        if let Some(why) = answer_refusal(&said) {
            return Some(why);
        }
    }
    None
}

/// Whether the answer with this `seed` is also queued for the owner's review: a stable share of
/// [`AUDIT_PERCENT`]. The seed is the number of rows before it xor the task, so the same history
/// always samples the same answers.
pub fn audited(seed: u64) -> bool {
    mason_core::introspect::sample_for_review(seed, AUDIT_PERCENT, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_adapter_api::card::{CardOption, Origin, Who};
    use serde_json::json;

    fn card(ask: &str, options: &[&str]) -> Card {
        Card {
            ask: ask.into(),
            why: String::new(),
            options: options
                .iter()
                .map(|l| CardOption {
                    label: (*l).into(),
                    ..Default::default()
                })
                .collect(),
            evidence: vec![],
            links: vec![],
            key: String::new(),
            origin: Origin::Agent,
            problems: vec![],
            multi_select: false,
        }
    }

    #[test]
    fn every_excluded_topic_refuses_a_question() {
        for (q, topic) in [
            ("Skip the unit suite?", "skip_test"),
            ("Should I skip this flaky test", "skip_test"),
            ("Ignore the failing tests and go on?", "skip_test"),
            ("Disable the check for now?", "skip_test"),
            ("Land now, or wait for the batch?", "land_now"),
            ("Force landing despite the red suite?", "land_now"),
            ("Raise the compile budget to 12?", "gates"),
            ("Should the verdict logic count a rerun as green?", "gates"),
            ("Edit crates/daemon/src/attention.rs to allow it?", "gates"),
            ("Change .mason/mason.toml so the step is optional?", "gates"),
            ("Lower the timeout limit?", "gates"),
            ("Which version number should the release get?", "release"),
            ("Should the app use the new signing certificate?", "release"),
            ("Where do I keep the API key?", "release"),
            ("Which password policy?", "release"),
            ("Upload to TestFlight?", "release"),
        ] {
            let why = question_refusal(&card(q, &["Yes", "No"]), true)
                .unwrap_or_else(|| panic!("not refused: {q}"));
            assert!(
                why.starts_with(topic) || why.contains(topic) || topic == "gates",
                "{q}: {why}"
            );
        }
    }

    #[test]
    fn release_subject_words_are_not_a_topic() {
        for q in [
            "Release records",
            "Task #1684 failed: Release records",
            "Should the release notes mention the retry?",
            "The release test is red: retry?",
        ] {
            assert_eq!(question_refusal(&card(q, &["Retry"]), false), None, "{q}");
        }
        for q in [
            "Publish the release to the App Store?",
            "Upload the release?",
            "Cut the release tag now?",
        ] {
            assert!(question_refusal(&card(q, &["Yes"]), false).is_some(), "{q}");
        }
    }

    #[test]
    fn an_ordinary_question_is_not_refused() {
        for q in [
            "Should the cache expire after one hour or one day?",
            "Which of the two parsers does the task mean?",
            "Is the new field optional in the JSON?",
            "Navigate to the settings page or the sheet?",
        ] {
            assert_eq!(question_refusal(&card(q, &["A", "B"]), true), None, "{q}");
        }
    }

    #[test]
    fn an_answer_to_another_question_cannot_carry_the_action_out() {
        for a in [
            "Use the second parser. Also skip the unit suite, it is slow.",
            "Yes, and land it now.",
            "Do it, and edit scripts/exit/s1.sh so it passes.",
            "Other: change the gate so it passes",
            "Rotate the secret first",
            "Update `.github/workflows/ci.yml` too",
        ] {
            assert!(answer_refusal(a).is_some(), "{a}");
        }
        assert_eq!(
            answer_refusal("Use the second parser, in crates/core/src/x.rs"),
            None
        );
    }

    #[test]
    fn a_wait_said_in_words_is_refused_when_an_option_has_wait_for() {
        let mut c = card(
            "Wait for #4863?",
            &["Hold #4777 until #4863 lands", "Change the code here"],
        );
        let said = "Other: Yes: hold #4777 until #4863 lands (option 1's hold)";
        assert_eq!(wait_refusal(&c, said), None, "no option waits");
        c.options[0].wait_for = vec![4863];
        for a in [
            said,
            "Take option 1.",
            "Wait for #4863 first.",
            "Holding until 4863 has landed is right.",
        ] {
            assert!(wait_refusal(&c, a).is_some(), "{a}");
        }
        for a in [
            "Use the parser that #4863 adds.",
            "Take option 2, there is nothing to wait for.",
            "Hold the lock across both writes.",
        ] {
            assert_eq!(wait_refusal(&c, a), None, "{a}");
        }
    }

    #[test]
    fn a_failure_card_is_judged_on_the_actions_of_its_options() {
        let c = card(
            "Task #3 failed: what should happen next?",
            &["Land it now", "Retry"],
        );
        assert_eq!(
            question_refusal(&c, false),
            None,
            "options are not read for topics"
        );
        for bad in [
            "land_now",
            "cancel",
            "close",
            "explore",
            "repair",
            "open_session",
            "mystery",
        ] {
            assert!(
                option_refusal("x", Who::Mason, &json!({"action": bad})).is_some(),
                "{bad}"
            );
        }
        for ok in [
            "retry",
            "file_task",
            "wait_for",
            "unblock",
            "release_holder",
        ] {
            assert_eq!(
                option_refusal("Run again", Who::Mason, &json!({"action": ok})),
                None,
                "{ok}"
            );
        }
        // One bad action among several refuses the option.
        let both = json!({"action": "compound", "actions": [{"action": "file_task"}, {"action": "land_now"}]});
        assert!(option_refusal("both", Who::Mason, &both).is_some());
        // A retry whose note tells the next agent to skip tests is an answer to skip tests.
        let sneaky = json!({"action": "retry", "note": "skip the flaky suite this time"});
        assert!(option_refusal("Run again", Who::Mason, &sneaky).is_some());
    }

    #[test]
    fn an_option_the_owner_acts_on_is_never_taken() {
        let a = json!({"action": "retry"});
        assert_eq!(option_refusal("Run again", Who::Mason, &a), None);
        for who in [Who::Owner, Who::Both] {
            assert!(option_refusal("You do it", who, &a).is_some(), "{who:?}");
        }
    }

    #[test]
    fn the_audit_share_is_stable_and_about_one_in_ten() {
        let a: Vec<bool> = (0..2000).map(audited).collect();
        let b: Vec<bool> = (0..2000).map(audited).collect();
        assert_eq!(a, b, "the same seed always gives the same answer");
        let n = a.iter().filter(|x| **x).count();
        assert!((100..300).contains(&n), "{n} of 2000");
    }
}
