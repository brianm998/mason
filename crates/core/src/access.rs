// SPDX-License-Identifier: GPL-3.0-or-later

//! Who may do what over the network (Part 16), as decisions over values. A device that
//! paired holds a token with one of two roles; a pairing code turns into a token once. Nothing
//! here reads a clock or makes a random number: time and the code itself come in as arguments.

/// A pairing code lives this long.
pub const CODE_TTL_MS: u64 = 120_000;
/// Misses from one source before it is held off.
pub const FREE_MISSES: u32 = 3;
/// The first hold-off, doubled for each further miss.
pub const BACKOFF_BASE_MS: u64 = 2_000;
/// The longest hold-off.
pub const BACKOFF_MAX_MS: u64 = 15 * 60_000;
/// Sources remembered at once; the one least recently heard from is dropped first.
pub const MAX_SOURCES: usize = 1024;
/// Misses from all sources since the newest code was issued before the codes are voided: one
/// guess in 10^6 against an eight-digit code.
pub const MAX_MISSES_PER_CODE: u32 = 100;
/// A code is this many digits.
pub const CODE_DIGITS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Acts as the owner: answers, cancels, lands.
    Owner,
    /// Reads and subscribes; changes nothing.
    Viewer,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Viewer => "viewer",
        }
    }
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "owner" => Some(Role::Owner),
            "viewer" => Some(Role::Viewer),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    Allow,
    Refuse(u16, String),
}

/// The one change a viewer may make: set or clear the push token of its own device. The route
/// names no device; the daemon applies it to the caller's own row (the LAN guard's peer), so a
/// viewer cannot touch anyone else's.
pub fn is_self_push(method: &str, path: &str) -> bool {
    path == "/devices/self/push" && matches!(method, "POST" | "DELETE")
}

/// May a device with this role make this request? Anything that is not a plain read is a
/// change. Managing devices and pairing codes is the owner's alone.
pub fn decide(role: Role, method: &str, path: &str) -> Access {
    let path = path.split(['?', '#']).next().unwrap_or(path);
    if is_self_push(method, path) {
        return Access::Allow;
    }
    let read = matches!(method, "GET" | "HEAD");
    let admin = path == "/devices"
        || path.starts_with("/devices/")
        || path == "/pair/codes"
        || path.starts_with("/pair/requests")
        || path.starts_with("/lan");
    match role {
        Role::Owner => Access::Allow,
        Role::Viewer if admin => Access::Refuse(403, "a viewer cannot manage devices".into()),
        Role::Viewer if read => Access::Allow,
        Role::Viewer => Access::Refuse(403, "a viewer can look but not change anything".into()),
    }
}

// ---- who is calling, and the route access table (#2378) ---------------------------------------

/// Who is making a request. Derived by the daemon from what the caller proves (the owner secret,
/// a run token, a device token), never from a name the caller writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Principal {
    /// A local process that holds the owner secret: the owner's CLI and monitors.
    OwnerLocal,
    /// A step's agent, holding the run token of its live run.
    Agent { run: u64, task: u64 },
    /// A paired device, with the role its token carries.
    Device { id: u64, role: Role },
}

/// What a principal is, for the access table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    OwnerLocal,
    Agent,
    OwnerDevice,
    Viewer,
}

impl Principal {
    pub fn kind(&self) -> Kind {
        match self {
            Principal::OwnerLocal => Kind::OwnerLocal,
            Principal::Agent { .. } => Kind::Agent,
            Principal::Device {
                role: Role::Owner, ..
            } => Kind::OwnerDevice,
            Principal::Device {
                role: Role::Viewer, ..
            } => Kind::Viewer,
        }
    }
    /// A request that came over the network from a paired device.
    pub fn is_device(&self) -> bool {
        matches!(self, Principal::Device { .. })
    }
    /// The owner, locally or on a paired device.
    pub fn is_owner(&self) -> bool {
        matches!(self.kind(), Kind::OwnerLocal | Kind::OwnerDevice)
    }
}

/// What a route needs of its caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// Any principal, viewers included.
    Read,
    /// The owner: `OwnerLocal` or an owner device.
    OwnerOnly,
    /// `OwnerLocal` only: the route sets a command, a definition, a node or a pairing.
    LocalOnly,
    /// The owner, or the agent of a live run.
    AgentOk,
    /// Its own credential (the GitHub webhook's HMAC).
    Open,
}

use Rule::*;

