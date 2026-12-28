// SPDX-License-Identifier: GPL-3.0-or-later

//! Notifications (Part 19): the dispatcher that turns live alerts into deliveries, the queue of
//! announcements for the one device that speaks, and the daemon's own speech when no monitor is
//! around. The decisions are in `mason_core::notify`; this does the sending and the remembering.

use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::apns::{Apns, Context, PushError, Target};
use mason_adapter_api::http::Curl;
use mason_adapter_api::notify_channels::{CurlMail, Email, Ntfy, Webhook};
use mason_adapter_api::notify_kit::{Message, Notifier, SendError};
use mason_core::notify::{
    self as n, AlertState, Attempt, Channel, Claim, Delivery, QuietHours, Routing, Rule,
};
use mason_core::{LandedOutcome, State, StepRunId, TaskId};
use mason_store::{AlertRow, AnnouncementRow, DeliveryRow};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::process::Command;
use std::sync::{Arc, Mutex};
use toml_edit::DocumentMut;

type Hook = Box<dyn FnOnce() + Send>;

/// What the daemon remembers between ticks.
#[derive(Default)]
pub struct Runtime {
    /// Each unmuted monitor's latest claim to speak.
    claims: Mutex<Vec<Claim>>,
    speaker: Mutex<Option<String>>,
    /// The last time any monitor, muted or not, was heard from.
    last_claim: Mutex<Option<u64>>,
    landed_seen: Mutex<Option<BTreeSet<u64>>>,
    ticking: Mutex<()>,
    /// Held from taking announcements until what they carried is recorded as delivered, and by
    /// the dispatcher while it queues one. Without it the dispatcher reads a half-recorded play
    /// (the sound, not yet the speech) as something still to be said, and queues it again.
    playing: Mutex<()>,
    /// Test switch ([`after_first_record`]): run once, part way through recording a play.
    after_first_record: Mutex<Option<Hook>>,
    /// The speech thread is at work; the next tick leaves the announcements for it.
    speaking: Arc<std::sync::atomic::AtomicBool>,
    /// Held while the alert table is brought up to date.
    pub(crate) syncing: Mutex<()>,
    /// Test and exit-script switch (`POST /debug/store-writes`): the alert and delivery writes
    /// behave as if the store refused them, as a full disk does.
    refuse_writes: std::sync::atomic::AtomicBool,
    /// What the store could not take, kept here until it can.
    mem: Mutex<Mem>,
}

/// The alerts and deliveries held in memory while the store cannot be written.
#[derive(Default)]
struct Mem {
    /// The last write of the alert table failed. `alerts` is then the whole live list.
    degraded: bool,
    alerts: Vec<AlertRow>,
    /// Deliveries made but not recorded.
    sent: Vec<DeliveryRow>,
    /// What each folded summary stood for: (title, target) per folded announcement, by the
    /// summary's key. Daemon-side state only; a summary lost with a restart is old news by then.
    parts: std::collections::BTreeMap<String, Vec<(String, String)>>,
}

impl Runtime {
    fn playing(&self) -> std::sync::MutexGuard<'_, ()> {
        self.playing.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn mem(&self) -> std::sync::MutexGuard<'_, Mem> {
        self.mem.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Make the alert and delivery writes fail (or work again). For tests and `--debug`.
pub fn refuse_writes(d: &Daemon, on: bool) {
    d.notify
        .refuse_writes
        .store(on, std::sync::atomic::Ordering::SeqCst);
}

/// Run `hook` once, between the first delivery a play records and the rest. For tests.
pub fn after_first_record(d: &Daemon, hook: impl FnOnce() + Send + 'static) {
    *d.notify
        .after_first_record
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
}

fn refused(d: &Daemon) -> bool {
    d.notify
        .refuse_writes
        .load(std::sync::atomic::Ordering::SeqCst)
}

/// True while the alert table could not be written and the list is being served from memory.
pub fn store_unwritable(d: &Daemon) -> bool {
    d.notify.mem().degraded
}

/// The note shown beside the list while it is served from memory.
pub const UNWRITABLE_NOTE: &str = "MASON cannot write to its store (the disk may be full): this list is held in memory and will be saved when writes work again";

/// Deliveries made and not yet recorded in the store.
pub fn unrecorded_deliveries(d: &Daemon) -> usize {
    d.notify.mem().sent.len()
}

/// Write the alert table, or, if that fails, keep `now` in memory. Returns (raised, cleared).
pub(crate) fn sync_table(
    d: &Daemon,
    now: &[(String, String, String)],
) -> (Vec<String>, Vec<String>) {
    let at = now_ms();
    // The finished pipeline review's one line is an alert of its own for a day.
    let mut now = now.to_vec();
    now.extend(crate::review::alert(d, at));
    now.extend(crate::newproject_ready::alerts(d));
    let now = now.as_slice();
    let commands = crate::attention::alert_commands(d);
    let held: Vec<(String, u64)> = d
        .notify
        .mem()
        .alerts
        .iter()
        .map(|a| (a.key.clone(), a.since))
        .collect();
    let r = if refused(d) {
        Err(mason_store::StoreError::WriterGone)
    } else {
        d.store.sync_alerts_since(now, at, &held).and_then(|r| {
            d.store.set_alert_commands(&commands)?;
            Ok(r)
        })
    };
    let mut m = d.notify.mem();
    match r {
        Ok(v) => {
            m.degraded = false;
            m.alerts.clear();
            v
        }
        Err(e) => {
            if !m.degraded {
                tracing::warn!("cannot write the alert table: {e}; serving alerts from memory");
            }
            let table = d.store.alerts(true).unwrap_or_default();
            let old = std::mem::take(&mut m.alerts);
            m.alerts = now
                .iter()
                .map(|(key, kind, text)| {
                    let prior = old
                        .iter()
                        .chain(table.iter())
                        .find(|a| a.key == *key)
                        .cloned();
                    AlertRow {
                        key: key.clone(),
                        kind: kind.clone(),
                        text: text.clone(),
                        since: prior.as_ref().map_or(at, |a| a.since),
                        cleared_at: None,
                        acked_at: prior.as_ref().and_then(|a| a.acked_at),
                        reminded_at: prior.as_ref().and_then(|a| a.reminded_at),
                        command: commands
                            .iter()
                            .find(|(k, _)| k == key)
                            .map_or_else(String::new, |(_, c)| c.clone()),
                    }
                })
                .collect();
            m.degraded = true;
            (vec![], vec![])
        }
    }
}

/// The alerts to show and act on: the table, and while it cannot be written, what is true now
/// from memory in place of its live rows. Cleared rows come from the table only.
pub fn live_alerts(
    d: &Daemon,
    active_only: bool,
) -> Result<Vec<AlertRow>, mason_store::StoreError> {
    let mut rows = d.store.alerts(active_only)?;
    let m = d.notify.mem();
    if m.degraded {
        rows.retain(|r| r.cleared_at.is_some());
        rows.extend(m.alerts.iter().cloned());
        rows.sort_by(|a, b| (a.since, &a.key).cmp(&(b.since, &b.key)));
    }
    Ok(rows)
}

/// Put deliveries held in memory into the store, if it will take them.
fn flush_sent(d: &Daemon) {
    if refused(d) {
        return;
    }
    let mut m = d.notify.mem();
    let held = std::mem::take(&mut m.sent);
    for row in held {
        if d.store.add_delivery(&row).is_err() {
            m.sent.push(row);
        }
    }
}

// ---- settings --------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct EmailCfg {
    pub url: String,
    pub from: String,
    pub to: Vec<String>,
    pub user: Option<String>,
    pub password: Option<String>,
    pub require_tls: bool,
}

/// `[apns]`: the owner's own key, signed for Apple's push service by the daemon itself.
#[derive(Clone, Debug)]
pub struct ApnsCfg {
    /// The `.p8` file; it must be readable by its owner alone.
    pub key_file: String,
    pub key_id: String,
    pub team_id: String,
    /// The app's bundle id.
    pub topic: String,
    /// Viewer devices get the push too (owner devices always do).
    pub viewers: bool,
    /// Replaces both Apple hosts: for tests and exit scripts, which point it at a loopback fake.
    pub endpoint: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub routing: Routing,
    pub daemon_speech: bool,
    pub speech_command: Vec<String>,
    pub preferred: Option<String>,
    /// Announcements older than this are dropped rather than spoken late.
    pub stale_ms: u64,
    /// How long the whole pipeline may go without an event or output before `stalled` is raised
    /// (`[stall] after`); 0 turns it off.
    pub stall_ms: u64,
    pub email: Option<EmailCfg>,
    pub ntfy: Option<(String, String, Option<String>)>,
    pub webhook: Option<(String, Option<String>)>,
    pub apns: Option<ApnsCfg>,
    /// At least one device that `apns` would reach has registered a token. Filled in by `load`,
    /// which can see the store.
    pub apns_has_device: bool,
    /// `[stall] long_wait`: a wait is long when its resource has granted nothing for this
    /// long. 0 turns the alert off.
    pub long_wait_ms: u64,
    /// `[speech] summarize_from`: this many or more announcements with speech, taken together,
    /// are read as one summary line. 0 turns folding off.
    pub summarize_from: usize,
    /// `[notify] frozen_page_after_min`: a landing freeze is paged only after this long, so the
    /// recovery ladder gets its chance first. 0 pages as soon as the ladder has run out.
    pub frozen_page_ms: u64,
}

