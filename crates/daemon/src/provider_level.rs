// SPDX-License-Identifier: GPL-3.0-or-later

//! The card level of an account (task 2186): one word every client colours the same way, and
//! one sentence for hover and accessibility. The daemon decides both, as it does availability.
//! Pure: the facts and the clock arrive as arguments.

use mason_core::usage_text as words;

/// A limit window as the level needs it.
#[derive(Clone, Debug, Default)]
pub struct Win {
    pub label: String,
    /// 0..=1, when reported.
    pub fraction: Option<f64>,
    /// "ok" | "warning" | "blocked".
    pub state: String,
    pub resets_at: Option<u64>,
}

/// Spend against an amount: a credits account's monthly credit or an api account's budget.
#[derive(Clone, Debug)]
pub struct Spend {
    pub spent: f64,
    pub amount: f64,
    /// "this cycle" | "this month".
    pub period: &'static str,
}

/// What the level is decided from.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// The availability word: "accepting", "full", "waiting", "paused", "down",
    /// "not_logged_in".
    pub availability: String,
    pub reason: String,
    /// Epoch ms the wait ends, when known.
    pub until_ms: Option<u64>,
    pub costs_extra_now: bool,
    /// Billed per token as its normal state (an api account): `costs_extra_now` is not news.
    pub metered_always: bool,
    /// The account has reported something (or reports nothing by its nature).
    pub reported: bool,
    pub warn_at: f64,
    pub windows: Vec<Win>,
    pub spend: Option<Spend>,
    pub sessions_limit: u32,
    /// New work is held back for pacing, and the sentence (see [`crate::availability::pacing`]).
    pub paced: bool,
    pub pacing_text: String,
    /// The hold's check is due and no session runs it yet.
    pub check_due: bool,
    /// The sentence saying how many sessions moved off the account, or "".
    pub moved_text: String,
    /// The hold behind a pause or an outage: its kind, since, and next probe (epoch ms).
    pub hold_kind: String,
    pub hold_since_ms: Option<u64>,
    pub probe_ms: Option<u64>,
    /// How the owner logs the adapter in ("codex login").
    pub login: String,
    /// The local offset from UTC in minutes, for the clock times in the text.
    pub tz_min: i32,
}