/// One row per `(method, route pattern)` of `http::api_router`, plus `/ws`. A test reads
/// the HTTP router and its resource modules and fails on a route with no row or a row with no route.
pub const ROUTES: &[(&str, &str, Rule)] = &[
    ("GET", "/status", Read),
    ("GET", "/agents", Read),
    ("GET", "/node/status", Read),
    ("POST", "/node/pair-code", LocalOnly),
    ("POST", "/node/accept", LocalOnly),
    ("GET", "/node/coordinators", Read),
    ("POST", "/node/coordinators/remove", LocalOnly),
    ("POST", "/node/stop-jobs", LocalOnly),
    ("GET", "/node/jobs", Read),
    ("POST", "/node/doctor", OwnerOnly),
    ("GET", "/nodes", Read),
    ("GET", "/nodes/load", Read),
    ("POST", "/nodes/add", LocalOnly),
    ("POST", "/nodes/update", LocalOnly),
    ("POST", "/nodes/remove", LocalOnly),
    ("POST", "/nodes/use", LocalOnly),
    ("POST", "/nodes/settings", LocalOnly),
    ("POST", "/nodes/sync", LocalOnly),
    ("POST", "/nodes/show", OwnerOnly),
    ("GET", "/lan", OwnerOnly),
    ("GET", "/lan/doctor", OwnerOnly),
    ("POST", "/pair/codes", LocalOnly),
    ("POST", "/pair/requests/{id}/allow", LocalOnly),
    ("POST", "/pair/requests/{id}/deny", OwnerOnly),
    ("POST", "/pair/requests/mute", OwnerOnly),
    ("GET", "/devices", OwnerOnly),
    ("POST", "/devices/{id}/revoke", OwnerOnly),
    ("POST", "/devices/self/push", OwnerOnly),
    ("DELETE", "/devices/self/push", OwnerOnly),
    ("GET", "/releases", Read),
    ("GET", "/releases/last", Read),
    ("GET", "/releases/last-attempt", Read),
    ("POST", "/releases/start", OwnerOnly),
    ("GET", "/releases/night", Read),
    ("POST", "/releases/night/request", OwnerOnly),
    ("POST", "/releases/setup/start", OwnerOnly),
    ("POST", "/releases/setup/open", OwnerOnly),
    ("GET", "/releases/plans", Read),
    ("POST", "/releases/plans", OwnerOnly),
    ("GET", "/releases/plans/{id}", Read),
    ("POST", "/releases/plans/{id}/add", OwnerOnly),
    ("POST", "/releases/plans/{id}/drop", OwnerOnly),
    ("POST", "/releases/plans/{id}/cancel", OwnerOnly),
    ("POST", "/releases/plans/{id}/answer", OwnerOnly),
    ("POST", "/releases/clear-failed", OwnerOnly),
    ("POST", "/releases/{id}/cancel", OwnerOnly),
    ("POST", "/releases/{id}/retry", OwnerOnly),
    ("POST", "/releases/{id}/watch", OwnerOnly),
    ("POST", "/releases/{id}/notes-edit", OwnerOnly),
    ("POST", "/releases/{id}/notes-regenerate", OwnerOnly),
    ("GET", "/releases/secrets", OwnerOnly),
    ("GET", "/releases/version", Read),
    ("GET", "/releases/accounting", Read),
    ("GET", "/releases/downloads", Read),
    ("POST", "/releases/cleanup", OwnerOnly),
    ("GET", "/releases/{id}", Read),
    ("GET", "/tasks", Read),
    ("POST", "/tasks", AgentOk),
    ("POST", "/tasks/submit", OwnerOnly),
    ("GET", "/tasks/{id}", Read),
    ("POST", "/tasks/{id}/cancel", OwnerOnly),
    ("POST", "/tasks/{id}/move", OwnerOnly),
    ("POST", "/tasks/{id}/tick", OwnerOnly),
    ("POST", "/tasks/{id}/untick", OwnerOnly),
    ("POST", "/tasks/{id}/help", OwnerOnly),
    ("GET", "/tasks/{id}/edits", Read),
    ("GET", "/tasks/{id}/owner-notes", Read),
    ("POST", "/tasks/{id}/notes", OwnerOnly),
    ("GET", "/tasks/{id}/attachments", Read),
    ("POST", "/tasks/{id}/attachments", OwnerOnly),
    ("GET", "/tasks/{id}/attachments/{name}", Read),
    ("DELETE", "/tasks/{id}/attachments/{name}", OwnerOnly),
    ("POST", "/tasks/{id}/refine", OwnerOnly),
    ("GET", "/tasks/{id}/split", Read),
    ("POST", "/tasks/{id}/split", OwnerOnly),
    ("POST", "/tasks/{id}/owner-notes/clear", OwnerOnly),
    ("POST", "/tasks/{id}/retry", AgentOk),
    ("POST", "/tasks/{id}/diagnose", OwnerOnly),
    ("GET", "/tasks/{id}/diagnoses", Read),
    ("POST", "/tasks/{id}/diagnoses/{did}/{what}", OwnerOnly),
    ("POST", "/tasks/{id}/approve", OwnerOnly),
    ("POST", "/tasks/{id}/waive-weakening", OwnerOnly),
    ("POST", "/tasks/{id}/approve-protected", OwnerOnly),
    ("POST", "/tasks/{id}/reject", OwnerOnly),
    ("POST", "/tasks/{id}/defer", OwnerOnly),
    ("POST", "/tasks/{id}/undefer", OwnerOnly),
    ("POST", "/tasks/{id}/explore-anyway", OwnerOnly),
    ("POST", "/tasks/{id}/overrides", OwnerOnly),
    ("POST", "/tasks/{id}/priority", OwnerOnly),
    ("POST", "/tasks/{id}/hold", OwnerOnly),
    ("GET", "/tasks/{id}/budget", Read),
    ("POST", "/tasks/{id}/budget", OwnerOnly),
    ("POST", "/tasks/{id}/update-priority", OwnerOnly),
    ("POST", "/tasks/{id}/edit", OwnerOnly),
    ("POST", "/tasks/{id}/run_on", OwnerOnly),
    ("POST", "/tasks/{id}/testing", OwnerOnly),
    ("GET", "/projects/{name}/definition", Read),
    ("GET", "/projects/{name}/extensions", Read),
    ("GET", "/projects/{name}/plan", Read),
    ("GET", "/projects/{name}/placement-audit", Read),
    ("GET", "/projects/{name}/nightly-lift", Read),
    ("POST", "/projects/{name}/nightly-lift", OwnerOnly),
    ("DELETE", "/projects/{name}/nightly-lift", OwnerOnly),
    ("GET", "/projects/{name}/testing-pause", Read),
    ("POST", "/projects/{name}/testing-pause", OwnerOnly),
    (
        "POST",
        "/projects/{name}/testing-pause/suggestion",
        OwnerOnly,
    ),
    ("DELETE", "/projects/{name}/testing-pause", OwnerOnly),
    ("POST", "/projects/{name}/ssh-remote", OwnerOnly),
    (
        "POST",
        "/projects/{name}/extensions/{ext}/approve",
        OwnerOnly,
    ),
    ("GET", "/notices", Read),
    ("POST", "/notices/{project}/{name}/act", OwnerOnly),
    ("GET", "/projects/{name}/editor", Read),
    ("POST", "/projects/{name}/editor/op", LocalOnly),
    ("POST", "/projects/{name}/editor/simulate", OwnerOnly),
    ("POST", "/projects/{name}/editor/apply", LocalOnly),
    ("POST", "/projects/{name}/editor/{what}", OwnerOnly),
    ("POST", "/projects/{name}/reload", OwnerOnly),
    ("POST", "/projects/{name}/ci/setup/start", OwnerOnly),
    ("POST", "/projects/{name}/ci/setup/open", OwnerOnly),
    ("POST", "/projects/{name}/ci/setup/connect", OwnerOnly),
    (
        "POST",
        "/projects/{name}/problems/{key}/diagnose",
        OwnerOnly,
    ),
    ("POST", "/projects/{name}/problems/{key}/answer", OwnerOnly),
    ("POST", "/projects/{name}/register", LocalOnly),
    ("POST", "/projects/{name}/rename", OwnerOnly),
    ("GET", "/onboarding/candidates", Read),
    ("POST", "/onboarding/plan", OwnerOnly),
    ("POST", "/onboarding/apply", LocalOnly),
    ("POST", "/projects/{name}/registration/reload", LocalOnly),
    ("GET", "/projects/{name}/config", Read),
    ("GET", "/projects/{name}/standing-approval", Read),
    ("POST", "/projects/{name}/standing-approval", OwnerOnly),
    ("DELETE", "/projects/{name}/standing-approval", OwnerOnly),
    ("GET", "/projects/{name}/overrides", Read),
    ("POST", "/projects/{name}/overrides", OwnerOnly),
    ("POST", "/projects/{name}/overrides/remove", OwnerOnly),
    ("GET", "/projects/{name}/facts", OwnerOnly),
    ("POST", "/projects/{name}/facts/remove", OwnerOnly),
    ("GET", "/tasks/{id}/logs", Read),
    ("GET", "/tasks/{id}/progress", Read),
    ("GET", "/resources", Read),
    ("GET", "/cpu", Read),
    ("GET", "/cpu/history", Read),
    ("GET", "/disk/history", Read),
    ("GET", "/disk/worktrees", Read),
    ("POST", "/disk/clean", OwnerOnly),
    ("GET", "/views/home", Read),
    ("GET", "/views/task_graph", Read),
    ("GET", "/views/landed", Read),
    ("GET", "/views/projects", Read),
    ("GET", "/views/timeline", Read),
    ("GET", "/targets", Read),
    ("GET", "/health", Read),
    ("GET", "/digest", Read),
    ("GET", "/report", Read),
    ("GET", "/schedules", Read),
    ("POST", "/schedules/run", OwnerOnly),
    ("POST", "/check/explain", AgentOk),
    ("POST", "/check/run", AgentOk),
    ("POST", "/check/poll", AgentOk),
    ("POST", "/narrowing/replay", OwnerOnly),
    ("POST", "/narrowing/poll", OwnerOnly),
    ("GET", "/review", Read),
    ("POST", "/review", OwnerOnly),
    ("POST", "/review/run", OwnerOnly),
    ("GET", "/triage", Read),
    ("POST", "/triage/{id}/review", OwnerOnly),
    ("POST", "/tasks/{id}/skip", OwnerOnly),
    ("POST", "/tasks/{id}/answer", OwnerOnly),
    ("GET", "/tasks/{id}/session", Read),
    ("POST", "/tasks/{id}/session", OwnerOnly),
    ("POST", "/tasks/{id}/owner-session", OwnerOnly),
    ("POST", "/cards/{task}/{option}/steps-session", OwnerOnly),
    ("GET", "/diagnoses/{id}", Read),
    ("POST", "/diagnoses/{id}/chat", OwnerOnly),
    ("GET", "/sessions", Read),
    ("GET", "/sessions/choices", Read),
    ("POST", "/newproject", OwnerOnly),
    ("GET", "/newproject/choices", Read),
    ("GET", "/newproject/{id}", Read),
    ("POST", "/newproject/{id}/create", OwnerOnly),
    ("POST", "/newproject/{id}/assess", OwnerOnly),
    ("POST", "/newproject/{id}/plan/retry", OwnerOnly),
    ("GET", "/newproject/{id}/spec", Read),
    ("POST", "/newproject/{id}/spec/approve", OwnerOnly),
    ("POST", "/newproject/{id}/fallback", OwnerOnly),
    ("GET", "/newproject/{id}/steps", Read),
    ("GET", "/newproject/{id}/tasks", Read),
    ("POST", "/newproject/{id}/tasks/approve", OwnerOnly),
    ("POST", "/newproject/{id}/tasks/{n}", OwnerOnly),
    ("POST", "/newproject/{id}/steps/{n}", OwnerOnly),
    ("POST", "/sessions/review", OwnerOnly),
    ("GET", "/sessions/review/draft", Read),
    ("GET", "/sessions/{id}", Read),
    ("POST", "/sessions/{id}/handoff", OwnerOnly),
    ("POST", "/sessions/{id}/done", OwnerOnly),
    ("POST", "/sessions/{id}/messages", OwnerOnly),
    ("POST", "/sessions/{id}/stop", OwnerOnly),
    ("POST", "/sessions/{id}/end", OwnerOnly),
    ("POST", "/sessions/{id}/settings", OwnerOnly),
    ("POST", "/sessions/{id}/reopen", OwnerOnly),
    ("GET", "/health/pipeline", Read),
    ("POST", "/health/check", OwnerOnly),
    ("GET", "/health/history", Read),
    ("POST", "/batches/{id}/land-now", OwnerOnly),
    ("POST", "/projects/{name}/landing/close-window", OwnerOnly),
    ("POST", "/projects/{name}/landing/lift-post-land", OwnerOnly),
    ("POST", "/batches/{id}/abandon", OwnerOnly),
    ("POST", "/tasks/{id}/{kind}", OwnerOnly),
    ("POST", "/account/hold", OwnerOnly),
    ("POST", "/account/release", OwnerOnly),
    ("GET", "/llm/policy", Read),
    ("POST", "/llm/policy", OwnerOnly),
    ("GET", "/llm/routing", Read),
    ("POST", "/llm/routing", OwnerOnly),
    ("GET", "/providers", Read),
    ("POST", "/providers", OwnerOnly),
    ("GET", "/providers/adapters", Read),
    ("GET", "/providers/live", Read),
    ("DELETE", "/providers/live", OwnerOnly),
    ("POST", "/providers/order", OwnerOnly),
    ("POST", "/providers/mapping/{adapter}", OwnerOnly),
    ("POST", "/providers/reload", OwnerOnly),
    ("DELETE", "/providers/{name}", OwnerOnly),
    ("GET", "/providers/{name}/models", Read),
    ("GET", "/providers/{name}/test", Read),
    ("POST", "/providers/{name}/test", OwnerOnly),
    ("POST", "/providers/{name}/label", OwnerOnly),
    ("POST", "/providers/{name}/pause", OwnerOnly),
    ("POST", "/providers/{name}/resume", OwnerOnly),
    ("POST", "/providers/{name}/server/start", OwnerOnly),
    ("POST", "/providers/{name}/server/stop", OwnerOnly),
    ("GET", "/projects/{name}/ssh-keys", Read),
    ("POST", "/projects/{name}/ssh-key", LocalOnly),
    ("POST", "/pause", OwnerOnly),
    ("POST", "/resume", OwnerOnly),
    ("GET", "/pauses", Read),
    ("GET", "/usage", Read),
    ("GET", "/provider/stats", Read),
    ("GET", "/alerts", Read),
    ("POST", "/alerts/ack", OwnerOnly),
    ("POST", "/alerts/{key}/ack", OwnerOnly),
    ("POST", "/announce/claim", OwnerOnly),
    ("GET", "/notify", Read),
    ("POST", "/notify/test", OwnerOnly),
    ("GET", "/notify/settings", Read),
    ("POST", "/notify/settings", OwnerOnly),
    ("GET", "/remote", Read),
    ("POST", "/remote", OwnerOnly),
    ("GET", "/remote/runs", Read),
    ("GET", "/projects/{name}/settings", Read),
    ("POST", "/projects/{name}/settings", OwnerOnly),
    ("GET", "/metrics", Read),
    ("GET", "/demo", Read),
    ("POST", "/demo/next", OwnerOnly),
    ("GET", "/landing", Read),
    ("GET", "/self", Read),
    ("POST", "/hooks/github", Open),
    ("GET", "/update", Read),
    ("POST", "/update", OwnerOnly),
    ("POST", "/update/ack", OwnerOnly),
    ("GET", "/update/takeovers", Read),
    ("GET", "/update/takeovers/{id}", Read),
    ("POST", "/update/now", OwnerOnly),
    ("POST", "/update/monitor", OwnerOnly),
    ("POST", "/update/monitor/cancel", OwnerOnly),
    ("POST", "/tasks/{id}/refresh", OwnerOnly),
    ("POST", "/tasks/{id}/relink", OwnerOnly),
    ("POST", "/tasks/{id}/unblock", OwnerOnly),
    ("POST", "/tasks/{id}/block", OwnerOnly),
    ("POST", "/tasks/{id}/revive", OwnerOnly),
    ("GET", "/pending-issues", Read),
    ("GET", "/intake", Read),
    ("POST", "/intake/{project}/{number}/{act}", OwnerOnly),
    ("GET", "/proposals", Read),
    ("POST", "/proposals", AgentOk),
    ("POST", "/proposals/poll", OwnerOnly),
    ("GET", "/proposals/held", Read),
    ("POST", "/proposals/held/{id}/drop", OwnerOnly),
    ("GET", "/proposals/{task}", Read),
    ("POST", "/proposals/{task}/{act}", OwnerOnly),
    ("POST", "/projects/{name}/improve", OwnerOnly),
    ("GET", "/debts", Read),
    ("POST", "/debts/{id}/waive", OwnerOnly),
    ("GET", "/batches", Read),
    ("GET", "/batches/{id}", Read),
    ("POST", "/debts/{id}/run", OwnerOnly),
    ("POST", "/push", OwnerOnly),
    ("POST", "/push/target", OwnerOnly),
    ("GET", "/push/{id}", Read),
    ("GET", "/quarantine", Read),
    ("POST", "/quarantine", OwnerOnly),
    ("POST", "/quarantine/remove", OwnerOnly),
    ("POST", "/quarantine/rerun", OwnerOnly),
    ("POST", "/resources/limit", OwnerOnly),
    ("POST", "/resources/gate", OwnerOnly),
    ("POST", "/leases", AgentOk),
    ("GET", "/leases/{id}", Read),
    ("GET", "/stall/waiting", Read),
    ("POST", "/stall/event", AgentOk),
    ("POST", "/leases/{id}/release", AgentOk),
    ("GET", "/agent-resume/{task}", Read),
    ("POST", "/debug/stall", OwnerOnly),
    ("POST", "/debug/store-writes", OwnerOnly),
    ("POST", "/debug/hold-repo-lock", OwnerOnly),
    ("POST", "/debug/wait-repo", OwnerOnly),
    ("GET", "/ws", Read),
];

