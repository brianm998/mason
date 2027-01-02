// SPDX-License-Identifier: GPL-3.0-or-later

//! Questions a health session asked the owner and nobody answered (task 1986, s1770).
//!
//! A finding whose question nobody answers would open a new session on each check and ask it
//! again. A key of a session that filed a card (`carded`; `timed_out` in older rows) less than
//! [`REPEAT_MS`] ago, with no `answered` row, stays handled while the finding's text equals the
//! `evidence` row written when the session took it up. The questions such sessions asked go into
//! the next prompt, so a session opened on a changed finding knows what was already asked.

use crate::daemon::Daemon;
use mason_core::health::Finding;
use mason_store::health_log::HealthRow;
use serde_json::Value;

/// How long an unanswered, unchanged finding is not asked about again.
pub const REPEAT_MS: u64 = 12 * 3_600_000;
/// Handled rows are written when a session opens, up to a TTL before it times out.
const LOOKBACK_MS: u64 = 86_400_000;
/// The row kinds this module reads.
const KINDS: [&str; 6] = [
    "timed_out",
    "carded",
    "answered",
    "evidence",
    "handled",
    "verdict",
];

/// What a finding says, for telling whether it changed since a session handled it. Runs of
/// digits are folded to `N`: ages and counts grow every check and are not a change of fact.
pub fn finding_text(f: &Finding) -> String {
    let raw = format!(
        "{}\n{}\n{}",
        f.severity.name(),
        f.summary,
        f.evidence.join("\n")
    );
    let mut out = String::with_capacity(raw.len());
    let mut in_num = false;
    for c in raw.chars() {
        if c.is_ascii_digit() {
            if !in_num {
                out.push('N');
            }
            in_num = true;
        } else {
            out.push(c);
            in_num = false;
        }
    }
    out
}

/// Sessions that asked less than `horizon` before `now` and have no answer.
fn unanswered(rows: &[HealthRow], now: u64, horizon: u64) -> Vec<u64> {
    rows.iter()
        .filter(|r| {
            matches!(r.kind.as_str(), "carded" | "timed_out")
                && now.saturating_sub(r.at_ms) < horizon
        })
        .filter_map(|r| r.session)
        .filter(|s| {
            !rows
                .iter()
                .any(|r| r.kind == "answered" && r.session == Some(*s))
        })
        .collect()
}

/// Keys of `findings` that a session with a recent unanswered question handled with the same text: they stay
/// handled, so the owner is not asked the same question again.
pub fn held_keys(findings: &[Finding], rows: &[HealthRow], now: u64, horizon: u64) -> Vec<String> {
    let timed = unanswered(rows, now, horizon);
    if timed.is_empty() {
        return vec![];
    }
    findings
        .iter()
        .filter(|f| {
            let text = finding_text(f);
            rows.iter().any(|r| {
                r.kind == "evidence"
                    && r.key == f.key
                    && r.detail == text
                    && r.session.is_some_and(|s| timed.contains(&s))
            })
        })
        .map(|f| f.key.clone())
        .collect()
}

/// The recent unanswered questions about any of `keys`, oldest first, at most
/// three, each once.
pub fn questions(rows: &[HealthRow], keys: &[&str], now: u64, horizon: u64) -> Vec<(u64, String)> {
    let timed = unanswered(rows, now, horizon);
    let mut out: Vec<(u64, String)> = Vec::new();
    for v in rows.iter().filter(|r| r.kind == "verdict") {
        let Some(sid) = v.session.filter(|s| timed.contains(s)) else {
            continue;
        };
        let about = rows.iter().any(|h| {
            h.kind == "handled" && h.session == Some(sid) && keys.contains(&h.key.as_str())
        });
        if !about {
            continue;
        }
        let j: Value = serde_json::from_str(&v.detail).unwrap_or(Value::Null);
        if let Some(q) = j["question"].as_str().filter(|q| !q.is_empty()) {
            if !out.iter().any(|(_, o)| o == q) {
                out.push((v.at_ms, q.to_string()));
            }
        }
    }
    let n = out.len();
    out.split_off(n.saturating_sub(3))
}

/// The prompt paragraph for `questions`; empty when there are none.
pub fn prompt_section(asked: &[(u64, String)], now: u64) -> String {
    if asked.is_empty() {
        return String::new();
    }
    let mut s = String::from("\n# Questions already asked, with no answer\n");
    for (at, q) in asked {
        s.push_str(&format!(
            "Already asked {} min ago, no answer: {q}\n",
            now.saturating_sub(*at) / 60_000
        ));
    }
    s.push_str(
        "Do not ask the owner again unless the facts changed: choose `proposed`, `acted` or \
         `false_alarm`.\n",
    );
    s
}