/// "Claude is out until 21:10; 9 sessions moved to Codex", or "" when none moved. `to` is the
/// sessions moved by destination label; `paused`: the owner's own hold, not a provider's.
pub fn moved_sentence(
    label: &str,
    paused: bool,
    until_ms: Option<u64>,
    to: &[(String, u32)],
    now: u64,
    tz_min: i32,
) -> String {
    let total: u32 = to.iter().map(|(_, n)| n).sum();
    if total == 0 {
        return String::new();
    }
    let out = if paused { "is paused" } else { "is out" };
    let when = match until_ms {
        Some(u) if u > now * 1000 => {
            // A bare clock time names the wrong day past the next 24 hours.
            let at = if u / 1000 - now < 86_400 {
                words::clock(u / 1000, tz_min)
            } else {
                mason_core::local_time::day_hm(u, tz_min)
            };
            format!(" until {at}")
        }
        _ if paused => String::new(),
        _ => ", reset time unknown".into(),
    };
    let sessions = if total == 1 { "session" } else { "sessions" };
    let moved = match to {
        [(one, _)] => format!("moved to {one}"),
        many => format!(
            "moved: {}",
            many.iter()
                .map(|(a, n)| format!("{n} to {a}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    format!("{label} {out}{when}; {total} {sessions} {moved}")
}

/// Whether one window is running low: the provider's own warning, or `warn_at` reached. The
/// card level and each window's zone share this, so they never disagree.
pub fn window_is_low(state: &str, fraction: Option<f64>, warn_at: f64) -> bool {
    state == "warning" || fraction.is_some_and(|x| x >= warn_at)
}

/// The zone of one window: `blocked`, `low` or `ok`.
pub fn window_zone(state: &str, fraction: Option<f64>, warn_at: f64) -> &'static str {
    if state == "blocked" {
        "blocked"
    } else if window_is_low(state, fraction, warn_at) {
        "low"
    } else {
        "ok"
    }
}

fn window_figures(ws: &[Win]) -> String {
    ws.iter()
        .filter_map(|w| {
            w.fraction
                .map(|f| format!("{} {}", w.label, words::percent(f)))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The level and its hover text. Levels: `ok`, `low`, `extra`, `full`, `waiting`, `paused`,
/// `down`, `not_logged_in`, `unknown`. A paced account is `waiting`: new work waits.
pub fn level(f: &Facts, now: u64) -> (&'static str, String) {
    let (level, mut text) = base_level(f, now);
    let mut add = |sentence: &str| {
        if !sentence.is_empty() {
            text = format!("{text} {}.", sentence.trim_end_matches('.'));
        }
    };
    if f.check_due && matches!(level, "waiting" | "down" | "not_logged_in") {
        let next = crate::availability::NEXT_SESSION_TRIES;
        // The reason may say it already.
        if !f.reason.contains(next) || level == "not_logged_in" {
            add("The next session will try it");
        }
    }
    add(&f.moved_text);
    // Set aside: the account is used, and the sentence says why pacing does not hold it.
    if !f.paced && f.availability == "accepting" {
        add(&f.pacing_text);
    }
    (level, text)
}

fn base_level(f: &Facts, now: u64) -> (&'static str, String) {
    let now_ms = now * 1000;
    let wait = |until_ms: Option<u64>| match until_ms {
        Some(u) if u > now_ms => format!(
            " Resets at {} (in {}).",
            words::clock(u / 1000, f.tz_min),
            words::span(u / 1000 - now)
        ),
        _ => String::new(),
    };
    match f.availability.as_str() {
        "accepting" if f.paced => {
            return (
                "waiting",
                format!("{}.", f.pacing_text.trim_end_matches('.')),
            );
        }
        "accepting" => {}
        "full" => {
            let why = if f.sessions_limit > 0 {
                format!("all {} sessions in use", f.sessions_limit)
            } else {
                f.reason.clone()
            };
            return (
                "full",
                format!("Full: {why}. One frees when a running step ends."),
            );
        }
        "waiting" => {
            let why = match f.windows.iter().find(|w| w.state == "blocked") {
                Some(w) => format!("{} limit reached", w.label),
                None if f.reason.is_empty() => "the provider refuses new work".into(),
                None => f.reason.clone(),
            };
            return (
                "waiting",
                format!(
                    "Waiting: {}.{}",
                    why.trim_end_matches('.'),
                    wait(f.until_ms)
                ),
            );
        }
        "paused" => {
            let text = if f.hold_kind == "manual" {
                let since = f
                    .hold_since_ms
                    .filter(|s| *s > 0)
                    .map_or(String::new(), |s| {
                        format!(" since {}", words::clock(s / 1000, f.tz_min))
                    });
                format!("Paused by you{since}. Resume it on the LLM Providers page.")
            } else {
                format!("Paused: {}.", f.reason.trim_end_matches('.'))
            };
            return ("paused", text);
        }
        "down" => {
            let again = match f.probe_ms {
                Some(p) if p > now_ms => {
                    format!(" Checking again in {}.", words::span(p / 1000 - now))
                }
                _ => String::new(),
            };
            let why = if f.reason.is_empty() {
                "provider not answering"
            } else {
                f.reason.as_str()
            };
            return (
                "down",
                format!("Down: {}.{again}", why.trim_end_matches('.')),
            );
        }
        "not_logged_in" => {
            let how = if f.login.is_empty() {
                "log the adapter in".to_string()
            } else {
                format!("log in with `{}`", f.login.trim())
            };
            return (
                "not_logged_in",
                format!("Not logged in: {how}, then it is checked again."),
            );
        }
        other => {
            return (
                "unknown",
                format!("Status unknown: the daemon does not know the state {other:?}."),
            )
        }
    }
    if !f.reported {
        return (
            "unknown",
            "Status unknown: no report from this account yet.".into(),
        );
    }
    if f.costs_extra_now && !f.metered_always {
        return (
            "extra",
            "Can take work, but bills extra now (overage).".into(),
        );
    }
    // The provider's own warning, or the account's `warn_at` reached.
    let warn: Vec<&Win> = f
        .windows
        .iter()
        .filter(|w| window_is_low(&w.state, w.fraction, f.warn_at))
        .collect();
    if !warn.is_empty() {
        let parts: Vec<String> = warn
            .iter()
            .map(|w| {
                let mut p = w.label.clone();
                if let Some(x) = w.fraction {
                    p += &format!(" {}", words::percent(x));
                }
                if let Some(r) = w.resets_at {
                    p += &format!(", {}", words::resets_short(now, r));
                }
                p
            })
            .collect();
        return ("low", format!("Running low: {}.", parts.join("; ")));
    }
    if let Some(s) = &f.spend {
        if s.amount > 0.0 && s.spent >= f.warn_at * s.amount {
            return (
                "low",
                format!(
                    "Running low: ${:.2} of ${:.2} used {}.",
                    s.spent, s.amount, s.period
                ),
            );
        }
    }
    let figures = match &f.spend {
        Some(s) if s.amount > 0.0 => {
            format!("${:.2} of ${:.2} used {}", s.spent, s.amount, s.period)
        }
        _ => window_figures(&f.windows),
    };
    let text = if figures.is_empty() {
        "Can take work.".to_string()
    } else {
        format!("Can take work: {figures}.")
    };
    ("ok", text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn win(label: &str, f: f64, state: &str) -> Win {
        Win {
            label: label.into(),
            fraction: Some(f),
            state: state.into(),
            resets_at: Some(NOW + 4200),
        }
    }

    fn base() -> Facts {
        Facts {
            availability: "accepting".into(),
            reported: true,
            warn_at: 0.8,
            sessions_limit: 4,
            windows: vec![win("5-hour", 0.41, "ok"), win("weekly", 0.22, "ok")],
            ..Default::default()
        }
    }

    #[test]
    fn window_zones() {
        assert_eq!(window_zone("ok", Some(0.16), 0.8), "ok");
        assert_eq!(window_zone("ok", Some(0.83), 0.8), "low");
        assert_eq!(window_zone("warning", Some(0.4), 0.8), "low");
        assert_eq!(window_zone("blocked", Some(1.0), 0.8), "blocked");
        assert_eq!(window_zone("ok", None, 0.8), "ok");
    }

    #[test]
    fn a_low_level_means_a_low_zone() {
        for (state, x) in [("ok", 0.8), ("ok", 0.95), ("warning", 0.1)] {
            let f = Facts {
                windows: vec![win("w", x, state)],
                ..base()
            };
            assert_eq!(level(&f, NOW).0, "low");
            assert_eq!(window_zone(state, Some(x), f.warn_at), "low");
        }
    }

    #[test]
    fn ok_lists_the_windows() {
        assert_eq!(
            level(&base(), NOW),
            ("ok", "Can take work: 5-hour 41%, weekly 22%.".into())
        );
    }

    #[test]
    fn a_window_at_warn_at_is_low() {
        let f = Facts {
            windows: vec![win("5-hour", 0.82, "warning"), win("weekly", 0.22, "ok")],
            ..base()
        };
        assert_eq!(
            level(&f, NOW),
            ("low", "Running low: 5-hour 82%, resets 1 h 10 m.".into())
        );
    }

    #[test]
    fn warn_at_is_the_boundary_for_windows() {
        let at = |x| Facts {
            windows: vec![win("5-hour", x, "ok")],
            ..base()
        };
        assert_eq!(level(&at(0.8), NOW).0, "low");
        assert_eq!(level(&at(0.79), NOW).0, "ok");
        let f = Facts {
            warn_at: 0.9,
            ..at(0.85)
        };
        assert_eq!(level(&f, NOW).0, "ok");
    }

    #[test]
    fn spend_at_warn_at_is_low_and_just_under_is_ok() {
        let spend = |spent| Facts {
            windows: vec![],
            spend: Some(Spend {
                spent,
                amount: 100.0,
                period: "this cycle",
            }),
            ..base()
        };
        assert_eq!(level(&spend(80.0), NOW).0, "low");
        assert_eq!(
            level(&spend(80.0), NOW).1,
            "Running low: $80.00 of $100.00 used this cycle."
        );
        assert_eq!(level(&spend(79.99), NOW).0, "ok");
        assert_eq!(
            level(&spend(10.0), NOW).1,
            "Can take work: $10.00 of $100.00 used this cycle."
        );
    }

    #[test]
    fn extra_beats_low() {
        let f = Facts {
            costs_extra_now: true,
            windows: vec![win("5-hour", 0.95, "warning")],
            ..base()
        };
        assert_eq!(
            level(&f, NOW),
            (
                "extra",
                "Can take work, but bills extra now (overage).".into()
            )
        );
        // An api account always costs per token: that alone is not `extra`.
        let api = Facts {
            costs_extra_now: true,
            metered_always: true,
            windows: vec![],
            ..base()
        };
        assert_eq!(level(&api, NOW).0, "ok");
    }

    #[test]
    fn full() {
        let f = Facts {
            availability: "full".into(),
            ..base()
        };
        assert_eq!(
            level(&f, NOW),
            (
                "full",
                "Full: all 4 sessions in use. One frees when a running step ends.".into()
            )
        );
    }

    #[test]
    fn waiting_names_the_window_and_the_reset() {
        // NOW is 08:00 UTC, so the reset NOW + 4200 s is at 09:10.
        let f = Facts {
            availability: "waiting".into(),
            until_ms: Some((NOW + 4200) * 1000),
            windows: vec![win("5-hour", 1.0, "blocked")],
            ..base()
        };
        assert_eq!(
            level(&f, NOW),
            (
                "waiting",
                "Waiting: 5-hour limit reached. Resets at 09:10 UTC (in 1 h 10 m).".into()
            )
        );
        let f = Facts {
            availability: "waiting".into(),
            reason: "rate limited".into(),
            windows: vec![],
            ..base()
        };
        assert_eq!(level(&f, NOW).1, "Waiting: rate limited.");
    }

    #[test]
    fn clock_times_follow_the_local_offset() {
        let f = Facts {
            availability: "waiting".into(),
            until_ms: Some((NOW + 4200) * 1000),
            windows: vec![win("5-hour", 1.0, "blocked")],
            tz_min: -480,
            ..base()
        };
        assert_eq!(
            level(&f, NOW).1,
            "Waiting: 5-hour limit reached. Resets at 01:10 (in 1 h 10 m)."
        );
    }

    #[test]
    fn paused_by_hand_and_by_budget() {
        // 09:12 UTC on NOW's day.
        let since = (NOW - NOW % 86400 + 9 * 3600 + 12 * 60) * 1000;
        let f = Facts {
            availability: "paused".into(),
            hold_kind: "manual".into(),
            hold_since_ms: Some(since),
            ..base()
        };
        assert_eq!(
            level(&f, NOW),
            (
                "paused",
                "Paused by you since 09:12 UTC. Resume it on the LLM Providers page.".into()
            )
        );
        let f = Facts {
            availability: "paused".into(),
            hold_kind: "budget".into(),
            reason: "monthly budget $200.00 reached ($201.00 spent)".into(),
            ..base()
        };
        assert_eq!(
            level(&f, NOW).1,
            "Paused: monthly budget $200.00 reached ($201.00 spent)."
        );
    }

    #[test]
    fn down_says_when_it_is_checked_again() {
        let f = Facts {
            availability: "down".into(),
            reason: "provider not answering".into(),
            probe_ms: Some((NOW + 240) * 1000),
            ..base()
        };
        assert_eq!(
            level(&f, NOW),
            (
                "down",
                "Down: provider not answering. Checking again in 4 min.".into()
            )
        );
    }

    #[test]
    fn not_logged_in_says_how() {
        let f = Facts {
            availability: "not_logged_in".into(),
            login: "codex login".into(),
            ..base()
        };
        assert_eq!(
            level(&f, NOW),
            (
                "not_logged_in",
                "Not logged in: log in with `codex login`, then it is checked again.".into()
            )
        );
    }

    #[test]
    fn unknown_without_a_report() {
        let f = Facts {
            reported: false,
            windows: vec![],
            ..base()
        };
        assert_eq!(
            level(&f, NOW),
            (
                "unknown",
                "Status unknown: no report from this account yet.".into()
            )
        );
        // A state the level does not know is unknown too, never ok.
        let f = Facts {
            availability: "sideways".into(),
            ..base()
        };
        assert_eq!(level(&f, NOW).0, "unknown");
        // Not accepting beats no report: a paused account with no report is paused.
        let f = Facts {
            availability: "paused".into(),
            reported: false,
            reason: "held".into(),
            ..base()
        };
        assert_eq!(level(&f, NOW).0, "paused");
    }

    #[test]
    fn a_paced_account_waits_and_a_held_one_stays_held() {
        let f = Facts {
            paced: true,
            pacing_text: "Pacing: the window will not last".into(),
            ..base()
        };
        assert_eq!(
            level(&f, NOW),
            ("waiting", "Pacing: the window will not last.".into())
        );
        let held = Facts {
            availability: "paused".into(),
            reason: "held".into(),
            ..f
        };
        assert_eq!(level(&held, NOW), ("paused", "Paused: held.".into()));
        let lifted = Facts {
            pacing_text: "Climbing fast; used because the other accounts are out".into(),
            ..base()
        };
        assert_eq!(
            level(&lifted, NOW),
            (
                "ok",
                "Can take work: 5-hour 41%, weekly 22%. \
                 Climbing fast; used because the other accounts are out."
                    .into()
            )
        );
    }

    #[test]
    fn a_due_check_and_the_moved_sessions_are_said() {
        let f = Facts {
            availability: "waiting".into(),
            reason: "rate limited".into(),
            windows: vec![],
            check_due: true,
            moved_text: "Claude is out, reset time unknown; 2 sessions moved to Codex".into(),
            ..base()
        };
        assert_eq!(
            level(&f, NOW).1,
            "Waiting: rate limited. The next session will try it. \
             Claude is out, reset time unknown; 2 sessions moved to Codex."
        );
    }

    #[test]
    fn the_moved_sentence_names_the_time_and_where_to() {
        let to = |v: &[(&str, u32)]| -> Vec<(String, u32)> {
            v.iter().map(|(a, n)| (a.to_string(), *n)).collect()
        };
        // NOW is 08:00 UTC.
        assert_eq!(
            moved_sentence(
                "Claude",
                false,
                Some((NOW + 4200) * 1000),
                &to(&[("Codex", 9)]),
                NOW,
                0
            ),
            "Claude is out until 09:10 UTC; 9 sessions moved to Codex"
        );
        assert_eq!(
            moved_sentence("Claude", false, None, &to(&[("Codex", 1)]), NOW, 0),
            "Claude is out, reset time unknown; 1 session moved to Codex"
        );
        assert_eq!(
            moved_sentence(
                "Claude",
                true,
                None,
                &to(&[("Codex", 2), ("Local", 1)]),
                NOW,
                0
            ),
            "Claude is paused; 3 sessions moved: 2 to Codex, 1 to Local"
        );
        // More than a day away: the weekday too.
        let far = moved_sentence(
            "Claude",
            false,
            Some((NOW + 3 * 86400) * 1000),
            &to(&[("Codex", 1)]),
            NOW,
            0,
        );
        assert!(
            far.starts_with(&format!(
                "Claude is out until {}",
                mason_core::local_time::day_hm((NOW + 3 * 86400) * 1000, 0)
            )),
            "{far}"
        );
        assert_eq!(moved_sentence("Claude", false, None, &[], NOW, 0), "");
    }
}