fn segments_match(pattern: &str, path: &str) -> Option<usize> {
    let (mut p, mut q) = (pattern.split('/'), path.split('/'));
    let mut literal = 0;
    loop {
        match (p.next(), q.next()) {
            (None, None) => return Some(literal),
            (Some(a), Some(b)) => {
                if a.starts_with('{') && a.ends_with('}') {
                    if b.is_empty() {
                        return None;
                    }
                } else if a == b {
                    literal += 1;
                } else {
                    return None;
                }
            }
            _ => return None,
        }
    }
}

/// The row of a request: the matching pattern with the most literal segments (as the router
/// prefers `/tasks/{id}/skip` to `/tasks/{id}/{kind}`). The query string is not part of the path.
pub fn rule_of(method: &str, path: &str) -> Option<Rule> {
    let path = path.split(['?', '#']).next().unwrap_or(path);
    let method = if method.eq_ignore_ascii_case("HEAD") {
        "GET"
    } else {
        method
    };
    ROUTES
        .iter()
        .filter(|(m, _, _)| m.eq_ignore_ascii_case(method))
        .filter_map(|(_, pat, r)| segments_match(pat, path).map(|n| (n, *r)))
        .max_by_key(|(n, _)| *n)
        .map(|(_, r)| r)
}

/// May this kind of principal make this request? Pure: the one place the answer comes from.
pub fn authorize(kind: Kind, method: &str, path: &str) -> Access {
    let Some(rule) = rule_of(method, path) else {
        return Access::Refuse(403, "no access rule for this route".into());
    };
    let ok = match rule {
        Read | Open => true,
        AgentOk => !matches!(kind, Kind::Viewer),
        OwnerOnly => matches!(kind, Kind::OwnerLocal | Kind::OwnerDevice),
        LocalOnly => matches!(kind, Kind::OwnerLocal),
    };
    if ok {
        return Access::Allow;
    }
    let why = match (kind, rule) {
        (Kind::Viewer, _) => "a viewer can look but not change anything",
        (Kind::Agent, _) => "an agent cannot do that; only the owner can",
        (_, LocalOnly) => "that is done on the Mac running masond, not from a device",
        _ => "not allowed for this caller",
    };
    Access::Refuse(403, why.into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairError {
    /// Not eight digits.
    Malformed,
    /// No such code (or one already used).
    Wrong,
    Expired,
    /// This source missed too often; it may try again after the wait.
    Backoff {
        retry_in_ms: u64,
    },
}

impl PairError {
    pub fn message(self) -> &'static str {
        match self {
            PairError::Malformed => "a pairing code is eight digits",
            PairError::Wrong => "that code is not right",
            PairError::Expired => "that code has expired; ask for a new one",
            PairError::Backoff { .. } => {
                "too many wrong codes from this address; wait and try again"
            }
        }
    }
}

#[derive(Clone, Debug)]
struct Pending {
    code: String,
    role: Role,
    issued_ms: u64,
}

#[derive(Clone, Debug, Default)]
struct Misses {
    key: String,
    count: u32,
    /// Misses since the newest code was issued.
    since_issue: u32,
    until_ms: u64,
    last_ms: u64,
}

/// The codes waiting to be used, and the misses each source has made. A miss from one source
/// holds that source off and never touches a code, so a stranger cannot void the owner's code;
/// only a flood past `MAX_MISSES_PER_CODE` in all does.
#[derive(Clone, Debug, Default)]
pub struct Pairing {
    pending: Vec<Pending>,
    sources: Vec<Misses>,
    since_issue: u32,
    flood: Option<Vec<(String, u32)>>,
}

/// The key misses are counted under: an IPv4 address as written, an IPv6 address by its /64
/// (one host owns a whole /64), an IPv4-mapped IPv6 address as the IPv4 it carries.
pub fn source_key(source: &str) -> String {
    match source.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(a)) => a.to_string(),
        Ok(std::net::IpAddr::V6(a)) => match a.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let s = a.segments();
                format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
            }
        },
        Err(_) => source.to_string(),
    }
}

