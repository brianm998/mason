// SPDX-License-Identifier: GPL-3.0-or-later

//! Notifications (Part 19), as decisions over values. The routing table of
//! conditions and channels, quiet hours, the one-reminder rule, the sentence a
//! speaker says, the sound that goes with it, and which of several monitors
//! speaks. Nothing here reads a clock or sends anything: time and the record of
//! what was already delivered come in as arguments.

use std::collections::BTreeMap;

pub const MINUTE_MS: u64 = 60_000;

/// A way to reach the owner. `Monitor` is the visual alert on an open monitor
/// and is never quiet, never muted and never escalated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Channel {
    Monitor,
    Sound,
    Speech,
    Push,
    Email,
    Webhook,
    /// A push straight to the paired iPhones and iPads through Apple's push service.
    Apns,
}

pub const CHANNELS: &[Channel] = &[
    Channel::Monitor,
    Channel::Sound,
    Channel::Speech,
    Channel::Push,
    Channel::Email,
    Channel::Webhook,
    Channel::Apns,
];

impl Channel {
    pub fn name(self) -> &'static str {
        match self {
            Channel::Monitor => "monitor",
            Channel::Sound => "sound",
            Channel::Speech => "speech",
            Channel::Push => "push",
            Channel::Email => "email",
            Channel::Webhook => "webhook",
            Channel::Apns => "apns",
        }
    }
    pub fn parse(s: &str) -> Option<Channel> {
        CHANNELS.iter().copied().find(|c| c.name() == s.trim())
    }
    /// Channels that leave the machine.
    pub fn remote(self) -> bool {
        matches!(
            self,
            Channel::Push | Channel::Email | Channel::Webhook | Channel::Apns
        )
    }
    /// Channels played by a monitor (or the daemon in its place).
    pub fn audible(self) -> bool {
        matches!(self, Channel::Sound | Channel::Speech)
    }
}

/// One channel for a condition and how long to wait before using it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    pub channel: Channel,
    pub after_ms: u64,
}

const fn rule(channel: Channel, after_min: u64) -> Rule {
    Rule {
        channel,
        after_ms: after_min * MINUTE_MS,
    }
}

/// The conditions Part 19 names, as the alert kinds that carry them.
pub const CONDITIONS: &[&str] = &[
    "needs_you",
    "diagnosis",
    "recovery_handoff",
    "failed",
    "landing",
    "landing_frozen",
    "daemon_down",
    "credentials",
    "provider_outage",
    "landed",
    "disk",
    "environment",
    "blocked",
    "host_lost",
    "runtime",
    "definition",
    "tracker",
    "provider_limit",
    "provider_overage",
    "provider_budget",
    "stalled",
    "review",
    "project_ready",
    "release",
    "daemon_bug",
    "numbers",
];

/// Every alert kind the daemon raises. Add a new kind here when it is raised, and give it a route
/// in `Routing::defaults` or name it in `MONITOR_ONLY`: a test fails until one of the two is done.
pub const ALERT_KINDS: &[&str] = &[
    "needs_you",
    "diagnosis",
    "recovery_handoff",
    "failed",
    "landing",
    "landing_frozen",
    "landed",
    "daemon_down",
    "credentials",
    "provider_outage",
    "provider_limit",
    "provider_overage",
    "provider_budget",
    "provider_hold",
    "disk",
    "environment",
    "blocked",
    "host_lost",
    "runtime",
    "definition",
    "tracker",
    "paused",
    "debt",
    "notice",
    "stalled",
    "review",
    "project_ready",
    "release",
    "daemon_bug",
    "numbers",
    "covmap",
    "downtime",
    "exitcov",
    "git_stuck",
    "keychain-locked",
    "known_red",
    "landing-config-refused",
    "landing-config-unread",
    "long_wait",
    "never_fits",
    "node",
    "provider_extra_billing",
    "provider_warning",
    "weakening",
];

/// Kinds that are deliberately shown on the monitor and nothing else: the owner did these
/// themselves (`paused`, `provider_hold` set by hand), they stop nothing (`debt`: a skipped
/// check still owed), or nobody has given them a route yet (from `covmap` on; task 3753 listed
/// them as they were). Every other kind in `ALERT_KINDS` has a route that makes noise.
pub const MONITOR_ONLY: &[&str] = &[
    "paused",
    "debt",
    "provider_hold",
    "notice",
    "covmap",
    "downtime",
    "exitcov",
    "git_stuck",
    "keychain-locked",
    "known_red",
    "landing-config-refused",
    "landing-config-unread",
    "long_wait",
    "never_fits",
    "node",
    "provider_extra_billing",
    "provider_warning",
    "weakening",
];

/// Kinds that mean the whole pipeline has stopped: their reminder repeats every
/// `Routing::repeat_ms` until the alert is acknowledged or clears. Every other kind is
/// reminded once.
pub const REPEATING: &[&str] = &["stalled", "disk"];

/// Kinds whose notices go out in quiet hours too: the owner asked to be paged for them.
pub const IGNORES_QUIET: &[&str] = &["landing_frozen"];

/// Kinds that report something that happened and are never reminded of.
pub const ONCE: &[&str] = &["review", "project_ready"];

/// A daily window in local minutes of the day, `start` up to but not including
/// `end`; a window that ends before it starts runs over midnight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuietHours {
    pub start: u32,
    pub end: u32,
}

impl QuietHours {
    pub fn contains(&self, minute_of_day: u32) -> bool {
        let m = minute_of_day % 1440;
        if self.start == self.end {
            false
        } else if self.start < self.end {
            m >= self.start && m < self.end
        } else {
            m >= self.start || m < self.end
        }
    }
}

/// `"22:00"` to minutes of the day.
pub fn parse_clock(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// `"10m"`, `"1h"`, `"30s"` or bare seconds, as milliseconds.
pub fn parse_span(s: &str) -> Option<u64> {
    let s = s.trim();
    let (n, unit) = match s.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((i, _)) => s.split_at(i),
        None => (s, "s"),
    };
    let n: u64 = n.parse().ok()?;
    let per = match unit.trim() {
        "ms" => 1,
        "s" | "" => 1000,
        "m" | "min" => MINUTE_MS,
        "h" => 60 * MINUTE_MS,
        _ => return None,
    };
    n.checked_mul(per)
}

/// The whole table: what each condition uses, quiet hours per channel, and the
/// single reminder's delay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Routing {
    pub by_kind: BTreeMap<String, Vec<Rule>>,
    pub quiet: BTreeMap<Channel, QuietHours>,
    /// When the one reminder is due, from the alert's start.
    pub reminder_ms: u64,
    /// How often the reminder of a `REPEATING` kind is repeated after the first; `0` is never.
    pub repeat_ms: u64,
    /// How many times a failing delivery is tried, and the wait between tries.
    pub max_attempts: u32,
    pub retry_ms: u64,
}

impl Default for Routing {
    fn default() -> Self {
        Routing::defaults()
    }
}