/// The default `[notify] frozen_page_after_min`, in minutes.
pub const DEFAULT_FROZEN_PAGE_MIN: u64 = 60;

/// The default `[speech] summarize_from`.
pub const DEFAULT_SUMMARIZE_FROM: usize = 3;

/// The most announcements taken in one claim when they are about to be folded.
const FOLD_TAKE: usize = 200;

/// The announcements a claim takes when they are not folded.
const PLAIN_TAKE: usize = 20;

/// The default `[stall] long_wait`.
pub const DEFAULT_LONG_WAIT_MS: u64 = 60 * n::MINUTE_MS;

impl Default for Settings {
    fn default() -> Self {
        Settings {
            routing: Routing::defaults(),
            daemon_speech: false,
            speech_command: vec![],
            preferred: None,
            stale_ms: 10 * n::MINUTE_MS,
            stall_ms: 30 * n::MINUTE_MS,
            email: None,
            ntfy: None,
            webhook: None,
            apns: None,
            apns_has_device: false,
            long_wait_ms: DEFAULT_LONG_WAIT_MS,
            summarize_from: DEFAULT_SUMMARIZE_FROM,
            frozen_page_ms: DEFAULT_FROZEN_PAGE_MIN * n::MINUTE_MS,
        }
    }
}

impl Settings {
    /// Whether a phone channel (push through ntfy, or APNs with a registered device) is set up.
    pub fn reaches_phone(&self) -> bool {
        self.ntfy.is_some() || (self.apns.is_some() && self.apns_has_device)
    }

    /// Whether an alert can reach the owner with no monitor open: push, email or a webhook is
    /// set up, or the daemon speaks with a command to speak with.
    pub fn reaches_without_monitor(&self) -> bool {
        self.ntfy.is_some()
            || self.email.is_some()
            || self.webhook.is_some()
            || (self.apns.is_some() && self.apns_has_device)
            || (self.daemon_speech && !self.speech_command.is_empty())
    }
}

/// The one sentence that says what an owner with no working channel has.
pub const NO_REACH_LINE: &str = "No notification channel works with no monitor open: alerts are seen only in a monitor that is open.";

fn text(t: &dyn toml_edit::TableLike, k: &str) -> Option<String> {
    t.get(k).and_then(|v| v.as_str()).map(String::from)
}

/// A span written as a string (`"10m"`) or a number of seconds.
fn span(v: &toml_edit::Item, what: &str) -> Result<u64, String> {
    if let Some(s) = v.as_str() {
        n::parse_span(s).ok_or_else(|| format!("{what}: `{s}` is not a time like 10m, 1h or 30s"))
    } else if let Some(i) = v.as_integer() {
        u64::try_from(i)
            .ok()
            .and_then(|s| s.checked_mul(1000))
            .ok_or_else(|| format!("{what}: a number of seconds, not negative"))
    } else {
        Err(format!("{what}: a time like 10m, 1h or 30s"))
    }
}

/// A secret given in the file, in a file of its own, or in the environment.
fn secret(t: &dyn toml_edit::TableLike, k: &str) -> Result<Option<String>, String> {
    if let Some(v) = text(t, k) {
        return Ok(Some(v));
    }
    if let Some(var) = text(t, &format!("{k}_env")) {
        return Ok(std::env::var(var).ok());
    }
    if let Some(path) = text(t, &format!("{k}_file")) {
        let raw = std::fs::read_to_string(&path).map_err(|e| format!("{k}_file {path}: {e}"))?;
        return Ok(Some(raw.trim_end_matches(['\n', '\r']).to_string()));
    }
    Ok(None)
}

/// Read `notify.toml`. Missing means the defaults.
pub fn parse(src: &str) -> Result<Settings, String> {
    let doc: DocumentMut = src.parse().map_err(|e| format!("notify.toml: {e}"))?;
    let mut s = Settings::default();
    for (section, item) in doc.iter() {
        let Some(t) = item.as_table_like() else {
            return Err(format!("notify.toml: `{section}` should be a table"));
        };
        match section {
            "routing" => {
                for (kind, rules) in t.iter() {
                    let rt = rules.as_table_like().ok_or_else(|| {
                        format!("routing.{kind} should be a table of channel = delay")
                    })?;
                    let mut out = vec![];
                    for (ch, delay) in rt.iter() {
                        let channel = Channel::parse(ch).ok_or_else(|| {
                            format!("routing.{kind}: unknown channel `{ch}` (monitor, sound, speech, push, email, webhook, apns)")
                        })?;
                        out.push(Rule {
                            channel,
                            after_ms: span(delay, &format!("routing.{kind}.{ch}"))?,
                        });
                    }
                    if !out.iter().any(|r| r.channel == Channel::Monitor) {
                        out.insert(
                            0,
                            Rule {
                                channel: Channel::Monitor,
                                after_ms: 0,
                            },
                        );
                    }
                    s.routing.set(kind, out);
                }
            }
            "quiet" => {
                for (ch, v) in t.iter() {
                    let channel = Channel::parse(ch)
                        .ok_or_else(|| format!("quiet: unknown channel `{ch}`"))?;
                    let w = v.as_str().unwrap_or_default();
                    let (a, b) = w
                        .split_once('-')
                        .and_then(|(a, b)| Some((n::parse_clock(a)?, n::parse_clock(b)?)))
                        .ok_or_else(|| format!("quiet.{ch}: a window like \"22:00-07:00\""))?;
                    s.routing
                        .quiet
                        .insert(channel, QuietHours { start: a, end: b });
                }
            }
            "reminder" => {
                if let Some(v) = t.get("after") {
                    s.routing.reminder_ms = span(v, "reminder.after")?;
                }
                if let Some(v) = t.get("repeat") {
                    s.routing.repeat_ms = span(v, "reminder.repeat")?;
                }
                if let Some(v) = t.get("retry") {
                    s.routing.retry_ms = span(v, "reminder.retry")?;
                }
                if let Some(v) = t.get("attempts").and_then(|v| v.as_integer()) {
                    s.routing.max_attempts = u32::try_from(v).unwrap_or(3).clamp(1, 10);
                }
            }
            "speech" => {
                s.daemon_speech = t.get("daemon").and_then(|v| v.as_bool()).unwrap_or(false);
                if let Some(c) = t.get("command") {
                    s.speech_command = match (c.as_str(), c.as_array()) {
                        (Some(one), _) => vec![one.to_string()],
                        (_, Some(a)) => a
                            .iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect(),
                        _ => {
                            return Err(
                                "speech.command: a program, or a list of program and arguments"
                                    .into(),
                            )
                        }
                    };
                }
                s.preferred = text(t, "preferred_client");
                if let Some(v) = t.get("stale") {
                    s.stale_ms = span(v, "speech.stale")?;
                }
                if let Some(v) = t.get("summarize_from") {
                    s.summarize_from = v
                        .as_integer()
                        .and_then(|i| usize::try_from(i).ok())
                        .ok_or("speech.summarize_from: a whole number, 0 or more")?;
                }
            }
            "email" => {
                let need = |k: &str| text(t, k).ok_or_else(|| format!("email: `{k}` is required"));
                let to: Vec<String> = match t.get("to") {
                    Some(v) if v.is_str() => vec![v.as_str().unwrap_or_default().to_string()],
                    Some(v) => v
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str().map(String::from))
                                .collect()
                        })
                        .unwrap_or_default(),
                    None => vec![],
                };
                if to.is_empty() {
                    return Err("email: `to` is required".into());
                }
                let tls = text(t, "tls").unwrap_or_else(|| "starttls".into());
                let url = need("server")?;
                let url = if url.contains("://") {
                    url
                } else if tls == "tls" {
                    format!("smtps://{url}")
                } else {
                    format!("smtp://{url}")
                };
                s.email = Some(EmailCfg {
                    url,
                    from: need("from")?,
                    to,
                    user: text(t, "user"),
                    password: secret(t, "password")?,
                    require_tls: tls == "starttls",
                });
            }
            "ntfy" => {
                s.ntfy = Some((
                    text(t, "server").unwrap_or_else(|| "https://ntfy.sh".into()),
                    text(t, "topic").ok_or("ntfy: `topic` is required")?,
                    secret(t, "token")?,
                ));
            }
            "webhook" => {
                s.webhook = Some((
                    text(t, "url").ok_or("webhook: `url` is required")?,
                    secret(t, "secret")?,
                ));
            }
            "apns" => {
                let need = |k: &str| text(t, k).ok_or_else(|| format!("apns: `{k}` is required"));
                for (k, _) in t.iter() {
                    if !matches!(
                        k,
                        "key_file" | "key_id" | "team_id" | "topic" | "viewers" | "endpoint"
                    ) {
                        return Err(format!("notify.toml: unknown setting apns.{k}"));
                    }
                }
                s.apns = Some(ApnsCfg {
                    key_file: need("key_file")?,
                    key_id: need("key_id")?,
                    team_id: need("team_id")?,
                    topic: need("topic")?,
                    viewers: t.get("viewers").and_then(|v| v.as_bool()).unwrap_or(false),
                    endpoint: text(t, "endpoint"),
                });
            }
            "notify" => {
                for (k, v) in t.iter() {
                    match k {
                        "frozen_page_after_min" => {
                            s.frozen_page_ms = v
                                .as_integer()
                                .and_then(|i| u64::try_from(i).ok())
                                .and_then(|m| m.checked_mul(n::MINUTE_MS))
                                .ok_or("notify.frozen_page_after_min: a whole number of minutes, 0 or more")?;
                        }
                        other => {
                            return Err(format!("notify.toml: unknown setting notify.{other}"))
                        }
                    }
                }
            }
            "stall" => {
                for (k, v) in t.iter() {
                    match k {
                        "after" => s.stall_ms = span(v, "stall.after")?,
                        "long_wait" => {
                            s.long_wait_ms = if v.as_integer() == Some(0) {
                                0
                            } else {
                                span(v, "stall.long_wait")?
                            }
                        }
                        other => return Err(format!("notify.toml: unknown setting stall.{other}")),
                    }
                }
            }
            other => return Err(format!("notify.toml: unknown section `{other}`")),
        }
    }
    Ok(s)
}