pub fn well_formed(code: &str) -> bool {
    code.len() == CODE_DIGITS && code.bytes().all(|b| b.is_ascii_digit())
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |x, (p, q)| x | (p ^ q)) == 0
}

impl Pairing {
    /// How many codes wait to be used.
    pub fn waiting(&self) -> usize {
        self.pending.len()
    }

    /// Record a new code (made by the caller). Issuing starts the per-code miss total again.
    pub fn issue(&mut self, code: String, role: Role, now_ms: u64) {
        self.pending
            .retain(|p| now_ms.saturating_sub(p.issued_ms) < CODE_TTL_MS);
        self.pending.push(Pending {
            code,
            role,
            issued_ms: now_ms,
        });
        self.since_issue = 0;
        self.flood = None;
        for m in &mut self.sources {
            m.since_issue = 0;
        }
    }

    /// Record a new code as the only one waiting: any earlier code is dropped. A node pairs
    /// through one code at a time, so a session knows which code it is using.
    pub fn issue_only(&mut self, code: String, role: Role, now_ms: u64) {
        self.pending.clear();
        self.issue(code, role, now_ms);
    }

    /// The busiest sources of a flood that voided the codes, until the next code is issued.
    /// The caller shows an alert for it.
    pub fn flood(&self) -> Option<&[(String, u32)]> {
        self.flood.as_deref()
    }