impl Routing {
    /// Part 19's table.
    pub fn defaults() -> Routing {
        use Channel::*;
        let mut by_kind = BTreeMap::new();
        let mut put = |k: &str, r: Vec<Rule>| {
            by_kind.insert(k.to_string(), r);
        };
        let decision = vec![
            rule(Monitor, 0),
            rule(Sound, 0),
            rule(Speech, 0),
            rule(Push, 10),
            rule(Email, 60),
            rule(Apns, 0),
        ];
        put("needs_you", decision.clone());
        // A diagnosis card of a cause outside the task (s1176): the owner decides it like any card.
        put("diagnosis", decision.clone());
        // The recovery agent could neither fix a task nor recommend an option, and hands it to the
        // owner with a brief (task 1111): as urgent as a decision.
        put("recovery_handoff", decision);
        let broke = vec![
            rule(Monitor, 0),
            rule(Sound, 0),
            rule(Speech, 0),
            rule(Push, 10),
        ];
        // The phone is told at once, since the owner is away from the monitor; it costs nothing
        // when no `[apns]` is set up (the channel is skipped like any channel not configured).
        let mut phone = broke.clone();
        phone.push(rule(Apns, 0));
        put("failed", phone.clone());
        // A release build that failed: the same as a failed task.
        put("release", phone.clone());
        // Conditions that stop work, or the pipeline: the same as `failed`.
        for k in [
            "disk",
            "environment",
            "blocked",
            "host_lost",
            "runtime",
            "definition",
            "tracker",
            "provider_limit",
            "provider_overage",
            "provider_budget",
            "daemon_bug",
            "numbers", // the stage and exit-script numbers are nearly used up
        ] {
            put(k, broke.clone());
        }
        // A landing that stayed frozen past `[notify] frozen_page_after_min` with its recovery
        // ladder spent: the phone, in quiet hours too (see `IGNORES_QUIET`), and the daemon's own
        // voice where no phone channel is set up (the dispatcher decides that).
        put(
            "landing_frozen",
            vec![
                rule(Monitor, 0),
                rule(Sound, 0),
                rule(Speech, 0),
                rule(Push, 0),
                rule(Apns, 0),
            ],
        );
        put("landing", phone); // the base branch is frozen, or a landing is stuck
                               // `paused`, `debt` and `provider_hold` (see `MONITOR_ONLY`) are left unrouted on purpose:
                               // the owner did them, or they stop nothing. `rules` gives them the monitor alone.
        let everything = vec![
            rule(Monitor, 0),
            rule(Sound, 0),
            rule(Speech, 0),
            rule(Push, 0),
            rule(Email, 0),
            rule(Webhook, 0),
        ];
        for k in ["daemon_down", "credentials", "provider_outage", "stalled"] {
            let mut r = everything.clone();
            // The pipeline stopped: the phone is told too.
            if matches!(k, "daemon_down" | "stalled") {
                r.push(rule(Apns, 0));
            }
            put(k, r);
        }
        put(
            "landed",
            vec![rule(Monitor, 0), rule(Speech, 0), rule(Sound, 0)],
        );
        put(
            "review",
            vec![rule(Monitor, 0), rule(Speech, 0), rule(Sound, 0)],
        );
        // A new project's milestone is done and ready to try: good news, not a decision, so the
        // channels of `needs_you` and no reminder rounds (see `ONCE`).
        put(
            "project_ready",
            vec![
                rule(Monitor, 0),
                rule(Sound, 0),
                rule(Speech, 0),
                rule(Push, 10),
                rule(Email, 60),
                rule(Apns, 0),
            ],
        );
        Routing {
            by_kind,
            quiet: BTreeMap::new(),
            reminder_ms: 30 * MINUTE_MS,
            repeat_ms: 120 * MINUTE_MS,
            max_attempts: 3,
            retry_ms: MINUTE_MS,
        }
    }

    /// A condition the table does not name is shown on the monitor and nothing else.
    pub fn rules(&self, kind: &str) -> Vec<Rule> {
        self.by_kind
            .get(kind)
            .cloned()
            .unwrap_or_else(|| vec![rule(Channel::Monitor, 0)])
    }

    /// Replace a condition's channels (the owner's choice).
    pub fn set(&mut self, kind: &str, rules: Vec<Rule>) {
        self.by_kind.insert(kind.to_string(), rules);
    }

    /// Which reminder round `now` is in for an alert that began at `since_ms`: 0 is the first
    /// reminder; later rounds exist only for `REPEATING` kinds with a non-zero `repeat_ms`.
    pub fn reminder_round(&self, kind: &str, since_ms: u64, now_ms: u64) -> u64 {
        if self.repeat_ms == 0 || !REPEATING.contains(&kind) {
            return 0;
        }
        let first = since_ms.saturating_add(self.reminder_ms);
        now_ms.saturating_sub(first) / self.repeat_ms
    }

    pub fn is_quiet(&self, c: Channel, minute_of_day: u32) -> bool {
        c != Channel::Monitor
            && self
                .quiet
                .get(&c)
                .is_some_and(|q| q.contains(minute_of_day))
    }
}

/// Initial notice, or the one reminder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Delivery {
    Initial,
    Reminder,
}

impl Delivery {
    pub fn name(self) -> &'static str {
        match self {
            Delivery::Initial => "initial",
            Delivery::Reminder => "reminder",
        }
    }
}

/// What the record says about one alert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlertState {
    pub since_ms: u64,
    pub acked: bool,
}

/// One try at delivering, from the record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attempt {
    pub channel: Channel,
    pub delivery: Delivery,
    pub ok: bool,
    /// The refusal will not pass by waiting: do not try again.
    pub permanent: bool,
    pub at_ms: u64,
}

/// What is due for a condition that is still true. Nothing for an acknowledged
/// alert; each channel's initial notice once its delay has passed and it is not
/// in quiet hours; and, once, a reminder on every channel that carried the
/// initial notice, `reminder_ms` after the start (and again every `repeat_ms` for the kinds in
/// `REPEATING`, only where the initial notice arrived). A delivery that failed is
/// tried again after `retry_ms`, up to `max_attempts` times, and then given up
/// on: there are no loops. A notice that was never due before the alert cleared
/// is never sent, because a cleared alert is not asked about.
pub fn due(
    r: &Routing,
    kind: &str,
    st: AlertState,
    done: &[Attempt],
    now_ms: u64,
    minute_of_day: u32,
) -> Vec<(Channel, Delivery)> {
    if st.acked {
        return vec![];
    }
    let quiet = |c: Channel| !IGNORES_QUIET.contains(&kind) && r.is_quiet(c, minute_of_day);
    let round = r.reminder_round(kind, st.since_ms, now_ms);
    // Attempts at or after this time belong to the current reminder round (all of them in round 0).
    let round_start = if round == 0 {
        0
    } else {
        st.since_ms + r.reminder_ms + round * r.repeat_ms
    };
    let settled = |c: Channel, d: Delivery| -> Option<bool> {
        // Some(true): delivered. Some(false): given up on or waiting to retry. None: not tried.
        let from = if d == Delivery::Reminder {
            round_start
        } else {
            0
        };
        let tries: Vec<&Attempt> = done
            .iter()
            .filter(|a| a.channel == c && a.delivery == d && a.at_ms >= from)
            .collect();
        if tries.iter().any(|a| a.ok) {
            return Some(true);
        }
        if tries.iter().any(|a| a.permanent) {
            return Some(false);
        }
        let last = tries.iter().map(|a| a.at_ms).max()?;
        if tries.len() as u32 >= r.max_attempts || now_ms < last + r.retry_ms {
            return Some(false);
        }
        None
    };
    let mut out = vec![];
    let rules = r.rules(kind);
    for ru in &rules {
        if ru.channel == Channel::Monitor || quiet(ru.channel) {
            continue;
        }
        if now_ms >= st.since_ms + ru.after_ms && settled(ru.channel, Delivery::Initial).is_none() {
            out.push((ru.channel, Delivery::Initial));
        }
    }
    if now_ms >= st.since_ms + r.reminder_ms && !ONCE.contains(&kind) {
        for ru in &rules {
            if ru.channel == Channel::Monitor || quiet(ru.channel) {
                continue;
            }
            // Only where the initial notice arrived, and was due before the reminder was: an
            // escalation that only just went out is its own nudge.
            if ru.after_ms <= r.reminder_ms
                && settled(ru.channel, Delivery::Initial) == Some(true)
                && settled(ru.channel, Delivery::Reminder).is_none()
            {
                out.push((ru.channel, Delivery::Reminder));
            }
        }
    }
    out
}