pub fn load(d: &Daemon) -> Result<Settings, String> {
    let mut s = match std::fs::read_to_string(d.cfg.config_dir.join("notify.toml")) {
        Ok(t) => parse(&t)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        Err(e) => return Err(format!("notify.toml: {e}")),
    };
    if let Some(a) = &s.apns {
        s.apns_has_device = !apns_targets(d, a).is_empty();
    }
    Ok(s)
}

// ---- apns ------------------------------------------------------------------------------

/// The devices a push goes to: owner devices that have a token, and viewers too when `viewers`.
fn apns_targets(d: &Daemon, cfg: &ApnsCfg) -> Vec<(u64, Target)> {
    d.store
        .push_targets()
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t.role == "owner" || (cfg.viewers && t.role == "viewer"))
        .map(|t| {
            (
                t.device,
                Target {
                    token: t.token,
                    env: t.env,
                },
            )
        })
        .collect()
}

/// The key file's text, refused unless only its owner can read it.
pub(crate) fn read_key(path: &str) -> Result<String, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .map_err(|e| format!("apns key_file {path}: {e}"))?
            .permissions()
            .mode();
        if mode & 0o077 != 0 {
            return Err(format!(
                "apns key_file {path} is mode {:o}; it must be 0600 (chmod 600 it)",
                mode & 0o777
            ));
        }
    }
    std::fs::read_to_string(path).map_err(|e| format!("apns key_file {path}: {e}"))
}

/// The task an alert key names (`question:204`, `failed:204`, ...).
fn task_of_key(key: &str) -> Option<u64> {
    let (prefix, rest) = key.split_once(':')?;
    let id = match prefix {
        "question" | "failed" | "environment" | "landed" | "approval" | "owner_action"
        | "proposed" | "circling" | "held-blocker" | "extension-approval" | "red-fix" => rest,
        "recovery-handoff" => rest.split_once(':')?.0,
        "daemon_bug" => rest.split_once(':')?.1,
        _ => return None,
    };
    id.parse().ok()
}

/// What the push carries beyond the text: the project (as the thread) and the task.
fn push_context(d: &Daemon, key: &str) -> Context {
    let task = task_of_key(key);
    let project = task
        .zip(d.world().ok())
        .and_then(|(id, w)| {
            let t = w.tasks.get(&TaskId(id))?;
            d.project(t.project).map(|p| p.id.clone())
        })
        .unwrap_or_default();
    Context { project, task }
}

/// Send to every device `apns` reaches. `None` when `[apns]` is not set up or no device has a
/// token (nothing to record, as for any channel not configured). A token Apple calls dead is
/// cleared. The send counts as made if any device took it.
fn send_apns(
    d: &Daemon,
    s: &Settings,
    m: &Message,
    ctx: &Context,
) -> Option<Result<(), SendError>> {
    let cfg = s.apns.as_ref()?;
    let targets = apns_targets(d, cfg);
    if targets.is_empty() {
        return None;
    }
    let key_pem = match read_key(&cfg.key_file) {
        Ok(k) => k,
        Err(e) => return Some(Err(SendError::Permanent(e))),
    };
    let sender = Apns {
        key_pem,
        key_id: cfg.key_id.clone(),
        team_id: cfg.team_id.clone(),
        topic: cfg.topic.clone(),
        endpoint: cfg.endpoint.clone(),
        http: Arc::new(Curl {
            http2: true,
            ..Curl::default()
        }),
    };
    let now = now_ms();
    let mut sent = 0;
    let mut worst: Option<SendError> = None;
    for (id, t) in targets {
        match sender.send_to(&t, m, ctx, now) {
            Ok(()) => sent += 1,
            Err(PushError::Gone(why)) => {
                tracing::info!(
                    device = id,
                    "APNs says the token is dead ({why}); cleared it"
                );
                let _ = d.store.clear_push_token(id, &t.token);
                worst.get_or_insert(SendError::Permanent(format!("device #{id}: {why}")));
            }
            Err(PushError::Send(e)) => {
                // A transient failure anywhere is worth another try; a permanent one is not.
                if !matches!(worst, Some(SendError::Transient(_))) {
                    worst = Some(e);
                }
            }
        }
    }
    Some(match (sent, worst) {
        (0, Some(e)) => Err(e),
        _ => Ok(()),
    })
}

/// A device registers (or, with `None`, forgets) its own push token.
pub fn set_own_push(d: &Daemon, device: u64, reg: Option<(&str, &str)>) -> Result<(), String> {
    match reg {
        Some((token, env)) => {
            if token.is_empty()
                || token.len() > 200
                || !token.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("`token` is the device token in hex".into());
            }
            if !matches!(env, "sandbox" | "production") {
                return Err("`env` is `sandbox` or `production`".into());
            }
            match d.store.set_push(device, &token.to_ascii_lowercase(), env) {
                Ok(true) => Ok(()),
                Ok(false) => Err("no such device".into()),
                Err(e) => Err(e.to_string()),
            }
        }
        None => d.store.clear_push(device).map_err(|e| e.to_string()),
    }
}

/// The channel for a name, if it is configured.
pub fn notifier(s: &Settings, c: Channel) -> Option<Box<dyn Notifier>> {
    let http: Arc<dyn mason_adapter_api::http::Http> = Arc::new(Curl::default());
    match c {
        Channel::Email => s.email.as_ref().map(|e| {
            Box::new(Email {
                url: e.url.clone(),
                from: e.from.clone(),
                to: e.to.clone(),
                user: e.user.clone(),
                password: e.password.clone(),
                require_tls: e.require_tls,
                transport: Arc::new(CurlMail::default()),
            }) as Box<dyn Notifier>
        }),
        Channel::Push => s.ntfy.as_ref().map(|(server, topic, token)| {
            Box::new(Ntfy {
                server: server.clone(),
                topic: topic.clone(),
                token: token.clone(),
                http,
            }) as Box<dyn Notifier>
        }),
        Channel::Webhook => s.webhook.as_ref().map(|(url, secret)| {
            Box::new(Webhook {
                url: url.clone(),
                secret: secret.clone(),
                http,
            }) as Box<dyn Notifier>
        }),
        _ => None,
    }
}

// ---- time ------------------------------------------------------------------------------