    /// How long `source` must wait, if it is being held off.
    pub fn backoff(&self, source: &str, now_ms: u64) -> Option<u64> {
        let key = source_key(source);
        let m = self.sources.iter().find(|m| m.key == key)?;
        (now_ms < m.until_ms).then(|| m.until_ms - now_ms)
    }

    /// Take the newest waiting code out for a key exchange that proves it without sending it.
    /// The code is spent whether or not the exchange then succeeds: one guess per code. With no
    /// code waiting, or one past its time, the attempt counts as a miss for `source`.
    pub fn take(&mut self, source: &str, now_ms: u64) -> Result<(String, Role), PairError> {
        if let Some(retry_in_ms) = self.backoff(source, now_ms) {
            return Err(PairError::Backoff { retry_in_ms });
        }
        let Some(p) = self.pending.pop() else {
            return Err(self.miss(source, now_ms, PairError::Wrong).unwrap_err());
        };
        if now_ms.saturating_sub(p.issued_ms) >= CODE_TTL_MS {
            return Err(self.miss(source, now_ms, PairError::Expired).unwrap_err());
        }
        Ok((p.code, p.role))
    }

    /// Count a failed confirmation as a miss of `source`.
    pub fn note_miss(&mut self, source: &str, now_ms: u64) {
        let _ = self.miss(source, now_ms, PairError::Wrong);
    }