// ---- what is said ----------------------------------------------------------------------

/// Announcement sound families, ordered from most urgent to least urgent for folded speech.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Sound {
    Decision,
    Broke,
    Landed,
    Info,
}

impl Sound {
    pub fn name(self) -> &'static str {
        match self {
            Sound::Decision => "decision",
            Sound::Broke => "broke",
            Sound::Landed => "landed",
            Sound::Info => "info",
        }
    }
    /// The macOS system sound used when no user preference overrides the family.
    pub fn default_sound(self) -> &'static str {
        match self {
            Sound::Decision => "Ping",
            Sound::Broke => "Basso",
            Sound::Landed => "Glass",
            Sound::Info => "Tink",
        }
    }

    pub fn parse(s: &str) -> Option<Sound> {
        [Sound::Decision, Sound::Broke, Sound::Landed, Sound::Info]
            .into_iter()
            .find(|k| k.name() == s)
    }
}

/// The kinds that make the decision sound.
pub const DECISION_KINDS: &[&str] = &["needs_you", "diagnosis", "recovery_handoff"];
/// The kinds that make the "broke" sound.
pub const BROKE_KINDS: &[&str] = &[
    "failed",
    "release",
    "daemon_bug",
    "landing",
    "landing_frozen",
    "daemon_down",
    "credentials",
    "provider_outage",
    "stalled",
    "environment",
    "runtime",
    "definition",
    "disk",
    "blocked",
    "host_lost",
    "tracker",
    "provider_limit",
    "provider_overage",
    "provider_budget",
    "git_stuck",
    "numbers",
];

pub fn sound_for(kind: &str) -> Sound {
    if DECISION_KINDS.contains(&kind) {
        Sound::Decision
    } else if BROKE_KINDS.contains(&kind) {
        Sound::Broke
    } else if kind == "landed" {
        Sound::Landed
    } else {
        Sound::Info
    }
}

/// Where the monitors show an open alert (#1259). Each alert is shown in exactly one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// A task's alert: the monitors list the task while it is open (the Needs you, Proposed
    /// or Failed section, or its row's wait line) and its page holds the text.
    Attention,
    /// A banner the header already builds from the same condition (pauses, SSH keys, the
    /// definition, a landing freeze, the provider holds): no second banner.
    Banner,
    /// A banner of its own, built from the open alert: its full text, gone when it clears.
    Header,
    /// Decided by the alert's key: see [`place_of`].
    ByKey,
}

/// The place of every alert kind that is spoken or repeated. A kind spoken with no entry here
/// is a defect (a test over the kinds fails); a kind not listed still shows, as a `Header`
/// banner, so it is never invisible.
pub const KIND_PLACES: &[(&str, Place)] = &[
    ("needs_you", Place::Attention),
    ("diagnosis", Place::Attention),
    ("recovery_handoff", Place::Header),
    ("failed", Place::Attention),
    ("blocked", Place::Attention),
    ("environment", Place::ByKey),
    ("landing", Place::ByKey),
    ("landing_frozen", Place::Header),
    ("credentials", Place::Banner),
    ("provider_outage", Place::Banner),
    ("provider_limit", Place::Banner),
    ("provider_overage", Place::Banner),
    ("provider_budget", Place::Banner),
    ("provider_hold", Place::Banner),
    ("provider_warning", Place::Banner),
    ("provider_extra_billing", Place::Banner),
    ("definition", Place::Banner),
    ("paused", Place::Banner),
    ("daemon_bug", Place::Header),
    ("daemon_down", Place::Header),
    ("stalled", Place::Header),
    ("runtime", Place::Header),
    ("disk", Place::Header),
    ("host_lost", Place::Header),
    ("tracker", Place::Header),
    ("git_stuck", Place::Header),
    ("numbers", Place::Header),
    ("review", Place::Header),
    ("project_ready", Place::Header),
    ("release", Place::Header),
    ("debt", Place::Header),
    ("known_red", Place::Header),
    ("never_fits", Place::Header),
    ("long_wait", Place::Header),
    ("node", Place::Header),
    ("keychain-locked", Place::Header),
];

/// Alert keys that name a task or a condition the header already shows, by prefix.
const SHOWN_ELSEWHERE: &[(&str, Place)] = &[
    ("question:", Place::Attention),
    ("proposed:", Place::Attention),
    ("approval:", Place::Attention),
    ("circling:", Place::Attention),
    ("failed:", Place::Attention),
    ("held-blocker:", Place::Attention),
    ("environment:", Place::Attention),
    ("diagnosis:", Place::Attention),
    ("red-fix:", Place::Attention),
    ("push-auth:", Place::Banner),
    ("paused:", Place::Banner),
    ("definition:", Place::Banner),
    ("frozen:", Place::Banner),
    ("account-hold:", Place::Banner),
    ("extra-billing:", Place::Banner),
    ("usage-warn:", Place::Banner),
    // An extension notice that fails or needs approving has no task: a bar row of its own.
    ("notice-failed:", Place::Header),
    ("notice-approval:", Place::Header),
];

/// Where the open alert `key` of `kind` shows in the monitors.
pub fn place_of(key: &str, kind: &str) -> Place {
    // A project's agent CLI that cannot start asks for the owner but names no task.
    if key.starts_with("agent-bin:") {
        return Place::Header;
    }
    if let Some((_, p)) = SHOWN_ELSEWHERE.iter().find(|(pre, _)| key.starts_with(pre)) {
        return *p;
    }
    match KIND_PLACES.iter().find(|(k, _)| *k == kind) {
        Some((_, Place::Header | Place::ByKey)) | None => Place::Header,
        Some((_, p)) => *p,
    }
}

fn one_line(s: &str, max: usize) -> String {
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = s
        .trim_end_matches(['.', ':', ';', ',', '?', '!'])
        .to_string();
    if s.chars().count() <= max {
        s
    } else {
        let cut: String = s.chars().take(max).collect();
        format!("{}…", cut.trim_end())
    }
}