/// Local minutes since midnight. `MASON_TEST_MINUTE_OF_DAY` stands in for the clock in tests.
pub fn minute_of_day() -> u32 {
    if let Some(m) = std::env::var("MASON_TEST_MINUTE_OF_DAY")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return m;
    }
    Command::new("date")
        .arg("+%H:%M")
        .output()
        .ok()
        .and_then(|o| n::parse_clock(String::from_utf8_lossy(&o.stdout).trim()))
        .unwrap_or(12 * 60)
}

// ---- what to say -----------------------------------------------------------------------

/// How to name the thing an alert is about, and the trouble, for the sentence.
fn subject_and_detail(d: &Daemon, key: &str, kind: &str, text: &str) -> (String, String) {
    let id = key
        .split_once(':')
        .and_then(|(p, rest)| {
            matches!(
                p,
                "question"
                    | "failed"
                    | "environment"
                    | "landed"
                    | "approval"
                    | "owner_action"
                    | "proposed"
            )
            .then_some(rest)
        })
        .and_then(|r| r.parse::<u64>().ok());
    if let (Some(id), Ok(w)) = (id, d.world()) {
        if let Some(t) = w.tasks.get(&TaskId(id)) {
            let project = d
                .project(t.project)
                .map(|p| p.id.clone())
                .unwrap_or_default();
            let subject = n::spoken_subject(&project, id, &t.title);
            let detail = match kind {
                "needs_you"
                    if key.starts_with("approval:")
                        || key.starts_with("owner_action:")
                        || key.starts_with("proposed:")
                        || key.starts_with("circling:") =>
                {
                    String::new()
                }
                "needs_you" => crate::attention::card_of(d, t)
                    .map(|(c, _)| c.ask)
                    .unwrap_or_default(),
                "failed" => t.failure.clone().unwrap_or_default(),
                _ => String::new(),
            };
            return (subject, detail);
        }
    }
    if kind == "project_ready" {
        // The first line says it all; the rest is for the monitor.
        return (
            text.lines().next().unwrap_or_default().to_string(),
            String::new(),
        );
    }
    if kind == "release" {
        // The first line is the shared wording; the rest is the banner's detail.
        let project = crate::releases::alerts::project_of_key(key)
            .and_then(|p| d.project(mason_core::ProjectId(p)))
            .map_or_else(|| "MASON".into(), |p| p.id.clone());
        return (project, text.lines().next().unwrap_or_default().to_string());
    }
    if kind == "disk" {
        // The spoken line says how many tasks the full disk is holding, not the whole alert.
        let n = d.broker.disk_held();
        let detail = match n {
            0 => String::new(),
            1 => "1 task waiting".into(),
            n => format!("{n} tasks waiting"),
        };
        return ("MASON".into(), detail);
    }
    ("MASON".into(), text.to_string())
}

// ---- the dispatcher --------------------------------------------------------------------

fn attempts(rows: &[DeliveryRow]) -> Vec<Attempt> {
    rows.iter()
        .filter_map(|r| {
            Some(Attempt {
                channel: Channel::parse(&r.channel)?,
                delivery: if r.delivery.starts_with("reminder") {
                    Delivery::Reminder
                } else {
                    Delivery::Initial
                },
                ok: r.ok,
                permanent: !r.ok && r.detail.starts_with("permanent:"),
                at_ms: r.at,
            })
        })
        .collect()
}

/// `alert:<key>:<since>:<delivery>:<flags>` (the key itself may hold colons) as
/// (key, since, delivery, flags); flags are two digits, sound then speech.
fn parse_alert_key(k: &str) -> Option<(String, u64, String, String)> {
    k.strip_prefix("alert:")?;
    let mut parts = k.rsplitn(4, ':');
    let flags = parts.next()?;
    let delivery = parts.next()?;
    let since = parts.next()?.parse().ok()?;
    let rest = parts.next()?.strip_prefix("alert:").unwrap_or_default();
    Some((rest.to_string(), since, delivery.into(), flags.into()))
}

/// Playing is delivery: record the sound and speech an alert's announcement carried, now that
/// something has taken it. The daemon can deliver sound on platforms with a player.
fn record_played(d: &Daemon, rows: &[AnnouncementRow], sound_available: bool, now: u64) {
    for r in rows {
        let Some((key, since, delivery, flags)) = parse_alert_key(&r.key) else {
            continue;
        };
        let dl = if delivery.starts_with("reminder") {
            Delivery::Reminder
        } else {
            Delivery::Initial
        };
        let f = flags.as_bytes();
        for (c, on) in [
            (Channel::Sound, f.first() == Some(&b'1') && sound_available),
            (Channel::Speech, f.get(1) == Some(&b'1')),
        ] {
            if on {
                record(d, &key, since, c, dl, Ok(()), now);
                let hook = d
                    .notify
                    .after_first_record
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(hook) = hook {
                    hook();
                }
                if delivery == "catchup" {
                    // One announcement stood for the whole history of the alert.
                    record(d, &key, since, c, Delivery::Reminder, Ok(()), now);
                }
            }
        }
    }
}

/// An announcement about an alert is dropped if, before anyone heard it, the alert cleared or was
/// acknowledged: nobody wants to be told about something that has already gone.
fn prune(d: &Daemon, now: u64) {
    let pending = d.store.pending_announcements(200).unwrap_or_default();
    if pending.iter().all(|p| !p.key.starts_with("alert:")) {
        return;
    }
    let live: Vec<_> = live_alerts(d, true).unwrap_or_default();
    for p in pending.iter().filter(|p| p.key.starts_with("alert:")) {
        let (key, since, _, _) = parse_alert_key(&p.key).unwrap_or_default();
        let wanted = live
            .iter()
            .any(|a| a.key == key && a.since == since && a.acked_at.is_none());
        if !wanted {
            let _ = d.store.expire_announcement(p.id, now);
        }
    }
}

/// One pass over the live alerts: send what is due, queue what is to be said, speak for the
/// daemon if no monitor is around. Run after `sync_alerts`, so it sees what is true now.
pub fn tick(d: &Arc<Daemon>) {
    tick_at(d, now_ms());
}

/// `tick` at a given time in milliseconds (tests drive the clock through this).
pub fn tick_at(d: &Arc<Daemon>, now: u64) {
    let Ok(_one_at_a_time) = d.notify.ticking.try_lock() else {
        return;
    };
    let settings = match load(d) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("{e}; using the default routing");
            Settings::default()
        }
    };
    flush_sent(d);
    prune(d, now);
    let minute = if settings.routing.quiet.is_empty() {
        0
    } else {
        minute_of_day()
    };
    for a in live_alerts(d, true).unwrap_or_default() {
        let st = AlertState {
            since_ms: a.since,
            acked: a.acked_at.is_some(),
        };
        let due_now = || {
            let mut rows = d.store.deliveries_for(&a.key, a.since).unwrap_or_default();
            rows.extend(
                d.notify
                    .mem()
                    .sent
                    .iter()
                    .filter(|r| r.alert == a.key && r.since == a.since)
                    .cloned(),
            );
            n::due(
                &settings.routing,
                &a.kind,
                st,
                &attempts(&rows),
                now,
                minute,
            )
        };
        let todo = due_now();
        if todo.is_empty() {
            continue;
        }
        let (subject, detail) = subject_and_detail(d, &a.key, &a.kind, &a.text);
        for delivery in [Delivery::Initial, Delivery::Reminder] {
            let these: Vec<Channel> = todo
                .iter()
                .filter(|x| x.1 == delivery)
                .map(|x| x.0)
                .collect();
            if these.is_empty() {
                continue;
            }
            let reminder = delivery == Delivery::Reminder;
            let word = if a.key.starts_with("approval:") {
                "approval"
            } else if a.key.starts_with("proposed:") {
                "proposal"
            } else {
                a.kind.as_str()
            };
            // A repeat is its own announcement: the round number keeps it from being taken for
            // the one already played. Round 0 keeps the plain name.
            let label = match n::Routing::reminder_round(&settings.routing, &a.kind, a.since, now) {
                k if reminder && k > 0 => format!("reminder{k}"),
                _ => delivery.name().to_string(),
            };
            let line = n::sentence(word, &subject, &detail, reminder);
            let (sound, speech) = (
                these.contains(&Channel::Sound),
                these.contains(&Channel::Speech),
            );
            // A freeze nobody is lifting, with no phone to page: the daemon itself speaks, whether
            // or not a monitor is open, and the monitors are not also told to speak it.
            let direct = speech
                && a.kind == "landing_frozen"
                && !settings.reaches_phone()
                && settings.daemon_speech
                && !settings.speech_command.is_empty();
            let speech = speech && !direct;
            if direct {
                speak_direct(d, &settings, &line);
                record(d, &a.key, a.since, Channel::Speech, delivery, Ok(()), now);
            }
            if sound || speech {
                // A monitor may have played it since `todo` was read: look again, with no play
                // half recorded.
                let _playing = d.notify.playing();
                let still = due_now();
                let sound = sound && still.contains(&(Channel::Sound, delivery));
                let speech = speech && still.contains(&(Channel::Speech, delivery));
                let key = format!(
                    "alert:{}:{}:{}:{}{}",
                    a.key,
                    a.since,
                    label,
                    u8::from(sound),
                    u8::from(speech)
                );
                // Queuing is not delivery: it is recorded when a monitor or the daemon plays it.
                // While the store refuses writes nothing is queued; the same line is queued,
                // once, when writes work again.
                if (sound || speech) && !refused(d) {
                    let _ = d
                        .store
                        .enqueue_announcement(&key, &a.kind, &line, sound, speech, now);
                }
            }
            for c in these.into_iter().filter(|c| c.remote()) {
                let m = Message {
                    key: a.key.clone(),
                    kind: a.kind.clone(),
                    title: format!("MASON: {subject}"),
                    body: line.clone(),
                    reminder,
                    at_ms: a.since,
                };
                // A routed channel that is not set up is not a failed delivery on every alert:
                // `mason doctor`, `mason notify status` and the monitors say so once.
                let r = if c == Channel::Apns {
                    match send_apns(d, &settings, &m, &push_context(d, &a.key)) {
                        Some(r) => r,
                        None => continue,
                    }
                } else {
                    let Some(nt) = notifier(&settings, c) else {
                        continue;
                    };
                    nt.send(&m)
                };
                record(d, &a.key, a.since, c, delivery, r, now);
            }
            if reminder {
                let _ = d.store.mark_reminded(&a.key, now);
            }
        }
    }
    crate::testing_pause::speak(d, now);
    announce_landed(d, &settings, now);
    daemon_speech(d, &settings, now);
}