    /// A key exchange that was never finished counts toward the per-code total only: its
    /// source was not kept.
    pub fn note_stale(&mut self) {
        self.total_miss();
    }

    /// A source got its exchange right: forget its misses.
    pub fn note_success(&mut self, source: &str) {
        let key = source_key(source);
        self.sources.retain(|m| m.key != key);
    }

    /// Try a code from `source`. A right one is used up and clears that source's misses.
    pub fn attempt(&mut self, code: &str, source: &str, now_ms: u64) -> Result<Role, PairError> {
        if let Some(retry_in_ms) = self.backoff(source, now_ms) {
            return Err(PairError::Backoff { retry_in_ms });
        }
        if !well_formed(code) {
            return self.miss(source, now_ms, PairError::Malformed);
        }
        let at = self.pending.iter().position(|p| same(&p.code, code));
        let Some(i) = at else {
            return self.miss(source, now_ms, PairError::Wrong);
        };
        let p = self.pending.remove(i);
        if now_ms.saturating_sub(p.issued_ms) >= CODE_TTL_MS {
            return self.miss(source, now_ms, PairError::Expired);
        }
        self.note_success(source);
        Ok(p.role)
    }

    fn total_miss(&mut self) {
        self.since_issue += 1;
        if self.since_issue == MAX_MISSES_PER_CODE {
            self.pending.clear();
            let mut busiest: Vec<(String, u32)> = self
                .sources
                .iter()
                .filter(|m| m.since_issue > 0)
                .map(|m| (m.key.clone(), m.since_issue))
                .collect();
            busiest.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            busiest.truncate(3);
            self.flood = Some(busiest);
        }
    }