/// The first few words of a title, for speaking: cut at a word boundary, with any tail after a
/// colon, dash or parenthesis dropped, and backticks and `#` removed.
pub fn short_title(title: &str) -> String {
    let mut t = title.replace(['`', '#'], "");
    for sep in [": ", " - ", " \u{2014} ", "("] {
        if let Some(i) = t.find(sep) {
            t.truncate(i);
        }
    }
    let words: Vec<&str> = t.split_whitespace().take(5).collect();
    words
        .join(" ")
        .trim_end_matches(['.', ':', ';', ',', '-', '?', '!'])
        .to_string()
}

/// How a task is named aloud: `<project> issue <n>, <short title>`.
pub fn spoken_subject(project: &str, id: u64, title: &str) -> String {
    let short = short_title(title);
    if short.is_empty() {
        format!("{project} issue {id}")
    } else {
        format!("{project} issue {id}, {short}")
    }
}

/// Lower-case every all-capitals word of two or more letters, so the voice reads it as a word and
/// never spells it out. Mixed case and single letters stay as they are.
pub fn speakable(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.chars().count() >= 2 && run.chars().all(|c| c.is_uppercase()) {
            out.push_str(&run.to_lowercase());
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in s.chars() {
        if c.is_alphabetic() {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// One short line for a batch of announcements: how many, of what, in which project.
/// Each item is (kind, project), with an empty project for pipeline-wide alerts.
pub fn summary_sentence(items: &[(String, String)]) -> String {
    #[derive(Default)]
    struct Kind<'a> {
        name: &'a str,
        count: usize,
        projects: Vec<(&'a str, usize)>,
    }

    let mut kinds: Vec<Kind<'_>> = Vec::new();
    for (kind, project) in items {
        let index = kinds
            .iter()
            .position(|k| k.name == kind)
            .unwrap_or_else(|| {
                kinds.push(Kind {
                    name: kind,
                    ..Kind::default()
                });
                kinds.len() - 1
            });
        let k = &mut kinds[index];
        k.count += 1;
        match k.projects.iter_mut().find(|(name, _)| *name == project) {
            Some((_, count)) => *count += 1,
            None => k.projects.push((project, 1)),
        }
    }
    // The most counted come first. Ties keep the order first seen.
    kinds.sort_by_key(|k| std::cmp::Reverse(k.count));
    for k in &mut kinds {
        k.projects.sort_by_key(|p| std::cmp::Reverse(p.1));
    }
    let text = match kinds.as_slice() {
        [] => "0 tasks need a look; come have a look".to_string(),
        [k] => format!(
            "{} {}; come have a look",
            summary_projects(&k.projects, k.name != "release"),
            summary_verb(k.name, k.count, false)
        ),
        _ => {
            let mut parts: Vec<_> = kinds
                .iter()
                .take(3)
                .map(|k| {
                    format!(
                        "{} {}",
                        summary_projects(&k.projects, false),
                        summary_verb(k.name, k.count, true)
                    )
                })
                .collect();
            if kinds.len() > 3 {
                let rest: usize = kinds.iter().skip(3).map(|k| k.count).sum();
                parts.push(format!("and {rest} others"));
            }
            format!(
                "{} tasks need you: {}; come have a look",
                items.len(),
                parts.join(", ")
            )
        }
    };
    format!("{}.", speakable(&text))
}

fn summary_projects(projects: &[(&str, usize)], task_noun: bool) -> String {
    let mut parts: Vec<_> = projects
        .iter()
        .take(3)
        .map(|(project, count)| {
            let mut part = count.to_string();
            if !project.is_empty() {
                part.push(' ');
                part.push_str(project);
            }
            if task_noun || (projects.len() > 1 && project.is_empty()) {
                part.push_str(if *count == 1 { " task" } else { " tasks" });
            }
            part
        })
        .collect();
    if projects.len() > 3 {
        let rest: usize = projects.iter().skip(3).map(|p| p.1).sum();
        parts.push(format!("{rest} others"));
    }
    match parts.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, first)) => format!("{} and {last}", first.join(", ")),
        None => String::new(),
    }
}

fn summary_verb(kind: &str, count: usize, short: bool) -> &'static str {
    let one = count == 1;
    match (kind, one, short) {
        ("failed", _, true) => "failed",
        ("failed", false, false) => "have failed",
        ("failed", true, false) => "has failed",
        ("needs_you" | "diagnosis" | "recovery_handoff", false, _) => "need a decision",
        ("needs_you" | "diagnosis" | "recovery_handoff", true, _) => "needs a decision",
        ("release", true, _) => "release failed",
        ("release", false, _) => "releases failed",
        ("approval" | "proposal" | "proposed", _, true) => "waiting for approval",
        ("approval" | "proposal" | "proposed", false, false) => "are waiting for your approval",
        ("approval" | "proposal" | "proposed", true, false) => "is waiting for your approval",
        ("landed", _, true) => "landed",
        ("landed", false, false) => "have landed",
        ("landed", true, false) => "has landed",
        (_, false, _) => "need a look",
        (_, true, _) => "needs a look",
    }
}

/// The one sentence: the task, what happened or is wrong, what to do. `subject` is how the task
/// is named aloud (see `spoken_subject`); `detail` is the question or the reason. The verb
/// follows the short subject, and nothing in the result is all capitals.
pub fn sentence(kind: &str, subject: &str, detail: &str, reminder: bool) -> String {
    // A diagnosis' line is already the sentence: `#<task>: <cause>. Recommended: <label>.`
    if matches!(kind, "diagnosis" | "recovery_handoff") && !detail.trim().is_empty() {
        let text = speakable(&one_line(detail, 400));
        let text = if reminder {
            format!("Reminder: {text}")
        } else {
            text
        };
        return format!("{}.", text.trim_end_matches('.'));
    }
    let subject = one_line(subject, 80);
    let long = match kind {
        "landing_frozen" => 400,
        "release" => 200,
        _ => 100,
    };
    let detail = one_line(detail, long);
    let text = match kind {
        "landing_frozen" => format!("Landing is frozen and nothing is lifting it: {detail}"),
        "needs_you" if detail.is_empty() => {
            format!("{subject}, needs a decision; open the card and answer it")
        }
        "needs_you" => format!("{subject}, needs a decision on {detail}"),
        "approval" => format!("{subject}, is waiting for your approval; approve or reject it"),
        "proposal" => {
            format!("{subject}, is proposed and waiting for your approval; approve or reject it")
        }
        "failed" if detail.is_empty() => format!("{subject}, failed; open it to retry or cancel"),
        "failed" => format!("{subject}, failed because {detail}; open it to retry or cancel"),
        "landing" => format!("{subject}, {detail}; open the landing queue to see why"),
        // The line is already the whole sentence: `#<task>: <cause>. Recommended: <label>.`
        "diagnosis" => format!("{subject}, has a diagnosis to decide"),
        "disk" if detail.is_empty() => "MASON is stopped: disk is nearly full".into(),
        "disk" => format!("MASON is stopped: disk is nearly full, {detail}"),
        "landed" => format!("{subject}, has landed"),
        // The subject is the whole line: "<project>: Milestone N is done and ready for you to test".
        "project_ready" => subject,
        // The line is the whole sentence: "<project> <version> build <n> failed: <reason>".
        "release" if !detail.is_empty() => detail,
        // The line is already a sentence: "Pipeline review: 4 proposed, ...".
        "review" if !detail.is_empty() => detail,
        "daemon_down" => "MASON has lost its daemon; check that mason D is running".into(),
        "credentials" => {
            format!("{subject}, the agent is not logged in; renew the token in claude.env or log in again (`claude /login`); work resumes at the next check, or `mason account release <name>` resumes it now")
        }
        "provider_outage" => format!("{subject}, the provider is down; work resumes by itself"),
        _ if detail.is_empty() => format!("{subject}, needs a look"),
        _ => format!("{subject}, {detail}; open it to look"),
    };
    let text = speakable(&text);
    let text = if reminder {
        format!("Reminder: {text}")
    } else {
        text
    };
    format!("{}.", text.trim_end_matches('.'))
}