/// Say one line with the configured speech command at once, off the dispatcher's thread. Nothing
/// is said when no command is set.
fn speak_direct(d: &Daemon, s: &Settings, line: &str) {
    let Some((program, args)) = s.speech_command.split_first() else {
        return;
    };
    let (program, args, line) = (program.clone(), args.to_vec(), line.to_string());
    let limit = d.cfg.speech_timeout;
    let _ = std::thread::Builder::new()
        .name("speech-direct".into())
        .spawn(move || {
            run_audio_command(Command::new(program).args(args).arg(line), limit);
        });
}

/// A monitor has claimed. An alert that is live, unacknowledged and never heard (its
/// announcement expired, or none was ever taken) gets one announcement now, however old it is:
/// the key makes it once per alert. Returns nothing; the announcement is taken by the caller.
fn catch_up(d: &Daemon, settings: &Settings, now: u64) {
    let stale_before = now.saturating_sub(settings.stale_ms);
    let pending = d.store.pending_announcements(200).unwrap_or_default();
    let minute = if settings.routing.quiet.is_empty() {
        0
    } else {
        minute_of_day()
    };
    for a in d.store.alerts(true).unwrap_or_default() {
        if a.acked_at.is_some() {
            continue;
        }
        let rows = d.store.deliveries_for(&a.key, a.since).unwrap_or_default();
        let heard = rows
            .iter()
            .any(|r| r.ok && matches!(r.channel.as_str(), "sound" | "speech"));
        if heard {
            continue;
        }
        // A fresh announcement for this run is already waiting: it will be handed out as is.
        let prefix = format!("alert:{}:{}:", a.key, a.since);
        if pending
            .iter()
            .any(|p| p.key.starts_with(&prefix) && p.created_at >= stale_before)
        {
            continue;
        }
        let audible = |c: Channel| {
            settings.routing.rules(&a.kind).iter().any(|r| {
                r.channel == c
                    && now >= a.since + r.after_ms
                    && !settings.routing.is_quiet(c, minute)
            })
        };
        let (sound, speech) = (audible(Channel::Sound), audible(Channel::Speech));
        if !(sound || speech) {
            continue;
        }
        let reminder = now >= a.since + settings.routing.reminder_ms;
        let (subject, detail) = subject_and_detail(d, &a.key, &a.kind, &a.text);
        let line = n::sentence(&a.kind, &subject, &detail, reminder);
        let key = format!(
            "alert:{}:{}:catchup:{}{}",
            a.key,
            a.since,
            u8::from(sound),
            u8::from(speech)
        );
        let _ = d
            .store
            .enqueue_announcement(&key, &a.kind, &line, sound, speech, now);
        if reminder {
            let _ = d.store.mark_reminded(&a.key, now);
        }
    }
}

fn record(
    d: &Daemon,
    key: &str,
    since: u64,
    c: Channel,
    dl: Delivery,
    r: Result<(), SendError>,
    now: u64,
) {
    let (ok, detail) = match r {
        Ok(()) => (true, String::new()),
        Err(SendError::Transient(s)) => (false, format!("transient: {s}")),
        Err(SendError::Permanent(s)) => (false, format!("permanent: {s}")),
    };
    if !ok {
        tracing::warn!(alert = key, channel = c.name(), "delivery failed: {detail}");
    }
    let row = DeliveryRow {
        alert: key.into(),
        since,
        channel: c.name().into(),
        delivery: dl.name().into(),
        ok,
        detail,
        at: now,
    };
    // Not recorded means it would be sent again next pass: keep it here until it can be.
    if refused(d) || d.store.add_delivery(&row).is_err() {
        d.notify.mem().sent.push(row);
    }
}

/// Only a task whose change merged is announced as landed: a task closed with no change, and
/// a canceled one (even one that had landed before it was reopened), makes no sound.
fn is_merged(state: State, landed: Option<LandedOutcome>) -> bool {
    state == State::Landed && landed == Some(LandedOutcome::Merged)
}

/// "Landed" is an event, not a condition that holds: a short spoken line, once per task, and
/// nothing for what had landed before the daemon started looking.
fn announce_landed(d: &Daemon, s: &Settings, now: u64) {
    let Ok(w) = d.world() else { return };
    let landed: BTreeSet<u64> = w
        .tasks
        .values()
        .filter(|t| is_merged(t.state, t.landed))
        .map(|t| t.id.0)
        .collect();
    let mut seen = d
        .notify
        .landed_seen
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(before) = seen.as_ref() {
        let speaks = s
            .routing
            .rules("landed")
            .iter()
            .any(|r| r.channel.audible());
        for id in landed.difference(before) {
            if let (true, Some(t)) = (speaks, w.tasks.get(&TaskId(*id))) {
                let line = n::sentence(
                    "landed",
                    &n::spoken_subject(
                        &d.project(t.project)
                            .map(|p| p.id.clone())
                            .unwrap_or_default(),
                        *id,
                        &t.title,
                    ),
                    "",
                    false,
                );
                let sound = s
                    .routing
                    .rules("landed")
                    .iter()
                    .any(|r| r.channel == Channel::Sound);
                let _ = d.store.enqueue_announcement(
                    &format!("landed:{id}"),
                    "landed",
                    &line,
                    sound,
                    true,
                    now,
                );
            }
        }
    }
    *seen = Some(landed);
}

/// With speech on and no monitor around, say what is waiting, one at a time, with the
/// configured command.
fn daemon_speech(d: &Daemon, s: &Settings, now: u64) {
    use std::sync::atomic::Ordering;
    let last = *d
        .notify
        .last_claim
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if s.speech_command.is_empty() || !n::daemon_should_speak(s.daemon_speech, last, now) {
        return;
    }
    // Still saying the last batch: leave the rest queued rather than wait for it.
    if d.notify.speaking.swap(true, Ordering::SeqCst) {
        return;
    }
    let playing = d.notify.playing();
    let taken = d
        .store
        .take_announcements(
            "daemon",
            now.saturating_sub(s.stale_ms),
            PLAIN_TAKE,
            now,
            false,
        )
        .unwrap_or_default();
    // Delivery is recorded on the original rows, whatever is said in their place.
    record_played(
        d,
        &taken
            .iter()
            .filter(|r| r.speech)
            .cloned()
            .collect::<Vec<_>>(),
        d.cfg.speech_sound_player.is_some(),
        now,
    );
    drop(playing);
    let rows = fold_for_speech(d, s, "daemon", taken, now);
    if !rows.iter().any(|r| r.speech) {
        d.notify.speaking.store(false, Ordering::SeqCst);
        return;
    }
    let command = s.speech_command.clone();
    let sound_player = d.cfg.speech_sound_player.clone();
    let limit = d.cfg.speech_timeout;
    let flag = d.notify.speaking.clone();
    let spawned = std::thread::Builder::new().name("speech".into()).spawn({
        let flag = flag.clone();
        move || {
            let (program, args) = command.split_first().expect("speech command is set");
            for row in rows.iter().filter(|r| r.speech) {
                if let Some(player) = sound_player.as_ref().filter(|_| row.sound) {
                    let sound = n::sound_for(&row.kind).default_sound();
                    run_audio_command(
                        Command::new(player).arg(format!("/System/Library/Sounds/{sound}.aiff")),
                        limit,
                    );
                }
                run_audio_command(Command::new(program).args(args).arg(&row.sentence), limit);
            }
            flag.store(false, Ordering::SeqCst);
        }
    });
    if spawned.is_err() {
        flag.store(false, Ordering::SeqCst);
    }
}