fn rows(d: &Daemon, now: u64) -> Vec<HealthRow> {
    d.store
        .health_since(&KINDS, now.saturating_sub(REPEAT_MS + LOOKBACK_MS))
        .unwrap_or_default()
}

/// [`held_keys`] from the store.
pub fn unanswered_keys(d: &Daemon, findings: &[Finding], now: u64) -> Vec<String> {
    held_keys(findings, &rows(d, now), now, REPEAT_MS)
}

/// [`prompt_section`] for `keys` from the store.
pub fn unanswered_prompt(d: &Daemon, keys: &[&str], now: u64) -> String {
    prompt_section(&questions(&rows(d, now), keys, now, REPEAT_MS), now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_core::health::Severity;

    const H: u64 = 3_600_000;

    fn finding(key: &str, summary: &str) -> Finding {
        Finding {
            key: key.into(),
            category: "stuck",
            severity: Severity::Warn,
            summary: summary.into(),
            evidence: vec!["lint job red".into()],
        }
    }

    fn row(kind: &str, key: &str, session: u64, detail: &str, at: u64) -> HealthRow {
        HealthRow {
            id: 0,
            at_ms: at,
            kind: kind.into(),
            key: key.into(),
            session: Some(session),
            detail: detail.into(),
        }
    }

    /// A store's rows after session 7 handled `f` at `t0`, asked the owner and timed out at
    /// `t0 + 2 h`.
    fn asked(f: &Finding, t0: u64) -> Vec<HealthRow> {
        vec![
            row("handled", &f.key, 7, &f.summary, t0),
            row("evidence", &f.key, 7, &finding_text(f), t0),
            row(
                "verdict",
                "",
                7,
                r#"{"verdict":"needs_owner","question":"Develop's lint job is red; fix it?"}"#,
                t0 + H,
            ),
            row("timed_out", "", 7, "", t0 + 2 * H),
        ]
    }

    #[test]
    fn an_unchanged_finding_stays_held_after_its_question_timed_out() {
        let f = finding("base:red", "lint red for 40 min");
        let rows = asked(&f, 0);
        // A later check: the age grew, the fact did not.
        let later = finding("base:red", "lint red for 220 min");
        assert_eq!(held_keys(&[later], &rows, 3 * H, REPEAT_MS), ["base:red"]);
    }

    #[test]
    fn a_changed_finding_or_a_new_key_is_fresh() {
        let f = finding("base:red", "lint red for 40 min");
        let rows = asked(&f, 0);
        let changed = Finding {
            evidence: vec!["clippy job red".into()],
            ..f.clone()
        };
        assert!(held_keys(&[changed], &rows, 3 * H, REPEAT_MS).is_empty());
        let severe = Finding {
            severity: Severity::Severe,
            ..f.clone()
        };
        assert!(held_keys(&[severe], &rows, 3 * H, REPEAT_MS).is_empty());
        let other = finding("stuck:task:9", "lint red for 40 min");
        assert!(held_keys(&[other], &rows, 3 * H, REPEAT_MS).is_empty());
    }

    #[test]
    fn past_the_horizon_the_finding_is_fresh_again() {
        let f = finding("base:red", "lint red");
        let rows = asked(&f, 0);
        assert_eq!(
            held_keys(std::slice::from_ref(&f), &rows, 13 * H, REPEAT_MS).len(),
            1
        );
        assert!(held_keys(&[f], &rows, 2 * H + REPEAT_MS, REPEAT_MS).is_empty());
    }

    #[test]
    fn a_session_that_did_not_time_out_holds_nothing_here() {
        let f = finding("base:red", "lint red");
        let rows: Vec<HealthRow> = asked(&f, 0)
            .into_iter()
            .filter(|r| r.kind != "timed_out")
            .collect();
        assert!(held_keys(&[f], &rows, 3 * H, REPEAT_MS).is_empty());
    }

    #[test]
    fn the_prompt_names_the_earlier_question_once() {
        let f = finding("base:red", "lint red");
        let mut rows = asked(&f, 0);
        // A second timed-out session asked the same thing.
        rows.extend(asked(&f, 3 * H).into_iter().map(|mut r| {
            r.session = Some(8);
            r
        }));
        let q = questions(&rows, &["base:red"], 6 * H, REPEAT_MS);
        assert_eq!(q.len(), 1, "{q:?}");
        let p = prompt_section(&q, 6 * H);
        assert!(
            p.contains("# Questions already asked, with no answer"),
            "{p}"
        );
        assert!(
            p.contains("Already asked 300 min ago, no answer: Develop's lint job is red; fix it?"),
            "{p}"
        );
        assert!(p.contains("`false_alarm`"), "{p}");
        assert!(questions(&rows, &["other"], 6 * H, REPEAT_MS).is_empty());
        assert_eq!(prompt_section(&[], 6 * H), "");
    }
}