// ---- who speaks ------------------------------------------------------------------------

/// A client that asked to speak, and when it last did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub client: String,
    pub at_ms: u64,
}

/// How long a speaker may be silent before another takes over.
pub const TAKEOVER_MS: u64 = 30_000;

/// Which client speaks. The current speaker keeps the job while it keeps
/// claiming; if it stops for `TAKEOVER_MS` the most recently active other
/// client takes over. With no current speaker the owner's preferred client wins
/// when it is active, otherwise the most recently active one. `claims` holds
/// every unmuted client's latest claim.
pub fn elect(
    claims: &[Claim],
    now_ms: u64,
    current: Option<&str>,
    preferred: Option<&str>,
) -> Option<String> {
    let fresh: Vec<&Claim> = claims
        .iter()
        .filter(|c| now_ms.saturating_sub(c.at_ms) < TAKEOVER_MS)
        .collect();
    if let Some(cur) = current {
        if fresh.iter().any(|c| c.client == cur) {
            return Some(cur.to_string());
        }
    }
    if let Some(p) = preferred {
        if fresh.iter().any(|c| c.client == p) {
            return Some(p.to_string());
        }
    }
    fresh
        .iter()
        .max_by(|a, b| a.at_ms.cmp(&b.at_ms).then_with(|| b.client.cmp(&a.client)))
        .map(|c| c.client.clone())
}

/// Should the daemon speak itself? Only when speech is on, and no monitor,
/// muted or not, has been heard from within the takeover time.
pub fn daemon_should_speak(enabled: bool, last_claim_ms: Option<u64>, now_ms: u64) -> bool {
    enabled && last_claim_ms.is_none_or(|t| now_ms.saturating_sub(t) >= TAKEOVER_MS)
}

#[cfg(test)]
mod tests {
    use super::{place_of, Place, BROKE_KINDS, DECISION_KINDS, KIND_PLACES};

    #[test]
    fn every_spoken_alert_kind_has_a_declared_place_in_the_monitors() {
        for k in BROKE_KINDS.iter().chain(DECISION_KINDS) {
            assert!(
                KIND_PLACES.iter().any(|(d, _)| d == k),
                "alert kind `{k}` is spoken but has no declared place in KIND_PLACES (#1259)"
            );
        }
        let mut seen = vec![];
        for (k, _) in KIND_PLACES {
            assert!(!seen.contains(k), "`{k}` is declared twice");
            seen.push(k);
        }
    }

    #[test]
    fn alerts_shown_elsewhere_are_not_shown_twice() {
        assert_eq!(place_of("question:4", "needs_you"), Place::Attention);
        assert_eq!(place_of("agent-bin:p", "needs_you"), Place::Header);
        assert_eq!(place_of("push-auth:p", "landing"), Place::Banner);
        assert_eq!(place_of("frozen:p", "landing"), Place::Banner);
        assert_eq!(place_of("landing:1:tracker", "tracker"), Place::Header);
        assert_eq!(place_of("cpu-reading", "environment"), Place::Header);
        assert_eq!(place_of("environment:3", "environment"), Place::Attention);
        assert_eq!(place_of("whatever", "unlisted-kind"), Place::Header);
        assert_eq!(
            place_of("recovery-handoff:3:9", "recovery_handoff"),
            Place::Header
        );
    }

    fn items(v: &[(&str, &str, usize)]) -> Vec<(String, String)> {
        v.iter()
            .flat_map(|(k, p, c)| std::iter::repeat_n((k.to_string(), p.to_string()), *c))
            .collect()
    }

    #[test]
    fn summary_one_kind_one_project() {
        assert_eq!(
            summary_sentence(&items(&[("failed", "mason", 3)])),
            "3 mason tasks have failed; come have a look."
        );
    }

    #[test]
    fn summary_two_projects_drops_the_name() {
        // There is no shared project name for the whole batch. Each count names its own.
        assert_eq!(
            summary_sentence(&items(&[("landed", "star", 3), ("landed", "mason", 5)])),
            "5 mason tasks and 3 star tasks have landed; come have a look."
        );
    }

    #[test]
    fn summary_mixed_kinds_most_counted_first() {
        let s = summary_sentence(&items(&[
            ("approval", "mason", 3),
            ("failed", "mason", 20),
            ("needs_you", "mason", 4),
        ]));
        assert_eq!(
            s,
            "27 tasks need you: 20 mason failed, 4 mason need a decision, 3 mason waiting for approval; come have a look."
        );
    }

    #[test]
    fn summary_folds_projects_past_three() {
        let s = summary_sentence(&items(&[
            ("landed", "star", 2),
            ("landed", "mason", 5),
            ("landed", "delta", 1),
            ("landed", "orbit", 3),
            ("landed", "luna", 1),
        ]));
        assert_eq!(s, "5 mason tasks, 3 orbit tasks, 2 star tasks and 2 others have landed; come have a look.");
    }

    #[test]
    fn summary_mixed_kinds_names_projects() {
        let s = summary_sentence(&items(&[
            ("failed", "star", 2),
            ("needs_you", "mason", 1),
            ("landed", "mason", 5),
        ]));
        assert_eq!(s, "8 tasks need you: 5 mason landed, 2 star failed, 1 mason needs a decision; come have a look.");
    }

    #[test]
    fn summary_counts_projectless_rows() {
        assert_eq!(
            summary_sentence(&items(&[("landed", "mason", 2), ("landed", "", 1)])),
            "2 mason tasks and 1 task have landed; come have a look."
        );
        assert_eq!(
            summary_sentence(&items(&[("failed", "", 3)])),
            "3 tasks have failed; come have a look."
        );
    }

    #[test]
    fn summary_folds_kinds_past_three() {
        let s = summary_sentence(&items(&[
            ("failed", "a", 5),
            ("needs_you", "a", 4),
            ("approval", "a", 3),
            ("landed", "a", 2),
            ("disk", "a", 1),
        ]));
        assert!(s.contains("and 3 others"), "{s}");
        assert!(!s.contains("landed"), "{s}");
    }