/// Three or more announcements that carry speech (`settings.summarize_from`) become one summary.
/// The summary uses the most urgent kind and carries sound if any folded row had sound.
/// Rows with sound only stay. A backlog line among the rows is folded in.
fn fold_for_speech(
    d: &Daemon,
    settings: &Settings,
    client: &str,
    mut rows: Vec<AnnouncementRow>,
    now: u64,
) -> Vec<AnnouncementRow> {
    let from = settings.summarize_from;
    let is_line = |r: &AnnouncementRow| r.key.starts_with("summary:");
    let count = |rows: &[AnnouncementRow]| rows.iter().filter(|r| r.speech && !is_line(r)).count();
    if from == 0 || count(&rows) < from {
        return rows;
    }
    // The first batch was cut at PLAIN_TAKE: take the rest of the queue so the count is true.
    if rows.len() >= PLAIN_TAKE {
        let more = d
            .store
            .take_announcements(
                client,
                now.saturating_sub(settings.stale_ms),
                FOLD_TAKE,
                now,
                false,
            )
            .unwrap_or_default();
        // Record delivery for the additional spoken rows, just as for the first batch.
        let spoken: Vec<_> = more.iter().filter(|r| r.speech).cloned().collect();
        record_played(
            d,
            &spoken,
            client != "daemon" || d.cfg.speech_sound_player.is_some(),
            now,
        );
        rows.extend(more);
    }
    let folded: Vec<AnnouncementRow> = rows
        .iter()
        .filter(|r| r.speech && !is_line(r))
        .cloned()
        .collect();
    let world = d.world().ok();
    let diagnoses = std::cell::OnceCell::new();
    let items: Vec<_> = folded
        .iter()
        .map(|r| {
            let alert_key = parse_alert_key(&r.key);
            let key = alert_key.as_ref().map_or(r.key.as_str(), |a| a.0.as_str());
            let kind = match key.split_once(':').map(|(prefix, _)| prefix) {
                Some("approval" | "extension-approval") => "approval",
                Some("proposed") => "proposal",
                _ => &r.kind,
            };
            let project = world.as_ref().and_then(|w| {
                let task = task_of_key(key).map(TaskId).or_else(|| {
                    let (prefix, id) = key.split_once(':')?;
                    let id: u64 = id.parse().ok()?;
                    match prefix {
                        "diagnosis" | "diagnosis-applied" => diagnoses
                            .get_or_init(|| d.store.diagnoses(None).unwrap_or_default())
                            .iter()
                            .find(|r| r.id == id)
                            .map(|r| TaskId(r.task)),
                        "silent" => w.step_runs.get(&StepRunId(id)).map(|r| r.task),
                        _ => None,
                    }
                });
                match task {
                    Some(t) => w.projects.get(&w.tasks.get(&t)?.project),
                    None => crate::releases::alerts::project_of_key(key)
                        .and_then(|p| w.projects.get(&mason_core::ProjectId(p))),
                }
            });
            (
                kind.to_string(),
                project.map_or_else(String::new, |p| p.name.clone()),
            )
        })
        .collect();
    let sentence = n::summary_sentence(&items);
    let parts: Vec<(String, String)> = folded
        .iter()
        .map(|r| {
            (
                title_of(&r.sentence),
                target_of(&r.key, &r.kind, &|prefix, id| task_behind(d, prefix, id)),
            )
        })
        .collect();
    let kind = folded
        .iter()
        .min_by_key(|r| n::sound_for(&r.kind))
        .map_or("info", |r| r.kind.as_str());
    let sound = folded.iter().any(|r| r.sound);
    let key = format!("summary:{client}:{now}");
    let mut kept: Vec<AnnouncementRow> = rows.into_iter().filter(|r| !r.speech).collect();
    {
        let mut m = d.notify.mem();
        // Only the latest few summaries are kept: a monitor shows one as it is spoken.
        while m.parts.len() >= 20 {
            let Some(first) = m.parts.keys().next().cloned() else {
                break;
            };
            m.parts.remove(&first);
        }
        m.parts.insert(key.clone(), parts);
    }
    if d.store
        .enqueue_announcement(&key, kind, &sentence, sound, true, now)
        .unwrap_or(false)
    {
        let got = d
            .store
            .take_announcements(client, now.saturating_sub(settings.stale_ms), 1, now, false)
            .unwrap_or_default();
        kept.extend(got);
    } else {
        kept.extend(folded);
    }
    kept
}

/// Play a sound or speak a sentence, killing the command if it outlives the timeout.
fn run_audio_command(command: &mut Command, limit: std::time::Duration) {
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("daemon audio: cannot run {:?}: {e}", command.get_program());
            return;
        }
    };
    let end = std::time::Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if std::time::Instant::now() < end => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                tracing::warn!(
                    "daemon audio: {:?} did not finish in {limit:?}; killed it",
                    command.get_program()
                );
                return;
            }
            Err(e) => {
                tracing::warn!("daemon audio: {:?}: {e}", command.get_program());
                return;
            }
        }
    }
}

// ---- who speaks ------------------------------------------------------------------------

/// The `mason://` page an announcement is about. `resolve(prefix, id)` names the task behind a
/// key such as `diagnosis:<id>`. A task's alert opens the task, never health; health is only
/// for what names nothing better.
fn target_of(key: &str, kind: &str, resolve: &dyn Fn(&str, u64) -> Option<u64>) -> String {
    let alert = parse_alert_key(key);
    let key = alert.as_ref().map_or(key, |a| a.0.as_str());
    if let Some(t) = task_of_key(key) {
        return format!("mason://task/{t}");
    }
    if let Some(target) = crate::releases::alerts::target_of_key(key) {
        return target;
    }
    if let Some((prefix, rest)) = key.split_once(':') {
        if matches!(prefix, "diagnosis" | "diagnosis-applied" | "silent") {
            if let Some(t) = rest.parse().ok().and_then(|id| resolve(prefix, id)) {
                return format!("mason://task/{t}");
            }
        }
        if matches!(prefix, "landing" | "testing-pause" | "red-stuck") {
            return "mason://landing".into();
        }
        if matches!(prefix, "account-hold" | "extra-billing" | "usage-warn") {
            return "mason://usage".into();
        }
    }
    if kind == "landing" {
        "mason://landing".into()
    } else if kind.starts_with("provider_") {
        "mason://usage".into()
    } else {
        "mason://health".into()
    }
}

/// A short title for a bar row: the spoken sentence, cut at 80 characters.
fn title_of(sentence: &str) -> String {
    let s = sentence.trim();
    if s.chars().count() <= 80 {
        return s.to_string();
    }
    let cut: String = s.chars().take(79).collect();
    format!("{}…", cut.trim_end())
}

/// The task behind a `diagnosis:<id>` or `silent:<step run id>` key.
fn task_behind(d: &Daemon, prefix: &str, id: u64) -> Option<u64> {
    match prefix {
        "diagnosis" | "diagnosis-applied" => d
            .store
            .diagnoses(None)
            .unwrap_or_default()
            .iter()
            .find(|r| r.id == id)
            // A project problem's card (task 0) has no task to open.
            .filter(|r| r.task != 0)
            .map(|r| r.task),
        "silent" => d
            .world()
            .ok()?
            .step_runs
            .get(&StepRunId(id))
            .map(|r| r.task.0),
        _ => None,
    }
}

fn announcement_json(d: &Daemon, r: &AnnouncementRow) -> Value {
    let target = target_of(&r.key, &r.kind, &|prefix, id| task_behind(d, prefix, id));
    let parts: Vec<Value> = d
        .notify
        .mem()
        .parts
        .get(&r.key)
        .map(|p| {
            p.iter()
                .map(|(title, target)| json!({"title": title, "target": target}))
                .collect()
        })
        .unwrap_or_default();
    json!({
        "target": target, "title": title_of(&r.sentence), "parts": parts,
        "alert": parse_alert_key(&r.key).map(|a| a.0),
        "id": r.id, "key": r.key, "kind": r.kind, "sentence": r.sentence,
        "sound": r.sound, "speech": r.speech,
        "sound_name": n::sound_for(&r.kind).name(),
        "created_at": r.created_at, "taken_at": r.taken_at, "taken_by": r.taken_by,
        "played": r.played(),
    })
}