    fn miss(&mut self, source: &str, now_ms: u64, e: PairError) -> Result<Role, PairError> {
        let key = source_key(source);
        let i = match self.sources.iter().position(|m| m.key == key) {
            Some(i) => i,
            None => {
                if self.sources.len() >= MAX_SOURCES {
                    let oldest = (0..self.sources.len())
                        .min_by_key(|&i| self.sources[i].last_ms)
                        .unwrap_or(0);
                    self.sources.swap_remove(oldest);
                }
                self.sources.push(Misses {
                    key,
                    ..Default::default()
                });
                self.sources.len() - 1
            }
        };
        let m = &mut self.sources[i];
        m.count = m.count.saturating_add(1);
        m.since_issue += 1;
        m.last_ms = now_ms;
        if m.count >= FREE_MISSES {
            let doubles = (m.count - FREE_MISSES).min(20);
            let wait = BACKOFF_BASE_MS
                .saturating_mul(1 << doubles)
                .min(BACKOFF_MAX_MS);
            m.until_ms = now_ms.saturating_add(wait);
        }
        self.total_miss();
        Err(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_spends_the_code_and_issue_only_replaces() {
        let mut p = Pairing::default();
        p.issue_only("11111111".into(), Role::Owner, 0);
        p.issue_only("22222222".into(), Role::Owner, 1);
        let (code, _) = p.take("a", 2).unwrap();
        assert_eq!(code, "22222222");
        // Spent: the old code is gone too, and the next take is a miss.
        assert_eq!(p.take("a", 3).unwrap_err(), PairError::Wrong);
        assert_eq!(p.attempt("11111111", "a", 3).unwrap_err(), PairError::Wrong);
    }

    #[test]
    fn take_refuses_an_expired_code() {
        let mut p = Pairing::default();
        p.issue_only("11111111".into(), Role::Owner, 0);
        assert_eq!(p.take("a", CODE_TTL_MS).unwrap_err(), PairError::Expired);
    }

    #[test]
    fn viewer_reads_but_changes_nothing() {
        assert_eq!(decide(Role::Viewer, "GET", "/views/home"), Access::Allow);
        assert!(matches!(
            decide(Role::Viewer, "POST", "/tasks/3/cancel"),
            Access::Refuse(403, _)
        ));
        assert!(matches!(
            decide(Role::Viewer, "GET", "/devices"),
            Access::Refuse(403, _)
        ));
        assert_eq!(
            decide(Role::Owner, "POST", "/tasks/3/cancel"),
            Access::Allow
        );
    }

    #[test]
    fn only_an_owner_decides_a_pair_request() {
        for m in ["GET", "POST"] {
            assert!(matches!(
                decide(Role::Viewer, m, "/pair/requests/3/allow"),
                Access::Refuse(403, _)
            ));
        }
        assert_eq!(
            decide(Role::Owner, "POST", "/pair/requests/3/allow"),
            Access::Allow
        );
    }

    #[test]
    fn a_device_may_set_and_clear_its_own_push_token_whatever_its_role() {
        for role in [Role::Owner, Role::Viewer] {
            assert_eq!(decide(role, "POST", "/devices/self/push"), Access::Allow);
            assert_eq!(decide(role, "DELETE", "/devices/self/push"), Access::Allow);
        }
        // Only that exact route, and only those methods.
        for (m, p) in [
            ("GET", "/devices/self/push"),
            ("PUT", "/devices/self/push"),
            ("POST", "/devices/3/push"),
            ("POST", "/devices/self/push/x"),
            ("POST", "/devices/3/revoke"),
        ] {
            assert!(
                matches!(decide(Role::Viewer, m, p), Access::Refuse(403, _)),
                "{m} {p}"
            );
        }
    }

    #[test]
    fn a_query_does_not_hide_an_owner_route() {
        for p in ["/devices?x", "/devices/?x", "/pair/codes?x", "/devices#f"] {
            assert!(
                matches!(authorize(Kind::Viewer, "GET", p), Access::Refuse(403, _)),
                "{p}"
            );
        }
    }

    #[test]
    fn a_code_works_once() {
        let mut p = Pairing::default();
        p.issue("12345678".into(), Role::Viewer, 0);
        assert_eq!(p.attempt("12345678", "a", 10), Ok(Role::Viewer));
        assert_eq!(p.attempt("12345678", "a", 20), Err(PairError::Wrong));
    }

    #[test]
    fn a_code_expires() {
        let mut p = Pairing::default();
        p.issue("12345678".into(), Role::Owner, 0);
        assert_eq!(
            p.attempt("12345678", "a", CODE_TTL_MS),
            Err(PairError::Expired)
        );
        p.issue("22345678".into(), Role::Owner, 1000);
        assert_eq!(
            p.attempt("22345678", "a", 1000 + CODE_TTL_MS - 1),
            Ok(Role::Owner)
        );
    }

    fn wrong(p: &mut Pairing, src: &str, now: u64) -> Result<Role, PairError> {
        p.attempt("00000000", src, now)
    }

    #[test]
    fn misses_from_one_source_leave_the_code_for_another() {
        let mut p = Pairing::default();
        p.issue("12345678".into(), Role::Owner, 0);
        for i in 0..20 {
            let _ = wrong(&mut p, "10.0.0.1", i * 1_000_000);
        }
        assert_eq!(p.attempt("12345678", "10.0.0.2", 5), Ok(Role::Owner));
    }

    #[test]
    fn a_source_is_backed_off_after_three_misses_and_the_wait_doubles() {
        let mut p = Pairing::default();
        let a = "10.0.0.1";
        for _ in 0..2 {
            assert_eq!(wrong(&mut p, a, 0), Err(PairError::Wrong));
        }
        assert_eq!(wrong(&mut p, a, 0), Err(PairError::Wrong));
        assert_eq!(
            wrong(&mut p, a, 1),
            Err(PairError::Backoff { retry_in_ms: 1_999 })
        );
        // A refused try is not a miss: after the wait the next miss doubles it.
        assert_eq!(wrong(&mut p, a, 2_000), Err(PairError::Wrong));
        assert_eq!(
            wrong(&mut p, a, 2_000),
            Err(PairError::Backoff { retry_in_ms: 4_000 })
        );
        assert_eq!(wrong(&mut p, a, 6_000), Err(PairError::Wrong));
        assert_eq!(p.backoff(a, 6_000), Some(8_000));
        // The wait is capped.
        let mut now = 6_000;
        for _ in 0..30 {
            now += BACKOFF_MAX_MS;
            let _ = wrong(&mut p, a, now);
        }
        assert_eq!(p.backoff(a, now), Some(BACKOFF_MAX_MS));
    }

    #[test]
    fn a_success_clears_the_source() {
        let mut p = Pairing::default();
        p.issue("12345678".into(), Role::Owner, 0);
        let a = "10.0.0.1";
        let _ = wrong(&mut p, a, 0);
        let _ = wrong(&mut p, a, 0);
        assert_eq!(p.attempt("12345678", a, 1), Ok(Role::Owner));
        for _ in 0..2 {
            let _ = wrong(&mut p, a, 2);
        }
        assert_eq!(p.backoff(a, 2), None);
    }

    #[test]
    fn a_flood_past_the_ceiling_voids_the_codes_once() {
        let mut p = Pairing::default();
        p.issue("12345678".into(), Role::Owner, 0);
        for i in 0..MAX_MISSES_PER_CODE - 1 {
            let _ = wrong(&mut p, &format!("10.0.{}.1", i % 50), 0);
        }
        assert!(p.flood().is_none());
        let _ = wrong(&mut p, "10.0.0.1", 0);
        let busiest = p.flood().unwrap().to_vec();
        assert_eq!(busiest[0].0, "10.0.0.1");
        assert!(busiest.len() <= 3);
        assert_eq!(
            p.attempt("12345678", "192.168.9.9", 1),
            Err(PairError::Wrong)
        );
        // A new code starts the total again.
        p.issue("87654321".into(), Role::Owner, 2);
        assert!(p.flood().is_none());
        assert_eq!(p.attempt("87654321", "192.168.9.9", 3), Ok(Role::Owner));
    }

    #[test]
    fn the_source_map_stays_bounded() {
        let mut p = Pairing::default();
        for i in 0..(MAX_SOURCES as u64 + 300) {
            let src = format!("10.{}.{}.1", i / 256, i % 256);
            p.note_miss(&src, i);
        }
        assert_eq!(p.sources.len(), MAX_SOURCES);
        // The oldest were dropped, the newest kept.
        assert!(p
            .sources
            .iter()
            .any(|m| m.last_ms == MAX_SOURCES as u64 + 299));
        assert!(!p.sources.iter().any(|m| m.last_ms == 0));
    }

    #[test]
    fn an_ipv6_64_is_one_source() {
        let mut p = Pairing::default();
        let _ = wrong(&mut p, "fe80::1", 0);
        let _ = wrong(&mut p, "fe80::2:3", 0);
        let _ = wrong(&mut p, "fe80:0:0:0:ffff::9", 0);
        assert!(p.backoff("fe80::dead:beef", 1).is_some());
        assert!(p.backoff("fe80:0:0:1::1", 1).is_none());
        assert_eq!(source_key("::ffff:10.0.0.1"), "10.0.0.1");
    }

    #[test]
    fn malformed_codes_count_as_wrong() {
        let mut p = Pairing::default();
        assert_eq!(p.attempt("12", "a", 0), Err(PairError::Malformed));
        assert_eq!(p.attempt("1234567a", "a", 0), Err(PairError::Malformed));
        assert!(!well_formed("123456789"));
    }

    fn allowed(k: Kind, m: &str, p: &str) -> bool {
        authorize(k, m, p) == Access::Allow
    }

    #[test]
    fn every_principal_kind_against_a_sample_of_rows() {
        use Kind::*;
        // (method, path, owner local, agent, owner device, viewer)
        let rows = [
            ("GET", "/tasks", [true, true, true, true]),
            ("POST", "/tasks", [true, true, true, false]),
            ("POST", "/tasks/7/retry", [true, true, true, false]),
            ("POST", "/tasks/7/approve", [true, false, true, false]),
            ("POST", "/tasks/7/force", [true, false, true, false]),
            ("POST", "/tasks/7/skip", [true, false, true, false]),
            ("POST", "/batches/3/land-now", [true, false, true, false]),
            ("POST", "/batches/3/abandon", [true, false, true, false]),
            ("POST", "/pair/codes", [true, false, false, false]),
            ("POST", "/nodes/add", [true, false, false, false]),
            (
                "POST",
                "/projects/p/editor/apply",
                [true, false, false, false],
            ),
            ("GET", "/devices", [true, false, true, false]),
            ("POST", "/devices/self/push", [true, false, true, false]),
            ("POST", "/hooks/github", [true, true, true, true]),
        ];
        for (m, p, want) in rows {
            for (k, w) in [OwnerLocal, Agent, OwnerDevice, Viewer]
                .into_iter()
                .zip(want)
            {
                assert_eq!(allowed(k, m, p), w, "{k:?} {m} {p}");
            }
        }
    }

    #[test]
    fn the_query_string_is_not_part_of_the_path() {
        assert_eq!(rule_of("GET", "/devices?x"), rule_of("GET", "/devices"));
        assert_eq!(rule_of("GET", "/devices?x"), Some(Rule::OwnerOnly));
        assert!(!allowed(Kind::Viewer, "GET", "/devices?x=1"));
        assert!(allowed(Kind::Viewer, "HEAD", "/tasks?state=open"));
    }

    #[test]
    fn an_unknown_route_is_refused() {
        for k in [
            Kind::OwnerLocal,
            Kind::Agent,
            Kind::OwnerDevice,
            Kind::Viewer,
        ] {
            assert_eq!(
                authorize(k, "GET", "/no/such/route"),
                Access::Refuse(403, "no access rule for this route".into())
            );
        }
        assert!(matches!(
            authorize(Kind::OwnerLocal, "PUT", "/tasks"),
            Access::Refuse(403, _)
        ));
    }

    #[test]
    fn the_most_specific_row_wins() {
        assert_eq!(rule_of("POST", "/tasks/9/retry"), Some(Rule::AgentOk));
        assert_eq!(rule_of("POST", "/tasks/9/force"), Some(Rule::OwnerOnly));
        assert_eq!(
            rule_of("POST", "/projects/p/editor/apply"),
            Some(Rule::LocalOnly)
        );
        assert_eq!(
            rule_of("POST", "/projects/p/editor/undo"),
            Some(Rule::OwnerOnly)
        );
    }

    /// Every `(method, path)` the router serves, read from the assembled router's source.
    fn routes_in_http() -> Vec<(String, String)> {
        macro_rules! sources {
            ($($name:literal),+ $(,)?) => {
                [$(($name, include_str!(concat!("../../daemon/src/http/", $name, ".rs")))),+]
            };
        }

        let modules = sources![
            "admin",
            "intake",
            "landing",
            "newproject",
            "nodes",
            "notifications",
            "operations",
            "pairing",
            "projects",
            "proposals",
            "providers",
            "releases",
            "resources",
            "sessions",
            "status",
            "tasks",
            "update",
        ];
        let router = include_str!("../../daemon/src/http/mod.rs");
        let mut out = Vec::new();
        read_routes(router, &mut out);
        for line in router.lines().map(str::trim) {
            if let Some(merge) = line.strip_prefix(".merge(") {
                let module = merge.strip_suffix("::routes())").expect("resource merge");
                let (_, source) = modules
                    .iter()
                    .find(|(name, _)| *name == module)
                    .unwrap_or_else(|| panic!("missing source for HTTP module {module}"));
                read_routes(source, &mut out);
            }
        }
        out
    }

    fn read_routes(mut rest: &str, out: &mut Vec<(String, String)>) {
        while let Some(i) = rest.find(".route(") {
            rest = &rest[i + ".route(".len()..];
            // The call's text: up to its matching close parenthesis.
            let mut depth = 1;
            let mut end = 0;
            for (n, ch) in rest.char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = n;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let call = &rest[..end];
            let q1 = call.find('"').unwrap();
            let q2 = call[q1 + 1..].find('"').unwrap() + q1 + 1;
            let path = call[q1 + 1..q2].to_string();
            let handlers = &call[q2 + 1..];
            let bytes = handlers.as_bytes();
            for m in [
                "get", "post", "delete", "put", "patch", "head", "options", "trace", "connect",
            ] {
                let needle = format!("{m}(");
                let mut from = 0;
                while let Some(j) = handlers[from..].find(&needle) {
                    let at = from + j;
                    let before = if at == 0 { b' ' } else { bytes[at - 1] };
                    if !(before.is_ascii_alphanumeric() || before == b'_') {
                        out.push((m.to_uppercase(), path.clone()));
                    }
                    from = at + needle.len();
                }
            }
            rest = &rest[end..];
        }
    }

    #[test]
    fn every_route_has_exactly_one_row_and_no_row_is_stale() {
        let routes = routes_in_http();
        assert!(
            routes.len() > 200,
            "the parser found {} routes",
            routes.len()
        );
        for (m, p) in &routes {
            let n = ROUTES
                .iter()
                .filter(|(rm, rp, _)| rm == m && rp == p)
                .count();
            assert_eq!(n, 1, "{m} {p} has {n} rows");
        }
        for (m, p, _) in ROUTES {
            let n = routes.iter().filter(|(rm, rp)| rm == m && rp == p).count();
            assert_eq!(n, 1, "row {m} {p} matches {n} routes (stale row?)");
        }
    }
}