    #[test]
    fn summary_is_short_and_not_shouted() {
        let kinds = [
            "failed",
            "needs_you",
            "approval",
            "landed",
            "a",
            "b",
            "c",
            "d",
        ];
        let v: Vec<(String, String)> = (0..50)
            .map(|i| (kinds[i % 8].to_string(), "MASON".to_string()))
            .collect();
        let s = summary_sentence(&v);
        assert!(s.split_whitespace().count() <= 25, "{s}");
        assert!(!s.split_whitespace().any(|w| {
            let w = w.trim_matches(|c: char| !c.is_alphabetic());
            w.len() >= 2 && w.chars().all(|c| c.is_uppercase())
        }));
    }
    use super::*;

    #[test]
    fn daemon_down_is_spoken_as_mason_d() {
        let s = sentence("daemon_down", "MASON", "", false);
        assert!(s.contains("mason D"), "{s}");
        assert!(!s.contains("masond"), "{s}");
    }

    fn st(since: u64) -> AlertState {
        AlertState {
            since_ms: since,
            acked: false,
        }
    }

    fn attempt(c: Channel, d: Delivery, ok: bool, at: u64) -> Attempt {
        Attempt {
            channel: c,
            delivery: d,
            ok,
            permanent: false,
            at_ms: at,
        }
    }

    #[test]
    fn an_initial_notice_that_expired_unheard_is_not_delivered() {
        let r = Routing::defaults();
        // Queued and dropped: nothing was recorded, so the sound is still due, and no reminder
        // for a channel that never carried the initial notice, however late it is.
        let late = 2 * 60 * MINUTE_MS;
        let got = due(&r, "failed", st(0), &[], late, 0);
        assert!(got.contains(&(Channel::Sound, Delivery::Initial)));
        assert!(got.contains(&(Channel::Speech, Delivery::Initial)));
        assert!(!got.iter().any(|x| x.1 == Delivery::Reminder));
        // Heard later: only then does the reminder follow.
        let heard = [attempt(Channel::Sound, Delivery::Initial, true, late)];
        let got = due(&r, "failed", st(0), &heard, late, 0);
        assert!(got.contains(&(Channel::Sound, Delivery::Reminder)));
        assert!(!got.contains(&(Channel::Speech, Delivery::Reminder)));
    }

    #[test]
    fn every_raised_kind_is_routed_or_named_monitor_only() {
        let r = Routing::defaults();
        for k in ALERT_KINDS {
            let routed = r.by_kind.contains_key(*k);
            let mon = MONITOR_ONLY.contains(k);
            assert!(routed != mon, "{k} must be routed xor named monitor-only");
            if mon {
                assert_eq!(r.rules(k), vec![rule(Channel::Monitor, 0)], "{k}");
                assert!(!CONDITIONS.contains(k), "{k}");
            } else {
                assert!(CONDITIONS.contains(k), "{k} missing from CONDITIONS");
            }
        }
        for k in CONDITIONS {
            assert!(ALERT_KINDS.contains(k), "{k} not in ALERT_KINDS");
        }
    }

    #[test]
    fn project_ready_is_good_news_with_the_info_sound_and_no_reminder() {
        let r = Routing::defaults();
        let got: Vec<Channel> = r.rules("project_ready").iter().map(|x| x.channel).collect();
        assert!(got.contains(&Channel::Monitor) && got.contains(&Channel::Speech));
        assert_eq!(sound_for("project_ready"), Sound::Info);
        assert!(ONCE.contains(&"project_ready"));
        assert_eq!(
            sentence(
                "project_ready",
                "notes: Milestone 1 is done and ready for you to test",
                "",
                false
            ),
            "notes: Milestone 1 is done and ready for you to test."
        );
    }

    #[test]
    fn disk_makes_sound_and_speech_at_once_and_pushes_after_ten_minutes() {
        assert_eq!(
            channels("disk"),
            vec![
                (Channel::Monitor, 0),
                (Channel::Sound, 0),
                (Channel::Speech, 0),
                (Channel::Push, 10)
            ]
        );
        assert_eq!(sound_for("disk"), Sound::Broke);
        let r = Routing::defaults();
        let now = 5_000_000;
        let s = st(now);
        let first = due(&r, "disk", s, &[], now, 0);
        assert_eq!(
            first,
            vec![
                (Channel::Sound, Delivery::Initial),
                (Channel::Speech, Delivery::Initial)
            ]
        );
        let later = due(&r, "disk", s, &[], now + 10 * MINUTE_MS, 0);
        assert!(later.contains(&(Channel::Push, Delivery::Initial)));
    }

    fn channels(kind: &str) -> Vec<(Channel, u64)> {
        Routing::defaults()
            .rules(kind)
            .iter()
            .map(|r| (r.channel, r.after_ms / MINUTE_MS))
            .collect()
    }

    #[test]
    fn the_defaults_are_part_19s_table() {
        use Channel::*;
        assert_eq!(
            channels("needs_you"),
            vec![
                (Monitor, 0),
                (Sound, 0),
                (Speech, 0),
                (Push, 10),
                (Email, 60),
                (Apns, 0)
            ]
        );
        for k in ["failed", "landing"] {
            assert_eq!(
                channels(k),
                vec![(Monitor, 0), (Sound, 0), (Speech, 0), (Push, 10), (Apns, 0)]
            );
        }
        for k in ["daemon_down", "credentials", "provider_outage", "stalled"] {
            let c: Vec<Channel> = channels(k).into_iter().map(|x| x.0).collect();
            let phone = matches!(k, "daemon_down" | "stalled");
            let mut want = vec![Monitor, Sound, Speech, Push, Email, Webhook];
            if phone {
                want.push(Apns);
            }
            assert_eq!(c, want, "{k}");
            assert!(channels(k).iter().all(|x| x.1 == 0));
        }
        // Conditions that only stop one thing do not wake the phone.
        assert!(channels("disk").iter().all(|x| x.0 != Apns));
        for kind in ["landed", "review"] {
            assert_eq!(channels(kind), vec![(Monitor, 0), (Speech, 0), (Sound, 0)]);
        }
        assert_eq!(channels("something_else"), vec![(Monitor, 0)]);
    }

    #[test]
    fn an_alert_is_delivered_once_per_channel_and_waits_for_its_delay() {
        let r = Routing::defaults();
        let now = 1_000;
        let d = due(&r, "needs_you", st(now), &[], now, 12 * 60);
        assert_eq!(
            d,
            vec![
                (Channel::Sound, Delivery::Initial),
                (Channel::Speech, Delivery::Initial),
                (Channel::Apns, Delivery::Initial)
            ]
        );
        let done = vec![
            attempt(Channel::Sound, Delivery::Initial, true, now),
            attempt(Channel::Speech, Delivery::Initial, true, now),
            attempt(Channel::Apns, Delivery::Initial, true, now),
        ];
        assert!(due(&r, "needs_you", st(now), &done, now + 5 * MINUTE_MS, 0).is_empty());
        // Push follows after ten minutes, email after an hour.
        let d = due(&r, "needs_you", st(now), &done, now + 10 * MINUTE_MS, 0);
        assert_eq!(d, vec![(Channel::Push, Delivery::Initial)]);
    }