/// Whether an announcement key is for an alert's reminder round.
fn is_reminder_key(key: &str) -> bool {
    key.starts_with("alert:")
        && key
            .rsplit(':')
            .nth(1)
            .is_some_and(|l| l.starts_with("reminder"))
}

/// How many reminder announcements are waiting to be taken.
fn reminder_alerts(d: &Daemon) -> usize {
    d.store
        .pending_announcements(1000)
        .unwrap_or_default()
        .iter()
        .filter(|r| is_reminder_key(&r.key))
        .count()
}

/// A monitor asks whether it is the one that speaks. If it is, it is given what is waiting, in
/// order; if not, nothing, and the announcements wait for the one that is. A muted monitor is
/// counted as present (the daemon stays quiet too) but never speaks.
pub fn claim(d: &Daemon, client: &str, muted: bool) -> Value {
    claim_at(d, client, muted, now_ms())
}

/// `claim` at a given time in milliseconds (tests drive the clock through this).
pub fn claim_at(d: &Daemon, client: &str, muted: bool, now: u64) -> Value {
    let settings = load(d).unwrap_or_default();
    *d.notify
        .last_claim
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(now);
    let mut claims = d.notify.claims.lock().unwrap_or_else(|e| e.into_inner());
    // Nobody was listening if no unmuted claim is recent: what queued meanwhile is a backlog.
    let backlog = !claims
        .iter()
        .any(|c| now.saturating_sub(c.at_ms) < n::TAKEOVER_MS * 4);
    claims.retain(|c| c.client != client && now.saturating_sub(c.at_ms) < n::TAKEOVER_MS * 4);
    if !muted {
        claims.push(Claim {
            client: client.into(),
            at_ms: now,
        });
    }
    let mut speaker = d.notify.speaker.lock().unwrap_or_else(|e| e.into_inner());
    *speaker = n::elect(
        &claims,
        now,
        speaker.as_deref(),
        settings.preferred.as_deref(),
    );
    let me = !muted && speaker.as_deref() == Some(client);
    let mut played: Vec<AnnouncementRow> = vec![];
    let playing = d.notify.playing();
    let rows = if me {
        catch_up(d, &settings, now);
        let waiting = reminder_alerts(d);
        let mut rows = d
            .store
            .take_announcements(
                client,
                now.saturating_sub(settings.stale_ms),
                PLAIN_TAKE,
                now,
                backlog,
            )
            .unwrap_or_default();
        // Reminders for alerts already heard are dropped by the store, not replayed. Say once
        // that they are still there.
        let kept = rows.iter().filter(|r| is_reminder_key(&r.key)).count();
        let dropped = waiting.saturating_sub(kept);
        if backlog && dropped >= 2 {
            let line = format!("{dropped} alerts are still waiting.");
            let key = format!("summary:{now}");
            if d.store
                .enqueue_announcement(&key, "info", &line, true, true, now)
                .unwrap_or(false)
            {
                rows.extend(
                    d.store
                        .take_announcements(
                            client,
                            now.saturating_sub(settings.stale_ms),
                            1,
                            now,
                            false,
                        )
                        .unwrap_or_default(),
                );
            }
        }
        played = rows.clone();
        fold_for_speech(d, &settings, client, rows, now)
    } else {
        vec![]
    };
    record_played(d, &played, true, now);
    drop(playing);
    json!({
        "reaches_without_monitor": settings.reaches_without_monitor(),
        "speaker": me,
        "speaker_id": *speaker,
        // The alerts that still hold: a monitor drops the bar row of one that is not listed.
        "live_alerts": if me {
            live_alerts(d, true).unwrap_or_default().into_iter().map(|a| a.key).collect::<Vec<_>>()
        } else {
            vec![]
        },
        "announcements": rows.iter().map(|r| announcement_json(d, r)).collect::<Vec<_>>(),
    })
}

/// Acknowledge an alert: its noise stops; it stays visible while its condition holds.
pub fn ack(d: &Daemon, key: &str) -> Result<bool, String> {
    d.store.ack_alert(key, now_ms()).map_err(|e| e.to_string())
}

/// Send a test through one channel, so the owner knows it works.
pub fn test(d: &Arc<Daemon>, channel: &str) -> Result<Value, String> {
    let c = Channel::parse(channel).ok_or_else(|| format!("no channel {channel:?}"))?;
    let s = load(d)?;
    let now = now_ms();
    match c {
        Channel::Monitor => Ok(
            json!({"channel": "monitor", "note": "the monitor shows the alerts list; nothing to send"}),
        ),
        Channel::Sound | Channel::Speech => {
            let line = "This is a test of MASON's voice.";
            d.store
                .enqueue_announcement(&format!("test:{now}"), "info", line, true, true, now)
                .map_err(|e| e.to_string())?;
            Ok(json!({"channel": channel, "queued": line}))
        }
        Channel::Apns => {
            let cfg = s
                .apns
                .as_ref()
                .ok_or_else(|| "apns is not configured in notify.toml".to_string())?;
            let m = Message {
                key: "test".into(),
                kind: "info".into(),
                title: "MASON: test".into(),
                body: "This is a test notification from MASON.".into(),
                reminder: false,
                at_ms: now,
            };
            let n_devices = apns_targets(d, cfg).len();
            match send_apns(d, &s, &m, &Context::default()) {
                None => Err(
                    "no device has registered for push yet (open the app on the phone or iPad)"
                        .into(),
                ),
                Some(Ok(())) => Ok(json!({"channel": "apns", "sent": true, "devices": n_devices})),
                Some(Err(e)) => Err(e.to_string()),
            }
        }
        _ => {
            let nt = notifier(&s, c)
                .ok_or_else(|| format!("{channel} is not configured in notify.toml"))?;
            let m = Message {
                key: "test".into(),
                kind: "info".into(),
                title: "MASON: test".into(),
                body: "This is a test notification from MASON.".into(),
                reminder: false,
                at_ms: now,
            };
            nt.send(&m).map_err(|e| e.to_string())?;
            Ok(json!({"channel": channel, "sent": true}))
        }
    }
}