    #[test]
    fn one_reminder_then_silence() {
        let r = Routing::defaults();
        let mut done = vec![
            attempt(Channel::Sound, Delivery::Initial, true, 0),
            attempt(Channel::Speech, Delivery::Initial, true, 0),
            attempt(Channel::Apns, Delivery::Initial, true, 0),
            attempt(Channel::Push, Delivery::Initial, true, 10 * MINUTE_MS),
        ];
        assert!(due(&r, "needs_you", st(0), &done, r.reminder_ms - 1, 0).is_empty());
        let at = r.reminder_ms;
        let d = due(&r, "needs_you", st(0), &done, at, 0);
        assert_eq!(
            d,
            vec![
                (Channel::Sound, Delivery::Reminder),
                (Channel::Speech, Delivery::Reminder),
                (Channel::Push, Delivery::Reminder),
                (Channel::Apns, Delivery::Reminder)
            ]
        );
        for (c, _) in &d {
            done.push(attempt(*c, Delivery::Reminder, true, at));
        }
        // The hour-mark email goes once; it is not reminded, and nothing else repeats.
        let later = due(&r, "needs_you", st(0), &done, 100 * MINUTE_MS, 0);
        assert_eq!(later, vec![(Channel::Email, Delivery::Initial)]);
        done.push(attempt(
            Channel::Email,
            Delivery::Initial,
            true,
            100 * MINUTE_MS,
        ));
        assert!(due(&r, "needs_you", st(0), &done, 100_000 * MINUTE_MS, 0).is_empty());
    }

    fn heard(
        kind: &str,
        r: &Routing,
        done: &mut Vec<Attempt>,
        at: u64,
    ) -> Vec<(Channel, Delivery)> {
        let d = due(r, kind, st(0), done, at, 0);
        for (c, dl) in &d {
            done.push(attempt(*c, *dl, true, at));
        }
        d
    }

    #[test]
    fn stalled_repeats_at_each_interval_and_failed_does_not() {
        let r = Routing::defaults();
        assert_eq!(r.repeat_ms, 120 * MINUTE_MS);
        for kind in ["stalled", "disk"] {
            let mut done = vec![];
            let first = heard(kind, &r, &mut done, 0);
            assert!(first.iter().all(|x| x.1 == Delivery::Initial) && !first.is_empty());
            heard(kind, &r, &mut done, 10 * MINUTE_MS); // the push escalation
            let at = r.reminder_ms;
            let rem = heard(kind, &r, &mut done, at);
            assert!(
                !rem.is_empty() && rem.iter().all(|x| x.1 == Delivery::Reminder),
                "{kind}"
            );
            // Nothing between rounds.
            assert!(due(&r, kind, st(0), &done, at + r.repeat_ms - 1, 0).is_empty());
            for k in 1..4u64 {
                let t = at + k * r.repeat_ms;
                let again = heard(kind, &r, &mut done, t);
                assert_eq!(again.len(), rem.len(), "{kind} round {k}");
                assert!(heard(kind, &r, &mut done, t + 1).is_empty());
            }
        }
        let mut done = vec![];
        heard("failed", &r, &mut done, 0);
        heard("failed", &r, &mut done, 10 * MINUTE_MS);
        assert!(!heard("failed", &r, &mut done, r.reminder_ms).is_empty());
        assert!(due(
            &r,
            "failed",
            st(0),
            &done,
            r.reminder_ms + 5 * r.repeat_ms,
            0
        )
        .is_empty());
    }

    #[test]
    fn a_repeat_goes_only_where_the_first_notice_arrived() {
        let r = Routing::defaults();
        let done = vec![attempt(Channel::Sound, Delivery::Initial, true, 0)];
        let d = due(&r, "stalled", st(0), &done, r.reminder_ms + r.repeat_ms, 0);
        assert!(d.contains(&(Channel::Sound, Delivery::Reminder)));
        assert!(d
            .iter()
            .all(|x| x.1 == Delivery::Initial || x.0 == Channel::Sound));
    }

    #[test]
    fn repeats_stop_when_acknowledged_and_wait_out_quiet_hours() {
        let mut r = Routing::defaults();
        let mut done = vec![];
        heard("stalled", &r, &mut done, 0);
        heard("stalled", &r, &mut done, r.reminder_ms);
        let t = r.reminder_ms + r.repeat_ms;
        let acked = AlertState {
            since_ms: 0,
            acked: true,
        };
        assert!(due(&r, "stalled", acked, &done, t, 0).is_empty());
        r.quiet.insert(
            Channel::Sound,
            QuietHours {
                start: 22 * 60,
                end: 7 * 60,
            },
        );
        let d = due(&r, "stalled", st(0), &done, t, 23 * 60);
        assert!(d.iter().all(|x| x.0 != Channel::Sound));
        let d = due(&r, "stalled", st(0), &done, t, 12 * 60);
        assert!(d.contains(&(Channel::Sound, Delivery::Reminder)));
    }

    #[test]
    fn repeat_zero_is_one_reminder_then_silence() {
        let mut r = Routing::defaults();
        r.repeat_ms = 0;
        let mut done = vec![];
        heard("stalled", &r, &mut done, 0);
        assert!(!heard("stalled", &r, &mut done, r.reminder_ms).is_empty());
        assert!(due(&r, "stalled", st(0), &done, 100_000 * MINUTE_MS, 0).is_empty());
    }

    #[test]
    fn acknowledging_stops_everything() {
        let r = Routing::defaults();
        let s = AlertState {
            since_ms: 0,
            acked: true,
        };
        assert!(due(&r, "daemon_down", s, &[], 10_000_000, 0).is_empty());
    }

    #[test]
    fn quiet_hours_defer_but_do_not_drop_and_never_hide_the_monitor() {
        let mut r = Routing::defaults();
        r.quiet.insert(
            Channel::Sound,
            QuietHours {
                start: 22 * 60,
                end: 7 * 60,
            },
        );
        r.quiet.insert(
            Channel::Monitor,
            QuietHours {
                start: 0,
                end: 1439,
            },
        );
        assert!(!r.is_quiet(Channel::Monitor, 100));
        let night = due(&r, "needs_you", st(0), &[], 0, 23 * 60);
        assert_eq!(
            night,
            vec![
                (Channel::Speech, Delivery::Initial),
                (Channel::Apns, Delivery::Initial)
            ]
        );
        let morning = due(&r, "needs_you", st(0), &[], 8 * MINUTE_MS * 60, 8 * 60);
        assert!(morning.contains(&(Channel::Sound, Delivery::Initial)));
    }

    #[test]
    fn quiet_window_edges() {
        let q = QuietHours {
            start: 1320,
            end: 420,
        };
        assert!(q.contains(1320) && q.contains(0) && q.contains(419));
        assert!(!q.contains(420) && !q.contains(720) && !q.contains(1319));
        let day = QuietHours {
            start: 60,
            end: 120,
        };
        assert!(day.contains(60) && !day.contains(120));
        assert!(!QuietHours { start: 5, end: 5 }.contains(5));
    }

    #[test]
    fn a_failing_delivery_is_retried_a_few_times_then_dropped() {
        let r = Routing::defaults();
        let mut done = vec![];
        let mut sent = 0;
        let mut now = 0;
        while now < 100 * MINUTE_MS {
            let d = due(&r, "daemon_down", st(0), &done, now, 0);
            for (c, dl) in d {
                if c == Channel::Webhook && dl == Delivery::Initial {
                    sent += 1;
                    done.push(attempt(c, dl, false, now));
                } else {
                    done.push(attempt(c, dl, true, now));
                }
            }
            now += 30_000;
        }
        assert_eq!(sent, r.max_attempts);
    }

    #[test]
    fn a_refusal_that_will_not_pass_is_not_tried_again() {
        let r = Routing::defaults();
        let mut a = attempt(Channel::Push, Delivery::Initial, false, 0);
        a.permanent = true;
        let d = due(&r, "daemon_down", st(0), &[a], 100 * MINUTE_MS, 0);
        assert!(!d.contains(&(Channel::Push, Delivery::Initial)));
    }

    #[test]
    fn spans_and_clock_times_parse() {
        assert_eq!(parse_span("10m"), Some(600_000));
        assert_eq!(parse_span("1h"), Some(3_600_000));
        assert_eq!(parse_span("30"), Some(30_000));
        assert_eq!(parse_span("2s"), Some(2000));
        assert_eq!(parse_span("soon"), None);
        assert_eq!(parse_clock("22:30"), Some(1350));
        assert_eq!(parse_clock("24:00"), None);
        assert_eq!(parse_clock("7"), None);
    }

    #[test]
    fn decision_and_broke_sound_different() {
        assert_ne!(sound_for("needs_you"), sound_for("failed"));
        assert_eq!(sound_for("needs_you"), Sound::Decision);
        assert_eq!(sound_for("failed"), Sound::Broke);
        assert_eq!(sound_for("landed"), Sound::Landed);
        assert_eq!(Sound::Landed.name(), "landed");
        assert_eq!(Sound::parse("landed"), Some(Sound::Landed));
    }

    #[test]
    fn an_approval_is_worded_as_waiting_for_approval_not_for_an_answer() {
        assert_eq!(
            sentence("approval", "Web API 204", "", false),
            "Web api 204, is waiting for your approval; approve or reject it."
        );
        assert_eq!(
            sentence("proposal", "Web API 204", "", true),
            "Reminder: Web api 204, is proposed and waiting for your approval; approve or reject it."
        );
    }

    #[test]
    fn spoken_subject_is_project_issue_number_and_a_short_title() {
        let t = "Welcome screen and onboarding flow for new users (phase 2)";
        assert_eq!(
            sentence("landed", &spoken_subject("star", 343, t), "", false),
            "star issue 343, Welcome screen and onboarding flow, has landed."
        );
        assert_eq!(short_title("Fix `x`: a long tail here"), "Fix x");
        assert_eq!(short_title("Do #12 thing - more words"), "Do 12 thing");
    }

    #[test]
    fn no_all_capitals_word_survives() {
        let subj = spoken_subject("mason", 9, "Fix LLC APPS crash");
        for kind in ["landed", "failed", "needs_you"] {
            let s = sentence(kind, &subj, "the CI is RED on API", false);
            assert!(
                !s.split(|c: char| !c.is_alphabetic())
                    .any(|w| { w.chars().count() >= 2 && w.chars().all(|c| c.is_uppercase()) }),
                "{s}"
            );
            assert!(s.chars().count() < 250);
        }
        assert_eq!(
            speakable("Fix LLC APPS, A Mixed iOS"),
            "Fix llc apps, A Mixed iOS"
        );
    }

    #[test]
    fn the_sentence_names_the_task_the_trouble_and_the_next_step() {
        assert_eq!(
            sentence("needs_you", "Web API 204", "token format?", false),
            "Web api 204, needs a decision on token format."
        );
        let s = sentence("failed", "Task 7", "the build is red", false);
        assert_eq!(
            s,
            "Task 7, failed because the build is red; open it to retry or cancel."
        );
        assert_eq!(
            sentence("landed", "Task 7", "", false),
            "Task 7, has landed."
        );
        assert!(sentence("needs_you", "Task 7", "x", true).starts_with("Reminder: "));
        let long = "word ".repeat(100);
        assert!(sentence("needs_you", "T", &long, false).chars().count() < 200);
        assert_eq!(
            sentence("failed", "T", "a.\n\nb", false)
                .matches('.')
                .count(),
            2
        );
    }

    #[test]
    fn one_client_speaks_and_another_takes_over_after_thirty_seconds() {
        let a = |t| Claim {
            client: "a".into(),
            at_ms: t,
        };
        let b = |t| Claim {
            client: "b".into(),
            at_ms: t,
        };
        // The most recently used wins when nobody speaks yet.
        assert_eq!(
            elect(&[a(1000), b(2000)], 3000, None, None).as_deref(),
            Some("b")
        );
        // The speaker keeps the job while it claims, even if the other is newer.
        assert_eq!(
            elect(&[a(1000), b(2000)], 3000, Some("a"), None).as_deref(),
            Some("a")
        );
        // Silent for 30 s: the other takes over.
        let now = 1000 + TAKEOVER_MS;
        assert_eq!(
            elect(&[a(1000), b(now - 1)], now, Some("a"), None).as_deref(),
            Some("b")
        );
        // Preferred wins when no one has the job.
        assert_eq!(
            elect(&[a(1000), b(2000)], 3000, None, Some("a")).as_deref(),
            Some("a")
        );
        // Nobody fresh, nobody speaks.
        assert_eq!(elect(&[a(0)], TAKEOVER_MS + 1, Some("a"), None), None);
        assert_eq!(elect(&[], 5, None, None), None);
    }

    #[test]
    fn the_daemon_speaks_only_when_no_monitor_is_around() {
        assert!(!daemon_should_speak(false, None, 100));
        assert!(daemon_should_speak(true, None, 100));
        assert!(!daemon_should_speak(true, Some(90_000), 100_000));
        assert!(daemon_should_speak(true, Some(60_000), 100_000));
    }

    #[test]
    fn a_full_disk_is_a_condition_that_makes_a_sound_and_speaks() {
        assert!(CONDITIONS.contains(&"disk"));
        let channels: Vec<Channel> = Routing::defaults()
            .rules("disk")
            .iter()
            .map(|r| r.channel)
            .collect();
        assert!(channels.contains(&Channel::Sound) && channels.contains(&Channel::Speech));
        assert_eq!(
            sentence("disk", "MASON", "9 tasks waiting", false),
            "mason is stopped: disk is nearly full, 9 tasks waiting."
        );
    }

    #[test]
    fn a_frozen_landing_page_goes_out_in_quiet_hours_and_other_kinds_do_not() {
        let mut r = Routing::defaults();
        r.quiet.insert(
            Channel::Apns,
            QuietHours {
                start: 22 * 60,
                end: 7 * 60,
            },
        );
        let s = AlertState {
            since_ms: 0,
            acked: false,
        };
        let night = 23 * 60;
        let paged = due(&r, "landing_frozen", s, &[], 0, night);
        assert!(
            paged.contains(&(Channel::Apns, Delivery::Initial)),
            "{paged:?}"
        );
        let held = due(&r, "failed", s, &[], 0, night);
        assert!(
            !held.contains(&(Channel::Apns, Delivery::Initial)),
            "{held:?}"
        );
        let again = due(&r, "landing_frozen", s, &[], 31 * MINUTE_MS, night);
        assert!(!again.contains(&(Channel::Apns, Delivery::Reminder)));
    }
}