/// What the Settings page and `mason notify status` show.
pub fn status(d: &Daemon) -> Value {
    let (s, err) = match load(d) {
        Ok(s) => (s, None),
        Err(e) => (Settings::default(), Some(e)),
    };
    let rules = |k: &str| -> Vec<Value> {
        s.routing
            .rules(k)
            .iter()
            .map(|r| json!({"channel": r.channel.name(), "after_s": r.after_ms / 1000}))
            .collect()
    };
    json!({
        "error": err,
        "routing": n::CONDITIONS.iter().map(|k| json!({"condition": k, "rules": rules(k)})).collect::<Vec<_>>(),
        "reminder_after_s": s.routing.reminder_ms / 1000,
        "reminder_repeat_s": s.routing.repeat_ms / 1000,
        "repeating": n::REPEATING,
        "daemon_speech": s.daemon_speech && !s.speech_command.is_empty(),
        "reaches_without_monitor": s.reaches_without_monitor(),
        "configured": {"email": s.email.is_some(), "push": s.ntfy.is_some(), "webhook": s.webhook.is_some(), "apns": s.apns.is_some()},
        "apns_devices": s.apns.as_ref().map_or(0, |a| apns_targets(d, a).len()),
        "speaker": *d.notify.speaker.lock().unwrap_or_else(|e| e.into_inner()),
        "last_played": d.store.last_played().unwrap_or_default(),
        "deliveries": d.store.recent_audible_deliveries(20).unwrap_or_default().iter().map(|r| json!({
            "alert": r.alert, "since": r.since, "channel": r.channel, "delivery": r.delivery, "ok": r.ok, "at": r.at,
        })).collect::<Vec<_>>(),
        "recent": d.store.announcements(10).unwrap_or_default().iter().map(|r| announcement_json(d, r)).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_task(_: &str, _: u64) -> Option<u64> {
        None
    }

    #[test]
    fn a_task_closed_with_no_change_is_not_announced() {
        assert!(!is_merged(
            State::Landed,
            Some(LandedOutcome::ClosedNoChange)
        ));
    }

    #[test]
    fn a_canceled_task_is_not_announced() {
        assert!(!is_merged(State::Canceled, None));
        // Landed, reopened, then canceled: `landed` is still set.
        assert!(!is_merged(State::Canceled, Some(LandedOutcome::Merged)));
        assert!(!is_merged(
            State::Canceled,
            Some(LandedOutcome::ClosedNoChange)
        ));
    }

    #[test]
    fn a_merged_task_is_announced_once() {
        assert!(is_merged(State::Landed, Some(LandedOutcome::Merged)));
        let ids: BTreeSet<u64> = [(7, true), (7, true)]
            .iter()
            .filter(|(_, m)| *m)
            .map(|(i, _)| *i)
            .collect();
        assert_eq!(ids.len(), 1);
    }

    #[test]
    fn the_landed_summary_counts_merged_tasks_only() {
        let tasks = [
            (State::Landed, Some(LandedOutcome::Merged)),
            (State::Landed, Some(LandedOutcome::ClosedNoChange)),
            (State::Canceled, Some(LandedOutcome::Merged)),
            (State::Landed, Some(LandedOutcome::Merged)),
        ];
        let items: Vec<(String, String)> = tasks
            .iter()
            .filter(|(s, l)| is_merged(*s, *l))
            .map(|_| ("landed".to_string(), "mason".to_string()))
            .collect();
        assert_eq!(
            n::summary_sentence(&items),
            "2 mason tasks have landed; come have a look."
        );
    }

    /// Every kind the daemon raises is in `ALERT_KINDS`, so it is routed or named monitor-only.
    /// The kinds are read from the sources: the second element of an alert tuple, or the kind
    /// given to `Landing::raise`.
    #[test]
    fn every_kind_the_daemon_raises_is_listed() {
        let tuple = regex::Regex::new(concat!(
            r#"\(\s*(?:format!\((?:[^()]|\((?:[^()]|\([^()]*\))*\))*\)|"[^"\n]*"\.(?:into|to_string)\(\)"#,
            r#"|[\w.]+(?:\(\))?),\s*"([A-Za-z0-9_-]+)"\.(?:into|to_string)\(\),"#,
        ))
        .unwrap();
        let raise = regex::Regex::new(
            r#"\.raise\(\s*[\w.()]+,\s*(?:&?[\w.()]+|"[^"]*"|&format!\([^;]*?\)),\s*"([\w-]+)""#,
        )
        .unwrap();
        let mut dirs = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        let mut kinds = std::collections::BTreeSet::from([
            crate::releases::alerts::KIND.to_string(),
            crate::newproject_ready::KIND.to_string(),
        ]);
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                let src = std::fs::read_to_string(&path).unwrap();
                if !(src.contains("(String, String, String)>") || src.contains(".raise(")) {
                    continue;
                }
                let code = src.split("\n#[cfg(test)]\nmod ").next().unwrap();
                for found in tuple.captures_iter(code).chain(raise.captures_iter(code)) {
                    kinds.insert(found[1].to_string());
                }
            }
        }
        for known in ["failed", "needs_you", "landing", "numbers", "long_wait"] {
            assert!(kinds.contains(known), "the scan no longer finds `{known}`");
        }
        let missing: Vec<&String> = kinds
            .iter()
            .filter(|k| !n::ALERT_KINDS.contains(&k.as_str()))
            .collect();
        assert!(missing.is_empty(), "not in ALERT_KINDS: {missing:?}");
    }

    #[test]
    fn every_announcement_carries_a_target() {
        for (key, kind, want) in [
            (
                "alert:failed:12:100:initial:01",
                "failed",
                "mason://task/12",
            ),
            (
                "alert:question:7:100:initial:11",
                "needs_you",
                "mason://task/7",
            ),
            ("landed:44", "landed", "mason://task/44"),
            (
                "alert:landing:2:frozen:100:initial:01",
                "landing",
                "mason://landing",
            ),
            ("testing-pause:3:warn", "notice", "mason://landing"),
            (
                "alert:provider-x:100:initial:01",
                "provider_limit",
                "mason://usage",
            ),
            ("alert:disk:100:initial:01", "disk", "mason://health"),
            (
                "alert:landing:2:release:7:100:initial:11",
                "release",
                "mason://release/7",
            ),
            (
                "alert:landing:2:release-fix:7:100:initial:11",
                "release",
                "mason://release/7",
            ),
            ("test:5", "info", "mason://health"),
        ] {
            assert_eq!(target_of(key, kind, &no_task), want, "{key}");
        }
    }

    #[test]
    fn a_task_alert_targets_the_task_not_health() {
        let resolve = |p: &str, id: u64| (p == "diagnosis" && id == 9).then_some(31);
        assert_eq!(
            target_of("alert:diagnosis:9:100:initial:01", "diagnosis", &resolve),
            "mason://task/31"
        );
        assert_eq!(
            target_of("alert:diagnosis:8:100:initial:01", "diagnosis", &resolve),
            "mason://health"
        );
    }

    #[test]
    fn a_folded_summary_keeps_each_parts_target() {
        let rows = [
            ("alert:failed:3:1:initial:01", "failed", "Task 3 failed."),
            ("landed:4", "landed", "Task 4 landed."),
        ];
        let parts: Vec<(String, String)> = rows
            .iter()
            .map(|(k, kind, s)| (title_of(s), target_of(k, kind, &no_task)))
            .collect();
        assert_eq!(parts[0], ("Task 3 failed.".into(), "mason://task/3".into()));
        assert_eq!(parts[1].1, "mason://task/4");
        assert!(title_of(&"x".repeat(200)).chars().count() <= 80);
    }

    #[test]
    fn empty_settings_are_the_defaults() {
        let s = parse("").unwrap();
        assert_eq!(s.routing, Routing::defaults());
        assert!(!s.daemon_speech);
    }

    #[test]
    fn stall_after_defaults_to_thirty_minutes_and_zero_is_off() {
        assert_eq!(parse("").unwrap().stall_ms, 30 * n::MINUTE_MS);
        assert_eq!(parse("[stall]\nafter = \"2s\"\n").unwrap().stall_ms, 2000);
        assert_eq!(parse("[stall]\nafter = \"0\"\n").unwrap().stall_ms, 0);
        assert_eq!(parse("[stall]\nafter = 0\n").unwrap().stall_ms, 0);
    }

    #[test]
    fn overrides_quiet_hours_and_channels_parse() {
        let s = parse(
            r#"
[routing.failed]
sound = "0"
push = "5m"
[quiet]
sound = "22:00-07:00"
push = "23:30-06:00"
[reminder]
after = "45m"
repeat = "3h"
[speech]
daemon = true
command = ["say", "-v", "Samantha"]
[ntfy]
topic = "mason"
token_env = "NO_SUCH_VAR_FOR_MASON_TEST"
[email]
server = "mail.example.test:587"
from = "mason@example.test"
to = "me@example.test"
user = "mason"
password = "pw"
"#,
        )
        .unwrap();
        let r = s.routing.rules("failed");
        assert_eq!(r[0].channel, Channel::Monitor);
        assert_eq!(
            r.iter()
                .find(|x| x.channel == Channel::Push)
                .unwrap()
                .after_ms,
            300_000
        );
        assert!(r.iter().all(|x| x.channel != Channel::Speech));
        assert!(s.routing.is_quiet(Channel::Sound, 23 * 60));
        assert_eq!(s.routing.reminder_ms, 45 * n::MINUTE_MS);
        assert_eq!(s.routing.repeat_ms, 180 * n::MINUTE_MS);
        assert_eq!(
            parse("[reminder]\nrepeat = 0\n").unwrap().routing.repeat_ms,
            0
        );
        assert_eq!(parse("").unwrap().routing.repeat_ms, 120 * n::MINUTE_MS);
        assert_eq!(s.speech_command, vec!["say", "-v", "Samantha"]);
        assert_eq!(s.ntfy.unwrap().0, "https://ntfy.sh");
        let e = s.email.unwrap();
        assert_eq!(e.url, "smtp://mail.example.test:587");
        assert!(e.require_tls);
    }

    #[test]
    fn the_long_wait_setting_defaults_to_an_hour_and_zero_turns_it_off() {
        assert_eq!(parse("").unwrap().long_wait_ms, 60 * n::MINUTE_MS);
        assert_eq!(
            parse("[stall]\nlong_wait = \"15m\"\n")
                .unwrap()
                .long_wait_ms,
            15 * n::MINUTE_MS
        );
        assert_eq!(parse("[stall]\nlong_wait = 0\n").unwrap().long_wait_ms, 0);
        assert!(parse("[stall]\nother = 1\n").is_err());
    }

    #[test]
    fn mistakes_are_named() {
        assert!(parse("[routing.failed]\nfax = \"0\"")
            .unwrap_err()
            .contains("fax"));
        assert!(parse("[quiet]\nsound = \"late\"")
            .unwrap_err()
            .contains("22:00-07:00"));
        assert!(parse("[email]\nserver = \"x\"")
            .unwrap_err()
            .contains("required"));
        assert!(parse("[loud]\n").unwrap_err().contains("loud"));
    }
}
