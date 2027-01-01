// SPDX-License-Identifier: GPL-3.0-or-later

//! LLM provider accounts (s56): each account names its adapter and how it is
//! billed, which decides what its limits are. Parsing and resolving are pure;
//! only `load` reads the file. Credentials are never here: the adapters keep
//! using the CLIs' own logins.
//!
//! ```toml
//! # <config dir>/providers.toml
//! [provider.work]
//! label = "Claude Max"        # optional; the name the clients show (one line), else `work`
//! adapter = "claude"          # claude | codex
//! billing = "subscription"    # free | subscription | credits | api
//! sessions = 2                # optional; else --max-concurrent
//! warn_at = 0.8               # optional, in (0, 1]
//! critical_at = 0.95          # optional, in [warn_at, 1]: where routing `preferred-normally` starts to shift work
//! overage = "hold"            # optional, allow | hold; subscription only
//!
//! [provider.metered]
//! adapter = "codex"
//! billing = "api"
//! monthly_budget_usd = 200    # api accounts only
//!
//! [provider.prepaid]
//! adapter = "claude"
//! billing = "credits"
//! monthly_credit_usd = 100    # required for credits
//! cycle_day = 15              # optional, 1-28, default 1
//! purchased = true            # optional; the org has purchased credits, so past the amount
//!                             # a session costs extra (fiscal restraint)
//!
//! [provider.local]
//! adapter = "claude"
//! billing = "free"
//! model = "qwen3-coder"       # optional; used unless a step sets a model
//! co_author = "Qwen4-35B-A3B <noreply@qwen.ai>"   # the model its commits are credited to;
//!                             # required for a local model account and for the opencode,
//!                             # copilot and agy adapters (task 4741)
//! endpoint = "http://127.0.0.1:8080"   # optional; the adapter is pointed at it
//! env_file = "local.env"      # optional; must exist; secrets stay in that file
//! priority = 5                # optional; lower first (the proxy)
//! server = "ollama"           # ollama | llamacpp | openai; makes it a local model account
//!                             # (needs endpoint, model, billing = "free"; docs/local-models.md)
//! node = "marmot"             # instead of endpoint: the model server runs on that MASON node
//!                             # ([nodes.marmot.llm] in daemon.toml; docs/local-models.md)
//! tier = "local"              # frontier | strong | basic | local
//! speed_tps = 40              # optional, decode tokens per second
//! context = 128000            # optional, tokens
//! where = "local"             # remote | local
//! ```

use crate::config::Provider;
use mason_adapter_api::credit::Credit;
use std::path::{Path, PathBuf};

pub const DEFAULT_WARN_AT: f64 = 0.8;
/// Where routing `preferred-normally` starts to send new work elsewhere (task 2192).
pub const DEFAULT_CRITICAL_AT: f64 = 0.95;

/// What a Claude subscription account without a credits account is told: Max, Ultra and
/// Team plans include monthly API credits that expire each billing cycle (task 1640).
pub const CREDITS_NOTE: &str = "Claude Max, Ultra and Team plans include monthly API credits \
(Max $100, Ultra $200, Team per seat) that expire every billing cycle; claim them by linking a \
Claude Console organization in claude.ai billing, put that organization's ANTHROPIC_API_KEY in an \
env file, and add `[provider.<name>]` with adapter = \"claude\", billing = \"credits\", \
monthly_credit_usd, cycle_day and env_file to providers.toml. Set a Console workspace spend limit \
equal to the amount so nothing is charged by accident";

/// Does a Claude subscription account lack a Claude credits account beside it?
pub fn credits_unclaimed(accounts: &[Account]) -> bool {
    let claude = |a: &&Account| a.adapter == Provider::Claude;
    accounts
        .iter()
        .filter(claude)
        .any(|a| a.billing == Billing::Subscription)
        && !accounts
            .iter()
            .filter(claude)
            .any(|a| a.billing == Billing::Credits)
}

/// How an account is charged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Billing {
    /// No money; the provider may refuse a session when it is rate limited.
    Free,
    /// A plan with its own limit windows (and maybe extra usage beyond them).
    Subscription,
    /// An API key, billed per token, with no windows.
    Api,
    /// Prepaid credits, a fixed amount a month; the account stops when they are used up.
    Credits,
}

impl Billing {
    pub fn name(self) -> &'static str {
        match self {
            Billing::Free => "free",
            Billing::Subscription => "subscription",
            Billing::Credits => "credits",
            Billing::Api => "api",
        }
    }

    /// Charged per token, so tokens carry a cost and there are no limit windows.
    pub fn metered(self) -> bool {
        matches!(self, Billing::Api | Billing::Credits)
    }
}

/// How capable the owner (or the adapter's default) says an account's model is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Frontier,
    Strong,
    Basic,
    Local,
}

impl Tier {
    pub fn name(self) -> &'static str {
        match self {
            Tier::Frontier => "frontier",
            Tier::Strong => "strong",
            Tier::Basic => "basic",
            Tier::Local => "local",
        }
    }
    pub fn parse(s: &str) -> Option<Tier> {
        [Tier::Frontier, Tier::Strong, Tier::Basic, Tier::Local]
            .into_iter()
            .find(|t| t.name() == s)
    }
}

/// Where the model runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Where {
    Remote,
    Local,
}

impl Where {
    pub fn name(self) -> &'static str {
        match self {
            Where::Remote => "remote",
            Where::Local => "local",
        }
    }
}

/// What kind of server answers at a local account's endpoint; it decides how the daemon asks
/// whether the server is up and the model is there (`localmodel::judge`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerKind {
    Ollama,
    LlamaCpp,
    OpenAi,
    /// `mlx_lm.server`: OpenAI-compatible, asked like `openai`.
    Mlx,
}

impl ServerKind {
    pub fn name(self) -> &'static str {
        match self {
            ServerKind::Ollama => "ollama",
            ServerKind::LlamaCpp => "llamacpp",
            ServerKind::OpenAi => "openai",
            ServerKind::Mlx => "mlx",
        }
    }
    pub fn parse(s: &str) -> Option<ServerKind> {
        [
            ServerKind::Ollama,
            ServerKind::LlamaCpp,
            ServerKind::OpenAi,
            ServerKind::Mlx,
        ]
        .into_iter()
        .find(|k| k.name() == s)
    }
}

/// What to do when the plan's own limit is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overage {
    Allow,
    Hold,
}

impl Overage {
    pub fn name(self) -> &'static str {
        match self {
            Overage::Allow => "allow",
            Overage::Hold => "hold",
        }
    }
}

pub fn adapter_name(p: Provider) -> &'static str {
    p.name()
}

/// The billing kinds an adapter understands.
pub fn billing_kinds(p: Provider) -> &'static [Billing] {
    crate::adapter_registry::desc(p).billing
}

#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub name: String,
    /// `label`: what the clients call the account; `None`: its name (task 2186).
    pub label: Option<String>,
    pub adapter: Provider,
    pub billing: Billing,
    /// None: the daemon's `--max-concurrent`.
    pub sessions: Option<u32>,
    pub warn_at: f64,
    /// `critical_at`: a fraction from `warn_at` up to 1 (task 2192).
    pub critical_at: f64,
    pub monthly_budget_usd: Option<f64>,
    pub overage: Overage,
    /// `credits`: the prepaid amount a month, and the day (1-28) the cycle starts.
    pub monthly_credit_usd: Option<f64>,
    pub cycle_day: Option<u8>,
    /// `credits`: the owner says the organization has purchased credits, so a session past the
    /// prepaid amount costs extra (fiscal restraint, task 1642).
    pub purchased: bool,
    /// Passed as `SessionSpec.model` unless a step sets one.
    pub model: Option<String>,
    /// `co_author`: the model this account's commits are credited to (task 4741).
    pub co_author: Option<Credit>,
    /// A URL the adapter is pointed at (a local model server).
    pub endpoint: Option<String>,
    /// `server`: the account is a local model behind `endpoint` (task 1635).
    pub server: Option<ServerKind>,
    /// `node`: the model server runs on this MASON node (`[nodes.<name>.llm]`, task 1636); the
    /// endpoint, server kind and default model come from there.
    pub node: Option<String>,
    /// `service`: the label of the launchd agent that runs this account's server (task 4779).
    pub service: Option<String>,
    /// A file of environment lines the adapter reads; as written in the file (`load`
    /// makes a relative path absolute against the config directory).
    pub env_file: Option<PathBuf>,
    /// Lower first (the provider proxy).
    pub priority: Option<i64>,
    pub tier: Tier,
    pub speed_tps: Option<f64>,
    pub context: Option<u64>,
    pub location: Where,
    /// The keys among `tier`, `context` and `where` the owner gave none for, so the
    /// adapter's registry default stands; views mark them.
    pub defaulted: Vec<&'static str>,
}

impl Account {
    /// What the clients call the account: its `label`, or its name without one.
    pub fn shown_label(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.name)
    }

    /// What a session on this account passes the adapter besides its name: the env file, and
    /// whether only the API key may log in (a Claude `credits` account, never the plan's login).
    /// The one rule a real step (`jobs.rs`) and `mason provider test` share.
    pub fn session_env(&self) -> (Option<PathBuf>, bool) {
        (
            self.env_file.clone(),
            self.billing == Billing::Credits && self.adapter == crate::config::Provider::Claude,
        )
    }

    /// Why MASON gives this account no session (task 4741): its model's commits need a
    /// line only the owner can name, and the file names none. The text says what to add.
    pub fn uncredited(&self) -> Option<String> {
        let local = self.server.is_some() || self.endpoint.is_some() || self.node.is_some();
        let desc = crate::adapter_registry::desc(self.adapter);
        let needs = local || desc.credit == crate::adapter_registry::CreditSource::Account;
        (needs && self.co_author.is_none()).then(|| {
            format!(
                "account {0:?} names no model for its commits, so it takes no session: add \
                 `co_author = \"Model name <noreply@vendor>\"` under [provider.{0}] in \
                 providers.toml",
                self.name
            )
        })
    }

    /// An account with no optional setting; the description comes from the registry.
    pub fn plain(name: &str, adapter: Provider, billing: Billing) -> Account {
        let d = crate::adapter_registry::desc(adapter);
        Account {
            name: name.into(),
            label: None,
            adapter,
            billing,
            sessions: None,
            warn_at: DEFAULT_WARN_AT,
            critical_at: DEFAULT_CRITICAL_AT,
            monthly_budget_usd: None,
            overage: Overage::Hold,
            monthly_credit_usd: None,
            cycle_day: None,
            purchased: false,
            model: None,
            co_author: None,
            endpoint: None,
            server: None,
            node: None,
            service: None,
            env_file: None,
            priority: None,
            tier: d.default_tier,
            speed_tps: None,
            context: Some(d.default_context),
            location: d.default_where,
            defaulted: vec!["tier", "context", "where"],
        }
    }

    /// A local model account: its endpoint, model and server kind.
    pub fn local_model(&self) -> Option<(&str, &str, ServerKind)> {
        Some((
            self.endpoint.as_deref()?,
            self.model.as_deref()?,
            self.server?,
        ))
    }

    /// A local model account: its model server is here, at an endpoint, or on a MASON node.
    /// Such an account reports no usage windows.
    pub fn is_local_model(&self) -> bool {
        self.server.is_some() || self.node.is_some()
    }

    /// The account runs on a model server hosted on a MASON node.
    pub fn is_node_model(&self) -> bool {
        self.node.is_some()
    }

    pub fn is_default(&self, key: &str) -> bool {
        self.defaulted.contains(&key)
    }

    /// One line of what the account is: `tier frontier (default), 40 tok/s, context 128000, remote`.
    pub fn describe(&self) -> String {
        let mark = |k: &str| if self.is_default(k) { " (default)" } else { "" };
        let mut v = vec![format!("tier {}{}", self.tier.name(), mark("tier"))];
        if let Some(t) = self.speed_tps {
            v.push(format!("speed {t} tok/s"));
        }
        if let Some(c) = self.context {
            v.push(format!("context {c}{}", mark("context")));
        }
        v.push(format!("{}{}", self.location.name(), mark("where")));
        v.join(", ")
    }
}

/// The one account of an installation with no `providers.toml`.
pub fn default_accounts() -> Vec<Account> {
    vec![Account::plain(
        crate::sched::DEFAULT_ACCOUNT,
        Provider::Claude,
        Billing::Subscription,
    )]
}

/// The daemon's accounts. Readers borrow a slice that stays valid for the life of the process:
/// a reload (task 1647) leaks the old list and puts a new one in its place (a few KB per
/// reload), the way the project registry does, so no reader holds a guard.
pub struct Accounts(std::sync::RwLock<&'static [Account]>);

impl Accounts {
    pub fn new(v: Vec<Account>) -> Accounts {
        Accounts(std::sync::RwLock::new(Box::leak(v.into_boxed_slice())))
    }

    /// The accounts now.
    pub fn get(&self) -> &'static [Account] {
        *self.0.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Replace the list (a reload of `providers.toml`).
    pub fn set(&self, v: Vec<Account>) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = Box::leak(v.into_boxed_slice());
    }
}

impl std::ops::Deref for Accounts {
    type Target = [Account];
    fn deref(&self) -> &[Account] {
        self.get()
    }
}

impl<'a> IntoIterator for &'a Accounts {
    type Item = &'a Account;
    type IntoIter = std::slice::Iter<'a, Account>;
    fn into_iter(self) -> Self::IntoIter {
        self.get().iter()
    }
}

fn err(name: &str, what: impl std::fmt::Display) -> String {
    format!("providers.toml: provider.{name}: {what}")
}

pub fn parse_providers(text: &str) -> Result<Vec<Account>, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("providers.toml: {e}"))?;
    let mut out: Vec<Account> = vec![];
    for (key, item) in doc.iter() {
        if key != "provider" {
            return Err(format!(
                "providers.toml: unknown top-level `{key}`; accounts are `[provider.<name>]`"
            ));
        }
        let t = item
            .as_table_like()
            .ok_or("providers.toml: `provider` must hold `[provider.<name>]` tables")?;
        for (name, v) in t.iter() {
            if !crate::config::valid_id(name) {
                return Err(err(
                    name,
                    "the account name must be lowercase letters, digits, - and _",
                ));
            }
            let a = v
                .as_table_like()
                .ok_or_else(|| err(name, "must be a table"))?;
            for (k, _) in a.iter() {
                if !matches!(
                    k,
                    "label"
                        | "adapter"
                        | "billing"
                        | "sessions"
                        | "warn_at"
                        | "critical_at"
                        | "monthly_budget_usd"
                        | "overage"
                        | "monthly_credit_usd"
                        | "cycle_day"
                        | "purchased"
                        | "model"
                        | "co_author"
                        | "endpoint"
                        | "server"
                        | "node"
                        | "service"
                        | "env_file"
                        | "priority"
                        | "tier"
                        | "speed_tps"
                        | "context"
                        | "where"
                ) {
                    return Err(err(
                        name,
                        format!(
                        "unknown key `{k}` (keys: label, adapter, billing, sessions, warn_at, critical_at, monthly_budget_usd, overage, monthly_credit_usd, cycle_day, purchased, model, co_author, endpoint, server, node, service, env_file, priority, tier, speed_tps, context, where; credentials never go in this file)"
                    ),
                    ));
                }
            }
            let text_of = |k: &str| -> Result<Option<String>, String> {
                match a.get(k) {
                    None => Ok(None),
                    Some(v) => v
                        .as_str()
                        .map(|s| Some(s.to_string()))
                        .ok_or_else(|| err(name, format!("`{k}` must be a string"))),
                }
            };
            let num_of = |k: &str| -> Result<Option<f64>, String> {
                match a.get(k) {
                    None => Ok(None),
                    Some(v) => v
                        .as_float()
                        .or_else(|| v.as_integer().map(|i| i as f64))
                        .map(Some)
                        .ok_or_else(|| err(name, format!("`{k}` must be a number"))),
                }
            };
            let label = text_of("label")?;
            if let Some(l) = &label {
                check_label(l).map_err(|w| err(name, w))?;
            }
            let names = crate::adapter_registry::names_text();
            let adapter = match text_of("adapter")?.as_deref() {
                Some(o) => crate::adapter_registry::lookup(o)
                    .ok_or_else(|| err(name, format!("`adapter` is {names}, not {o:?}")))?,
                None => return Err(err(name, format!("`adapter` is required ({names})"))),
            };
            let kinds = billing_kinds(adapter);
            let choices = kinds
                .iter()
                .map(|b| format!("`{}`", b.name()))
                .collect::<Vec<_>>()
                .join(" or ");
            let billing = match text_of("billing")? {
                None => {
                    return Err(err(
                        name,
                        format!("`billing` is required: {choices} for adapter {}", adapter_name(adapter)),
                    ))
                }
                Some(b) => *kinds.iter().find(|k| k.name() == b).ok_or_else(|| {
                    err(
                        name,
                        format!(
                            "`billing` {b:?} is not understood by the {} adapter; it knows {choices}",
                            adapter_name(adapter)
                        ),
                    )
                })?,
            };
            let sessions = match a.get("sessions") {
                None => None,
                Some(v) => Some(
                    v.as_integer()
                        .filter(|n| (1..=10_000).contains(n))
                        .ok_or_else(|| err(name, "`sessions` must be a whole number, 1 or more"))?
                        as u32,
                ),
            };
            let warn_at = num_of("warn_at")?.unwrap_or(DEFAULT_WARN_AT);
            if !(warn_at > 0.0 && warn_at <= 1.0) {
                return Err(err(
                    name,
                    format!("`warn_at` is a fraction above 0 and up to 1, not {warn_at}"),
                ));
            }
            let critical_at = num_of("critical_at")?.unwrap_or(DEFAULT_CRITICAL_AT.max(warn_at));
            if !(critical_at >= warn_at && critical_at <= 1.0) {
                return Err(err(
                    name,
                    format!(
                        "`critical_at` is a fraction from `warn_at` ({warn_at}) up to 1, not {critical_at}"
                    ),
                ));
            }
            let monthly_budget_usd = num_of("monthly_budget_usd")?;
            if let Some(b) = monthly_budget_usd {
                if billing != Billing::Api {
                    return Err(err(
                        name,
                        "`monthly_budget_usd` applies to `api` accounts only; a subscription has plan limits instead",
                    ));
                }
                if !(b > 0.0 && b.is_finite()) {
                    return Err(err(name, "`monthly_budget_usd` must be more than 0"));
                }
            }
            let overage = match text_of("overage")?.as_deref() {
                None => Overage::Hold,
                Some(_) if billing != Billing::Subscription => {
                    return Err(err(
                        name,
                        "`overage` applies to `subscription` accounts only; other kinds have no plan limit to go past",
                    ));
                }
                Some("hold") => Overage::Hold,
                Some("allow") => Overage::Allow,
                Some(o) => {
                    return Err(err(
                        name,
                        format!("`overage` is `allow` or `hold`, not {o:?}"),
                    ))
                }
            };
            let monthly_credit_usd = num_of("monthly_credit_usd")?;
            match (billing, monthly_credit_usd) {
                (Billing::Credits, None) => {
                    return Err(err(
                        name,
                        "`monthly_credit_usd` is required for `credits` accounts (the prepaid amount a month)",
                    ))
                }
                (Billing::Credits, Some(c)) if !(c > 0.0 && c.is_finite()) => {
                    return Err(err(name, "`monthly_credit_usd` must be more than 0"))
                }
                (Billing::Credits, _) => {}
                (_, Some(_)) => {
                    return Err(err(
                        name,
                        "`monthly_credit_usd` applies to `credits` accounts only",
                    ))
                }
                _ => {}
            }
            let purchased = match a.get("purchased") {
                None => false,
                Some(v) => {
                    let b = v
                        .as_bool()
                        .ok_or_else(|| err(name, "`purchased` is true or false"))?;
                    if b && billing != Billing::Credits {
                        return Err(err(name, "`purchased` applies to `credits` accounts only"));
                    }
                    b
                }
            };
            let cycle_day = match a.get("cycle_day") {
                None => None,
                Some(_) if billing != Billing::Credits => {
                    return Err(err(name, "`cycle_day` applies to `credits` accounts only"))
                }
                Some(v) => Some(
                    v.as_integer()
                        .filter(|n| (1..=28).contains(n))
                        .ok_or_else(|| err(name, "`cycle_day` must be a whole number, 1 to 28"))?
                        as u8,
                ),
            }
            .or((billing == Billing::Credits).then_some(1));
            let model = text_of("model")?;
            if model.as_deref().is_some_and(|m| m.trim().is_empty()) {
                return Err(err(name, "`model` must not be empty"));
            }
            let co_author = text_of("co_author")?
                .map(|v| Credit::parse(&v).map_err(|w| err(name, format!("`co_author`: {w}"))))
                .transpose()?;
            let endpoint = text_of("endpoint")?;
            if let Some(e) = &endpoint {
                check_endpoint(e).map_err(|w| err(name, w))?;
            }
            let server = match text_of("server")?.as_deref() {
                None => None,
                Some(k) => Some(ServerKind::parse(k).ok_or_else(|| {
                    err(
                        name,
                        format!("`server` is `ollama`, `llamacpp` or `openai`, not {k:?}"),
                    )
                })?),
            };
            let node = text_of("node")?;
            if let Some(n) = &node {
                if n.trim().is_empty() {
                    return Err(err(name, "`node` must not be empty"));
                }
                if adapter != Provider::Claude {
                    return Err(err(
                        name,
                        "`node` is for `claude` accounts (a local model behind the Claude adapter)",
                    ));
                }
                if billing != Billing::Free {
                    return Err(err(
                        name,
                        "a node-hosted model account (`node`) must be `billing = \"free\"`",
                    ));
                }
                if endpoint.is_some() {
                    return Err(err(
                        name,
                        "`node` and `endpoint` are two ways to say where the model is; use one",
                    ));
                }
            }
            if server.is_some() {
                if adapter != Provider::Claude {
                    return Err(err(name, "`server` is for `claude` accounts (a local model behind the Claude adapter)"));
                }
                if billing != Billing::Free {
                    return Err(err(
                        name,
                        "a local model account (`server`) must be `billing = \"free\"`",
                    ));
                }
                match endpoint.as_deref() {
                    None if node.is_some() => {}
                    None => {
                        return Err(err(
                            name,
                            "`server` needs `endpoint`, e.g. \"http://127.0.0.1:11434\"",
                        ))
                    }
                    Some(e) if !e.starts_with("http://") => {
                        return Err(err(
                            name,
                            "a local model account's `endpoint` is a plain http:// URL",
                        ))
                    }
                    Some(_) => {}
                }
                if model.is_none() && node.is_none() {
                    return Err(err(
                        name,
                        "`server` needs `model`, the model name the server knows",
                    ));
                }
            }
            let service = text_of("service")?;
            if let Some(s) = &service {
                // What launchd says this process runs as, when it started it.
                let own = std::env::var("XPC_SERVICE_NAME").ok();
                crate::localservice::check_service(
                    s,
                    endpoint.as_deref(),
                    server.is_some(),
                    cfg!(target_os = "macos"),
                    own.as_deref(),
                )
                .map_err(|w| err(name, w))?;
            }
            let desc = crate::adapter_registry::desc(adapter);
            let env_file = text_of("env_file")?;
            if let Some(f) = &env_file {
                if f.trim().is_empty() {
                    return Err(err(name, "`env_file` must not be empty"));
                }
                if !desc.env_file {
                    return Err(err(
                        name,
                        format!(
                            "the {} adapter does not read an env file; drop `env_file`",
                            adapter_name(adapter)
                        ),
                    ));
                }
            }
            let priority = match a.get("priority") {
                None => None,
                Some(v) => Some(
                    v.as_integer()
                        .ok_or_else(|| err(name, "`priority` must be a whole number"))?,
                ),
            };
            let mut defaulted = vec![];
            let tier = match text_of("tier")?.as_deref() {
                None => {
                    defaulted.push("tier");
                    if server.is_some() || node.is_some() {
                        Tier::Local
                    } else {
                        desc.default_tier
                    }
                }
                Some(t) => Tier::parse(t).ok_or_else(|| {
                    err(
                        name,
                        format!("`tier` is `frontier`, `strong`, `basic` or `local`, not {t:?}"),
                    )
                })?,
            };
            let speed_tps = num_of("speed_tps")?;
            if speed_tps.is_some_and(|t| !(t > 0.0 && t.is_finite())) {
                return Err(err(name, "`speed_tps` must be more than 0"));
            }
            let context = match a.get("context") {
                None => {
                    defaulted.push("context");
                    Some(desc.default_context)
                }
                Some(v) => Some(v.as_integer().filter(|n| *n > 0).ok_or_else(|| {
                    err(
                        name,
                        "`context` must be a whole number of tokens, 1 or more",
                    )
                })? as u64),
            };
            let location = match text_of("where")?.as_deref() {
                None => {
                    defaulted.push("where");
                    if tier == Tier::Local {
                        Where::Local
                    } else {
                        desc.default_where
                    }
                }
                Some("remote") => Where::Remote,
                Some("local") => Where::Local,
                Some(w) => {
                    return Err(err(
                        name,
                        format!("`where` is `remote` or `local`, not {w:?}"),
                    ))
                }
            };
            // One session at a time on a local model, unless the owner says more.
            let sessions = sessions.or((server.is_some() || node.is_some()).then_some(1));
            out.push(Account {
                name: name.to_string(),
                label,
                adapter,
                billing,
                sessions,
                warn_at,
                critical_at,
                monthly_budget_usd,
                overage,
                monthly_credit_usd,
                cycle_day,
                purchased,
                model,
                co_author,
                endpoint,
                server,
                node,
                service,
                env_file: env_file.map(PathBuf::from),
                priority,
                tier,
                speed_tps,
                context,
                location,
                defaulted,
            });
        }
    }
    if out.is_empty() {
        return Err("providers.toml: no accounts; add `[provider.<name>]` or delete the file for the default `claude` account".into());
    }
    Ok(out)
}

/// A label is one line of text, not empty, at most 60 characters.
fn check_label(l: &str) -> Result<(), String> {
    if l.trim().is_empty() {
        return Err("`label` must not be empty".into());
    }
    if l.contains(['\n', '\r']) || l.chars().any(char::is_control) {
        return Err("`label` is one line of text".into());
    }
    if l.chars().count() > 60 {
        return Err("`label` is at most 60 characters".into());
    }
    Ok(())
}

/// An endpoint is an http(s) URL with a host and no login in it.
fn check_endpoint(e: &str) -> Result<(), String> {
    let rest = e
        .strip_prefix("http://")
        .or_else(|| e.strip_prefix("https://"))
        .ok_or_else(|| format!("`endpoint` must be an http:// or https:// URL, not {e:?}"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || e.contains(char::is_whitespace) {
        return Err(format!("`endpoint` {e:?} has no host"));
    }
    if authority.contains('@') {
        return Err("`endpoint` must not hold a login; credentials go in the env_file".into());
    }
    Ok(())
}

/// Make each `env_file` absolute (a relative one is under the config directory) and
/// require that it exists.
pub fn resolve_files(accounts: &mut [Account], config_dir: &Path) -> Result<(), String> {
    for a in accounts {
        if let Some(f) = &a.env_file {
            let full = if f.is_absolute() {
                f.clone()
            } else {
                config_dir.join(f)
            };
            if !full.is_file() {
                return Err(err(
                    &a.name,
                    format!("`env_file` {} does not exist", full.display()),
                ));
            }
            a.env_file = Some(full);
        }
    }
    Ok(())
}

/// The accounts of the config directory, in file order; the default one if
/// there is no file.
pub fn load(config_dir: &Path) -> Result<Vec<Account>, String> {
    match std::fs::read_to_string(config_dir.join("providers.toml")) {
        Ok(t) => {
            let mut v = parse_providers(&t)?;
            resolve_files(&mut v, config_dir)?;
            Ok(v)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(default_accounts()),
        Err(e) => Err(format!("providers.toml: {e}")),
    }
}

// ---- editing providers.toml (task 1647) ----
//
// Every edit works on the text with `toml_edit`, so the owner's comments and layout stay, and the
// result is checked by `parse_providers` (the parser the daemon reads the file with) before it
// is written.

/// The keys `add` takes besides `name`, in the order they are written.
const ADD_KEYS: &[&str] = &[
    "label",
    "adapter",
    "billing",
    "sessions",
    "warn_at",
    "critical_at",
    "overage",
    "monthly_budget_usd",
    "monthly_credit_usd",
    "cycle_day",
    "purchased",
    "model",
    "co_author",
    "endpoint",
    "server",
    "node",
    "service",
    "env_file",
    "priority",
    "tier",
    "speed_tps",
    "context",
    "where",
];

fn doc_of(text: &str) -> Result<toml_edit::DocumentMut, String> {
    text.parse().map_err(|e| format!("providers.toml: {e}"))
}

/// The file's text, or the default account written out when there is no file (adding to an
/// installation with none must keep the account it had).
pub fn text_or_default(config_dir: &Path) -> Result<String, String> {
    match std::fs::read_to_string(config_dir.join("providers.toml")) {
        Ok(t) => Ok(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(format!(
            "[provider.{}]\nadapter = \"claude\"\nbilling = \"subscription\"\n",
            crate::sched::DEFAULT_ACCOUNT
        )),
        Err(e) => Err(format!("providers.toml: {e}")),
    }
}

/// Parse `text` as `load` would, `env_file`s checked against `config_dir`.
pub fn check_text(text: &str, config_dir: &Path) -> Result<Vec<Account>, String> {
    let mut v = parse_providers(text)?;
    resolve_files(&mut v, config_dir)?;
    Ok(v)
}

/// `names` become priorities 1, 2, ... in that order. Every account must be named exactly once.
pub fn order_text(text: &str, names: &[String]) -> Result<String, String> {
    let have = parse_providers(text)?;
    let mut want: Vec<&str> = names.iter().map(String::as_str).collect();
    want.sort_unstable();
    let mut all: Vec<&str> = have.iter().map(|a| a.name.as_str()).collect();
    all.sort_unstable();
    if want != all {
        return Err(format!(
            "the order must name every account once; the accounts are: {}",
            all.join(", ")
        ));
    }
    let mut doc = doc_of(text)?;
    let table = doc["provider"]
        .as_table_like_mut()
        .ok_or("providers.toml: `provider` must hold `[provider.<name>]` tables")?;
    for (i, n) in names.iter().enumerate() {
        let a = table
            .get_mut(n)
            .and_then(|a| a.as_table_like_mut())
            .ok_or_else(|| err(n, "must be a table"))?;
        let mut v = toml_edit::Value::from(i as i64 + 1);
        // A comment on the line stays.
        if let Some(old) = a.get("priority").and_then(|o| o.as_value()) {
            *v.decor_mut() = old.decor().clone();
        }
        a.insert("priority", toml_edit::Item::Value(v));
    }
    Ok(doc.to_string())
}

/// Add `[provider.<name>]` with the settings in `fields` (a JSON object of the keys of
/// `providers.toml`).
pub fn add_text(
    text: &str,
    name: &str,
    fields: &serde_json::Map<String, serde_json::Value>,
) -> Result<String, String> {
    use serde_json::Value as J;
    if !crate::config::valid_id(name) {
        return Err(err(
            name,
            "the account name must be lowercase letters, digits, - and _",
        ));
    }
    let mut doc = doc_of(text)?;
    if doc.get("provider").is_none() {
        let mut t = toml_edit::Table::new();
        t.set_implicit(true);
        doc.insert("provider", toml_edit::Item::Table(t));
    }
    let table = doc["provider"]
        .as_table_like_mut()
        .ok_or("providers.toml: `provider` must hold `[provider.<name>]` tables")?;
    if table.contains_key(name) {
        return Err(err(name, "there is an account of that name already"));
    }
    for k in fields.keys() {
        if !ADD_KEYS.contains(&k.as_str()) {
            return Err(err(
                name,
                format!(
                    "unknown key `{k}` (keys: {}; credentials never go in this file)",
                    ADD_KEYS.join(", ")
                ),
            ));
        }
    }
    let mut t = toml_edit::Table::new();
    for k in ADD_KEYS {
        let Some(v) = fields.get(*k) else { continue };
        let val = match v {
            J::String(s) => toml_edit::Value::from(s.as_str()),
            J::Bool(b) => toml_edit::Value::from(*b),
            J::Number(n) => match n.as_i64() {
                Some(i) => toml_edit::Value::from(i),
                None => toml_edit::Value::from(n.as_f64().unwrap_or(0.0)),
            },
            J::Null => continue,
            _ => {
                return Err(err(
                    name,
                    format!("`{k}` must be a string, number or boolean"),
                ))
            }
        };
        t.insert(k, toml_edit::Item::Value(val));
    }
    let mut item = toml_edit::Item::Table(t);
    if let Some(t) = item.as_table_mut() {
        t.decor_mut().set_prefix("\n");
    }
    table.insert(name, item);
    Ok(doc.to_string())
}

/// Set `label` of `[provider.<name>]`; an empty `label` removes the key. Same rule as an add.
pub fn label_text(text: &str, name: &str, label: &str) -> Result<String, String> {
    let have = parse_providers(text)?;
    if !have.iter().any(|a| a.name == name) {
        let names = have
            .iter()
            .map(|a| a.name.clone())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("no account {name:?}; the accounts are: {names}"));
    }
    if !label.is_empty() {
        check_label(label).map_err(|e| err(name, e))?;
    }
    let mut doc = doc_of(text)?;
    let a = doc["provider"]
        .as_table_like_mut()
        .and_then(|t| t.get_mut(name))
        .and_then(|a| a.as_table_like_mut())
        .ok_or_else(|| err(name, "must be a table"))?;
    if label.is_empty() {
        a.remove("label");
    } else {
        let mut v = toml_edit::Value::from(label);
        if let Some(old) = a.get("label").and_then(|o| o.as_value()) {
            *v.decor_mut() = old.decor().clone();
        }
        a.insert("label", toml_edit::Item::Value(v));
    }
    Ok(doc.to_string())
}

/// Take `[provider.<name>]` out.
pub fn remove_text(text: &str, name: &str) -> Result<String, String> {
    let mut doc = doc_of(text)?;
    let table = doc["provider"]
        .as_table_like_mut()
        .ok_or("providers.toml: `provider` must hold `[provider.<name>]` tables")?;
    if table.remove(name).is_none() {
        let have = parse_providers(text)?
            .iter()
            .map(|a| a.name.clone())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("no account {name:?}; the accounts are: {have}"));
    }
    Ok(doc.to_string())
}

/// Which account a project uses: the one it names, else the first account
/// whose adapter is the project's provider.
pub fn resolve_account(
    accounts: &[Account],
    provider: Provider,
    explicit: Option<&str>,
) -> Result<String, String> {
    match explicit {
        Some(n) => {
            if accounts.iter().any(|a| a.name == n) {
                Ok(n.to_string())
            } else {
                let have = accounts
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                Err(format!(
                    "`account` {n:?} is not in providers.toml (accounts: {have})"
                ))
            }
        }
        None => accounts
            .iter()
            .find(|a| a.adapter == provider)
            .map(|a| a.name.clone())
            .ok_or_else(|| {
                format!(
                    "provider = {:?} but no account uses the {} adapter: add `[provider.<name>]` with adapter = {:?} to providers.toml, or name an `account`",
                    adapter_name(provider),
                    adapter_name(provider),
                    adapter_name(provider)
                )
            }),
    }
}

fn adapter_has_account(accounts: &[Account], agent: &crate::config::AgentCfg, p: Provider) -> bool {
    accounts
        .iter()
        .any(|a| a.adapter == p && (agent.accounts.is_empty() || agent.accounts.contains(&a.name)))
}

/// The adapters of the project's default set that no account serves, so the project skips them
/// (task 3150). Empty for an explicit `agents` list, where such an adapter is an error. The
/// preferred adapter is never skipped: it needs an account.
pub fn skipped_adapters(accounts: &[Account], agent: &crate::config::AgentCfg) -> Vec<Provider> {
    if agent.agents_explicit {
        return vec![];
    }
    agent
        .adapters()
        .into_iter()
        .skip(1)
        .filter(|p| agent.account.is_some() || !adapter_has_account(accounts, agent, *p))
        .collect()
}

/// The account a project starts from, and a check of its `accounts` list (task 1641): the
/// pin when `account` is given (it must be in the list, if there is one), else the first of
/// the list whose adapter is the project's provider, else as [`resolve_account`]. The proxy
/// may pick another account of the list per task; this one is the fallback everything that
/// has no task in hand uses.
pub fn resolve_project_account(
    accounts: &[Account],
    agent: &crate::config::AgentCfg,
) -> Result<String, String> {
    for n in &agent.accounts {
        if !accounts.iter().any(|a| &a.name == n) {
            return Err(format!(
                "`accounts` names {n:?}, which is not in providers.toml"
            ));
        }
    }
    check_second_attempt(accounts, agent)?;
    // Each adapter after the preferred one (task 2195) needs an account to run on, and a pin
    // would keep the proxy from ever using it.
    let listed = agent.adapters();
    for p in &listed[1..] {
        if !agent.agents_explicit {
            // The default set: an adapter with no account is skipped (task 3150), and a pin
            // simply keeps the project on its one account.
            continue;
        }
        if agent.account.is_some() {
            return Err(format!(
                "`agents` lists {} but `account` pins the project to one account; drop `account` (use `accounts` to narrow the choice)",
                adapter_name(*p)
            ));
        }
        let has = adapter_has_account(accounts, agent, *p);
        if !has {
            return Err(format!(
                "`agents` lists {0} but no account{1} uses the {0} adapter: add `[provider.<name>]` with adapter = {2:?} to providers.toml",
                adapter_name(*p),
                if agent.accounts.is_empty() { "" } else { " of `accounts`" },
                adapter_name(*p)
            ));
        }
    }
    if let Some(p) = &agent.account {
        if !agent.accounts.is_empty() && !agent.accounts.contains(p) {
            return Err(format!(
                "`account` {p:?} is pinned but is not in `accounts`; drop one of the two"
            ));
        }
        return resolve_account(accounts, agent.provider, Some(p));
    }
    if agent.accounts.is_empty() {
        return resolve_account(accounts, agent.provider, None);
    }
    agent
        .accounts
        .iter()
        .find(|n| {
            accounts
                .iter()
                .any(|a| &a.name == *n && a.adapter == agent.provider)
        })
        .cloned()
        .ok_or_else(|| {
            format!(
                "no account of `accounts` uses the {} adapter of provider = {:?}",
                adapter_name(agent.provider),
                adapter_name(agent.provider)
            )
        })
}

/// The `attempt_b_*` keys of a project file (task 3796) against the accounts: an account that
/// exists and that the project allows, and a model and an effort its adapter takes. With no
/// account they are checked against the project's preferred adapter.
fn check_second_attempt(
    accounts: &[Account],
    agent: &crate::config::AgentCfg,
) -> Result<(), String> {
    let mut adapter = agent.provider;
    if let Some(name) = &agent.attempt_b_account {
        let Some(account) = accounts.iter().find(|a| &a.name == name) else {
            let have: Vec<&str> = accounts.iter().map(|a| a.name.as_str()).collect();
            return Err(format!(
                "`attempt_b_account` {name:?} is not in providers.toml (accounts: {})",
                have.join(", ")
            ));
        };
        adapter = account.adapter;
        let on = adapter_name(adapter);
        if agent.agents_deny.contains(&adapter) {
            return Err(format!(
                "`attempt_b_account` {name:?} runs on {on}, which `agents_deny` lists"
            ));
        }
        if agent.agents_explicit && !agent.agents.contains(&adapter) {
            return Err(format!(
                "`attempt_b_account` {name:?} runs on {on}, which `agents` does not list"
            ));
        }
        if !agent.accounts.is_empty() && !agent.accounts.contains(name) {
            return Err(format!("`attempt_b_account` {name:?} is not in `accounts`"));
        }
        let key = format!("{on}-without-guard-hook");
        let guarded = (crate::adapter_registry::desc(adapter).bare)()
            .capabilities()
            .guard_hook;
        if adapter != agent.provider && !guarded && !agent.agents_ack.contains(&key) {
            return Err(format!(
                "`attempt_b_account` {name:?} runs on {on}, whose steps run without MASON's command guard hook (only the {on} sandbox guards them); add `agents_ack = [\"{key}\"]` to accept that for this project"
            ));
        }
    }
    if let Some(effort) = &agent.attempt_b_effort {
        let efforts = crate::tiermap::effort_levels(adapter);
        if !efforts.iter().any(|x| x == effort) {
            return Err(mason_definition::tiers::bad_effort(
                "`attempt_b_effort`",
                effort,
                &efforts,
            ));
        }
    }
    if let Some(model) = &agent.attempt_b_model {
        if let Some(owner) = mason_adapter_api::foreign_model(adapter.name(), model) {
            let whose = if agent.attempt_b_account.is_some() {
                "the account's"
            } else {
                "the project's"
            };
            return Err(format!(
                "`attempt_b_model` is {model:?}, a {owner} model, but {whose} provider is {}",
                adapter.name()
            ));
        }
    }
    Ok(())
}

/// An account whose sessions are set in providers.toml must not also be in
/// resources.toml `[llm]`: two answers to one question.
pub fn check_llm_conflict(
    accounts: &[Account],
    llm: &std::collections::BTreeMap<String, u32>,
) -> Result<(), String> {
    for a in accounts {
        if a.sessions.is_some() && llm.contains_key(&a.name) {
            return Err(format!(
                "account {0:?} sets sessions in providers.toml and in resources.toml [llm]; keep one",
                a.name
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_account_without_co_author_loads_but_is_unusable() {
        for body in [
            "adapter=\"claude\"\nbilling=\"free\"\nserver=\"ollama\"\nendpoint=\"http://h:1\"\nmodel=\"m\"\n",
            "adapter=\"claude\"\nbilling=\"free\"\nendpoint=\"http://h:1\"\n",
            "adapter=\"claude\"\nbilling=\"free\"\nnode=\"marmot\"\n",
            "adapter=\"opencode\"\nbilling=\"free\"\n",
            "adapter=\"copilot\"\nbilling=\"free\"\n",
            "adapter=\"agy\"\nbilling=\"free\"\n",
        ] {
            let why = one(body).unwrap().uncredited().expect(body);
            assert!(why.contains("co_author = \"Model name <noreply@vendor>\""), "{why}");
            assert!(why.contains("[provider.a]"), "{why}");
            let named = one(&format!("{body}co_author=\"Qwen4 <noreply@qwen.ai>\"\n")).unwrap();
            assert_eq!(named.uncredited(), None, "{body}");
            assert_eq!(named.co_author.unwrap().name(), "Qwen4");
        }
    }

    #[test]
    fn an_ordinary_claude_or_codex_account_needs_no_co_author() {
        for body in [
            "adapter=\"claude\"\nbilling=\"subscription\"\n",
            "adapter=\"codex\"\nbilling=\"api\"\n",
        ] {
            assert_eq!(one(body).unwrap().uncredited(), None);
        }
    }

    #[test]
    fn a_malformed_co_author_is_an_error() {
        for bad in ["Qwen4", "Qwen4 <>", "<a@b>", "a\\nb <a@b>", "a>b <a@b>"] {
            let e = one(&format!(
                "adapter=\"claude\"\nbilling=\"api\"\nco_author=\"{bad}\"\n"
            ))
            .unwrap_err();
            assert!(e.contains("`co_author`"), "{bad}: {e}");
        }
    }

    fn one(body: &str) -> Result<Account, String> {
        parse_providers(&format!("[provider.a]\n{body}")).map(|v| v[0].clone())
    }

    #[test]
    fn each_billing_kind_of_each_adapter_parses_with_defaults() {
        for ad in ["claude", "codex"] {
            for b in ["free", "subscription", "api"] {
                let a = one(&format!("adapter=\"{ad}\"\nbilling=\"{b}\"\n")).unwrap();
                assert_eq!(adapter_name(a.adapter), ad);
                assert_eq!(a.billing.name(), b);
                assert_eq!(
                    (a.warn_at, a.overage, a.sessions),
                    (0.8, Overage::Hold, None)
                );
            }
        }
    }

    #[test]
    fn unknown_adapter_and_billing_are_refused_with_the_choices() {
        let e = one("adapter=\"gemini\"\nbilling=\"api\"\n").unwrap_err();
        assert!(e.contains(&crate::adapter_registry::names_text()), "{e}");
        let e = one("adapter=\"claude\"\nbilling=\"paid\"\n").unwrap_err();
        assert!(
            e.contains("`subscription`") && e.contains("`credits`") && e.contains("provider.a"),
            "{e}"
        );
        assert!(one("adapter=\"claude\"\n").unwrap_err().contains("billing"));
    }

    #[test]
    fn owner_settings_are_validated() {
        let ok = one(
            "adapter=\"codex\"\nbilling=\"api\"\nsessions=3\nwarn_at=0.5\nmonthly_budget_usd=120\n",
        )
        .unwrap();
        assert_eq!(
            (ok.sessions, ok.warn_at, ok.monthly_budget_usd, ok.overage),
            (Some(3), 0.5, Some(120.0), Overage::Hold)
        );
        let ok = one("adapter=\"codex\"\nbilling=\"subscription\"\noverage=\"allow\"\n").unwrap();
        assert_eq!(ok.overage, Overage::Allow);
        let base = "adapter=\"claude\"\nbilling=\"subscription\"\n";
        for bad in [
            "warn_at=0\n",
            "warn_at=1.5\n",
            "warn_at=-1\n",
            "warn_at=\"x\"\n",
        ] {
            assert!(
                one(&format!("{base}{bad}"))
                    .unwrap_err()
                    .contains("warn_at"),
                "{bad}"
            );
        }
        assert!(one(&format!("{base}warn_at=1\n")).is_ok());
        // Task 2192: `critical_at` defaults to 0.95 and may not be below `warn_at`.
        assert_eq!(one(base).unwrap().critical_at, 0.95);
        assert_eq!(one(&format!("{base}warn_at=1\n")).unwrap().critical_at, 1.0);
        assert_eq!(
            one(&format!("{base}critical_at=0.9\n"))
                .unwrap()
                .critical_at,
            0.9
        );
        for bad in [
            "critical_at=0.7\n",
            "critical_at=1.5\n",
            "warn_at=0.9\ncritical_at=0.85\n",
        ] {
            assert!(
                one(&format!("{base}{bad}"))
                    .unwrap_err()
                    .contains("critical_at"),
                "{bad}"
            );
        }
        let e = one(&format!("{base}monthly_budget_usd=5\n")).unwrap_err();
        assert!(e.contains("api"), "{e}");
        assert!(one("adapter=\"claude\"\nbilling=\"api\"\nmonthly_budget_usd=0\n").is_err());
        assert!(one(&format!("{base}overage=\"maybe\"\n"))
            .unwrap_err()
            .contains("`allow` or `hold`"));
        assert!(one(&format!("{base}sessions=0\n")).is_err());
        assert!(one(&format!("{base}api_key=\"sk\"\n"))
            .unwrap_err()
            .contains("credentials"));
    }

    #[test]
    fn accounts_keep_file_order_and_names_are_checked() {
        let v = parse_providers("[provider.zeta]\nadapter=\"codex\"\nbilling=\"api\"\n[provider.alpha]\nadapter=\"claude\"\nbilling=\"subscription\"\n").unwrap();
        assert_eq!(v[0].name, "zeta");
        assert!(parse_providers("[provider.Bad]\nadapter=\"claude\"\nbilling=\"api\"\n").is_err());
        assert!(parse_providers("").is_err());
    }

    #[test]
    fn resolution_follows_the_project() {
        let v = parse_providers("[provider.c1]\nadapter=\"claude\"\nbilling=\"api\"\n[provider.x1]\nadapter=\"codex\"\nbilling=\"subscription\"\n[provider.x2]\nadapter=\"codex\"\nbilling=\"api\"\n").unwrap();
        assert_eq!(resolve_account(&v, Provider::Codex, None).unwrap(), "x1");
        assert_eq!(resolve_account(&v, Provider::Claude, None).unwrap(), "c1");
        assert_eq!(
            resolve_account(&v, Provider::Claude, Some("x2")).unwrap(),
            "x2"
        );
        let e = resolve_account(&v, Provider::Claude, Some("nope")).unwrap_err();
        assert!(e.contains("\"nope\"") && e.contains("c1, x1, x2"), "{e}");
        let e = resolve_account(&default_accounts(), Provider::Codex, None).unwrap_err();
        assert!(
            e.contains("adapter = \"codex\"") && e.contains("providers.toml"),
            "{e}"
        );
    }

    #[test]
    fn default_account_is_claude_subscription() {
        let d = default_accounts();
        assert_eq!(
            (d.len(), d[0].name.as_str(), d[0].billing),
            (1, "claude", Billing::Subscription)
        );
    }

    #[test]
    fn sessions_in_both_files_is_refused() {
        let v = parse_providers("[provider.a]\nadapter=\"claude\"\nbilling=\"api\"\nsessions=2\n[provider.b]\nadapter=\"claude\"\nbilling=\"api\"\n").unwrap();
        let mut llm = std::collections::BTreeMap::new();
        llm.insert("b".to_string(), 3);
        assert!(check_llm_conflict(&v, &llm).is_ok());
        llm.insert("a".to_string(), 1);
        assert!(check_llm_conflict(&v, &llm).unwrap_err().contains("\"a\""));
    }

    #[test]
    fn overage_is_refused_outside_subscription() {
        for b in ["free", "api"] {
            let e = one(&format!(
                "adapter=\"claude\"\nbilling=\"{b}\"\noverage=\"hold\"\n"
            ))
            .unwrap_err();
            assert!(e.contains("overage") && e.contains("subscription"), "{e}");
        }
        let e = one(
            "adapter=\"claude\"\nbilling=\"credits\"\nmonthly_credit_usd=5\noverage=\"allow\"\n",
        )
        .unwrap_err();
        assert!(e.contains("overage"), "{e}");
    }

    #[test]
    fn credits_need_a_monthly_amount_and_a_cycle_day_in_range() {
        let e = one("adapter=\"claude\"\nbilling=\"credits\"\n").unwrap_err();
        assert!(
            e.contains("monthly_credit_usd") && e.contains("required"),
            "{e}"
        );
        let a = one("adapter=\"claude\"\nbilling=\"credits\"\nmonthly_credit_usd=100\n").unwrap();
        assert_eq!((a.monthly_credit_usd, a.cycle_day), (Some(100.0), Some(1)));
        let a =
            one("adapter=\"claude\"\nbilling=\"credits\"\nmonthly_credit_usd=100\ncycle_day=28\n")
                .unwrap();
        assert_eq!(a.cycle_day, Some(28));
        for bad in ["cycle_day=0", "cycle_day=29", "cycle_day=\"x\""] {
            let e = one(&format!(
                "adapter=\"claude\"\nbilling=\"credits\"\nmonthly_credit_usd=1\n{bad}\n"
            ))
            .unwrap_err();
            assert!(e.contains("cycle_day"), "{bad}: {e}");
        }
        assert!(one("adapter=\"claude\"\nbilling=\"credits\"\nmonthly_credit_usd=0\n").is_err());
        // Neither belongs to another kind.
        assert!(one("adapter=\"claude\"\nbilling=\"api\"\nmonthly_credit_usd=5\n").is_err());
        assert!(one("adapter=\"claude\"\nbilling=\"api\"\ncycle_day=3\n").is_err());
        // monthly_budget_usd stays api only.
        assert!(one(
            "adapter=\"claude\"\nbilling=\"credits\"\nmonthly_credit_usd=5\nmonthly_budget_usd=5\n"
        )
        .is_err());
    }

    #[test]
    fn every_new_key_parses() {
        let a = one(
            "adapter=\"claude\"\nbilling=\"free\"\nmodel=\"qwen\"\nendpoint=\"http://127.0.0.1:8080/v1\"\nenv_file=\"x.env\"\npriority=-2\ntier=\"local\"\nspeed_tps=42.5\ncontext=128000\nwhere=\"local\"\n",
        )
        .unwrap();
        assert_eq!(a.model.as_deref(), Some("qwen"));
        assert_eq!(a.endpoint.as_deref(), Some("http://127.0.0.1:8080/v1"));
        assert_eq!(a.env_file, Some(PathBuf::from("x.env")));
        assert_eq!(
            (a.priority, a.tier, a.speed_tps, a.context, a.location),
            (
                Some(-2),
                Tier::Local,
                Some(42.5),
                Some(128000),
                Where::Local
            )
        );
        assert!(a.defaulted.is_empty(), "{:?}", a.defaulted);
        for t in ["frontier", "strong", "basic", "local"] {
            assert_eq!(
                one(&format!(
                    "adapter=\"claude\"\nbilling=\"free\"\ntier=\"{t}\"\n"
                ))
                .unwrap()
                .tier
                .name(),
                t
            );
        }
        for bad in [
            "tier=\"huge\"",
            "where=\"moon\"",
            "speed_tps=0",
            "context=0",
            "priority=1.5",
            "model=\"\"",
            "endpoint=\"ftp://x\"",
            "endpoint=\"http://u:p@host\"",
            "endpoint=\"http://\"",
        ] {
            assert!(
                one(&format!("adapter=\"claude\"\nbilling=\"free\"\n{bad}\n")).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_registry_fills_what_the_owner_left_out_and_says_so() {
        let a = one("adapter=\"claude\"\nbilling=\"subscription\"\n").unwrap();
        let d = crate::adapter_registry::desc(Provider::Claude);
        assert_eq!(
            (a.tier, a.context, a.location),
            (d.default_tier, Some(d.default_context), d.default_where)
        );
        assert_eq!(a.defaulted, vec!["tier", "context", "where"]);
        assert!(a.describe().contains("(default)"), "{}", a.describe());
        let a = one("adapter=\"claude\"\nbilling=\"subscription\"\ntier=\"basic\"\n").unwrap();
        assert!(!a.is_default("tier") && a.is_default("context"));
        // A local tier means the model runs here, unless said otherwise.
        let a = one("adapter=\"claude\"\nbilling=\"free\"\ntier=\"local\"\n").unwrap();
        assert_eq!(a.location, Where::Local);
    }

    #[test]
    fn env_file_must_exist_at_load() {
        let dir = std::env::temp_dir().join(format!("mason-prov-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("providers.toml"),
            "[provider.a]\nadapter=\"claude\"\nbilling=\"free\"\nenv_file=\"a.env\"\n",
        )
        .unwrap();
        let e = load(&dir).unwrap_err();
        assert!(e.contains("a.env") && e.contains("does not exist"), "{e}");
        std::fs::write(dir.join("a.env"), "ANTHROPIC_API_KEY=x\n").unwrap();
        let v = load(&dir).unwrap();
        assert_eq!(v[0].env_file, Some(dir.join("a.env")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_adapter_without_env_file_support_refuses_the_key() {
        let e = one("adapter=\"codex\"\nbilling=\"free\"\nenv_file=\"x\"\n").unwrap_err();
        assert!(e.contains("env file"), "{e}");
    }

    #[test]
    fn a_project_account_is_the_pin_else_the_first_of_its_list() {
        let v = vec![
            Account::plain("a", Provider::Claude, Billing::Subscription),
            Account::plain("b", Provider::Claude, Billing::Subscription),
            Account::plain("x", Provider::Codex, Billing::Subscription),
        ];
        let agent = |accounts: &[&str], account: Option<&str>| crate::config::AgentCfg {
            accounts: accounts.iter().map(|s| s.to_string()).collect(),
            account: account.map(String::from),
            ..Default::default()
        };
        assert_eq!(resolve_project_account(&v, &agent(&[], None)).unwrap(), "a");
        assert_eq!(
            resolve_project_account(&v, &agent(&["b", "a"], None)).unwrap(),
            "b"
        );
        assert_eq!(
            resolve_project_account(&v, &agent(&[], Some("b"))).unwrap(),
            "b"
        );
        assert!(resolve_project_account(&v, &agent(&["a"], Some("b"))).is_err());
        assert!(resolve_project_account(&v, &agent(&["nope"], None)).is_err());
        assert!(resolve_project_account(&v, &agent(&["x"], None)).is_err());
    }

    #[test]
    fn adapter_without_account_is_skipped_by_default() {
        let v = vec![Account::plain("a", Provider::Claude, Billing::Subscription)];
        let agent = crate::config::AgentCfg {
            agents: vec![Provider::Claude, Provider::Codex],
            ..Default::default()
        };
        assert_eq!(resolve_project_account(&v, &agent).unwrap(), "a");
        assert_eq!(skipped_adapters(&v, &agent), vec![Provider::Codex]);
        // A later account makes it available with no project edit.
        let mut v2 = v.clone();
        v2.push(Account::plain("x", Provider::Codex, Billing::Subscription));
        assert!(resolve_project_account(&v2, &agent).is_ok());
        assert!(skipped_adapters(&v2, &agent).is_empty());
        // A pin does not turn the default set into an error.
        let pinned = crate::config::AgentCfg {
            account: Some("a".into()),
            ..agent
        };
        assert_eq!(resolve_project_account(&v, &pinned).unwrap(), "a");
    }

    #[test]
    fn explicit_agents_entry_without_account_still_errors() {
        let v = vec![Account::plain("a", Provider::Claude, Billing::Subscription)];
        let agent = crate::config::AgentCfg {
            agents: vec![Provider::Claude, Provider::Codex],
            agents_explicit: true,
            ..Default::default()
        };
        let e = resolve_project_account(&v, &agent).unwrap_err();
        assert!(e.contains("codex") && e.contains("no account"), "{e}");
        assert!(skipped_adapters(&v, &agent).is_empty());
    }

    #[test]
    fn a_local_model_account_has_its_defaults_and_its_rules() {
        let a = one(
            "adapter=\"claude\"\nbilling=\"free\"\nserver=\"ollama\"\nendpoint=\"http://127.0.0.1:11434\"\nmodel=\"qwen3-coder:30b\"\n",
        )
        .unwrap();
        assert_eq!(a.server, Some(ServerKind::Ollama));
        assert_eq!(
            (a.sessions, a.tier, a.location),
            (Some(1), Tier::Local, Where::Local)
        );
        assert!(a.local_model().is_some());
        let two = one(
            "adapter=\"claude\"\nbilling=\"free\"\nserver=\"llamacpp\"\nendpoint=\"http://h:1\"\nmodel=\"m\"\nsessions=2\n",
        )
        .unwrap();
        assert_eq!(two.sessions, Some(2));
        let head = "adapter=\"claude\"\n";
        for bad in [
            "billing=\"subscription\"\nserver=\"ollama\"\nendpoint=\"http://h:1\"\nmodel=\"m\"",
            "billing=\"free\"\nserver=\"ollama\"\nmodel=\"m\"",
            "billing=\"free\"\nserver=\"ollama\"\nendpoint=\"http://h:1\"",
            "billing=\"free\"\nserver=\"ollama\"\nendpoint=\"https://h:1\"\nmodel=\"m\"",
            "billing=\"free\"\nserver=\"vllm\"\nendpoint=\"http://h:1\"\nmodel=\"m\"",
        ] {
            assert!(one(&format!("{head}{bad}\n")).is_err(), "{bad}");
        }
        assert!(one(
            "adapter=\"codex\"\nbilling=\"free\"\nserver=\"ollama\"\nendpoint=\"http://h:1\"\nmodel=\"m\"\n"
        )
        .is_err());
    }

    #[test]
    fn an_account_may_name_a_node_instead_of_an_endpoint() {
        let a = one("adapter=\"claude\"\nbilling=\"free\"\nnode=\"marmot\"\n").unwrap();
        assert_eq!(a.node.as_deref(), Some("marmot"));
        assert!(a.is_node_model() && a.local_model().is_none());
        assert_eq!(
            (a.sessions, a.tier, a.location),
            (Some(1), Tier::Local, Where::Local)
        );
        // It may still say which server and model on the node.
        let b =
            one("adapter=\"claude\"\nbilling=\"free\"\nnode=\"m\"\nserver=\"mlx\"\nmodel=\"x\"\n")
                .unwrap();
        assert_eq!(
            (b.server, b.model.as_deref()),
            (Some(ServerKind::Mlx), Some("x"))
        );
        for bad in [
            "adapter=\"claude\"\nbilling=\"free\"\nnode=\"m\"\nendpoint=\"http://h:1\"",
            "adapter=\"claude\"\nbilling=\"subscription\"\nnode=\"m\"",
            "adapter=\"codex\"\nbilling=\"free\"\nnode=\"m\"",
            "adapter=\"claude\"\nbilling=\"free\"\nnode=\"\"",
            "adapter=\"claude\"\nbilling=\"free\"\nnode=3",
        ] {
            assert!(one(&format!("{bad}\n")).is_err(), "{bad}");
        }
    }

    const TWO: &str = "# mine\n[provider.a]\nadapter = \"claude\"\nbilling = \"free\"\npriority = 5 # old\n\n# spare\n[provider.b]\nadapter = \"codex\"\nbilling = \"api\"\n";

    #[test]
    fn order_text_keeps_comments_and_needs_every_account() {
        let t = order_text(TWO, &["b".into(), "a".into()]).unwrap();
        assert!(t.contains("# mine") && t.contains("# spare"), "{t}");
        assert!(t.contains("priority = 2 # old"), "{t}");
        let v = parse_providers(&t).unwrap();
        assert_eq!(v.iter().find(|a| a.name == "b").unwrap().priority, Some(1));
        assert!(order_text(TWO, &["a".into()]).is_err());
        assert!(order_text(TWO, &["a".into(), "a".into()]).is_err());
    }

    #[test]
    fn add_text_validates_with_the_parser_and_keeps_the_rest() {
        let f = |v: serde_json::Value| v.as_object().unwrap().clone();
        let t = add_text(
            TWO,
            "c",
            &f(serde_json::json!({"adapter": "claude", "billing": "free", "sessions": 2})),
        )
        .unwrap();
        assert!(t.contains("# mine") && t.contains("# spare"), "{t}");
        let v = parse_providers(&t).unwrap();
        assert_eq!(v.iter().find(|a| a.name == "c").unwrap().sessions, Some(2));
        assert!(add_text(TWO, "a", &f(serde_json::json!({})))
            .unwrap_err()
            .contains("already"));
        assert!(add_text(TWO, "Bad Name", &f(serde_json::json!({}))).is_err());
        assert!(add_text(TWO, "d", &f(serde_json::json!({"password": "x"})))
            .unwrap_err()
            .contains("unknown key"));
        // The text is well formed, so the parser's own refusal is what the owner reads.
        let t = add_text(
            TWO,
            "e",
            &f(serde_json::json!({"adapter": "claude", "billing": "credits"})),
        )
        .unwrap();
        assert!(parse_providers(&t)
            .unwrap_err()
            .contains("monthly_credit_usd"));
    }

    #[test]
    fn label_parses_round_trips_through_add_and_defaults_to_the_name() {
        let f = |v: serde_json::Value| v.as_object().unwrap().clone();
        let t = add_text(
            TWO,
            "c",
            &f(serde_json::json!({"label": "Claude API", "adapter": "claude", "billing": "api"})),
        )
        .unwrap();
        assert!(t.contains("label = \"Claude API\""), "{t}");
        let v = parse_providers(&t).unwrap();
        let c = v.iter().find(|a| a.name == "c").unwrap();
        assert_eq!(c.label.as_deref(), Some("Claude API"));
        assert_eq!(c.shown_label(), "Claude API");
        let a = v.iter().find(|a| a.name == "a").unwrap();
        assert_eq!((a.label.as_deref(), a.shown_label()), (None, "a"));
        for bad in ["\"\"", "\"  \"", "\"two\\nlines\"", "3"] {
            let e = parse_providers(&format!(
                "[provider.x]\nadapter = \"claude\"\nbilling = \"free\"\nlabel = {bad}\n"
            ))
            .unwrap_err();
            assert!(e.contains("label"), "{bad}: {e}");
        }
        let long = "x".repeat(61);
        assert!(parse_providers(&format!(
            "[provider.x]\nadapter = \"claude\"\nbilling = \"free\"\nlabel = \"{long}\"\n"
        ))
        .is_err());
    }

    #[test]
    fn label_text_sets_and_clears_label() {
        let t = label_text(TWO, "a", "Work").unwrap();
        let v = parse_providers(&t).unwrap();
        assert_eq!(
            v.iter().find(|x| x.name == "a").unwrap().shown_label(),
            "Work"
        );
        assert_eq!(v.iter().find(|x| x.name == "b").unwrap().shown_label(), "b");
        let t2 = label_text(&t, "a", "Home").unwrap();
        assert_eq!(t2.matches("label").count(), 1, "{t2}");
        let t3 = label_text(&t2, "a", "").unwrap();
        assert!(!t3.contains("label"), "{t3}");
        assert_eq!(parse_providers(&t3).unwrap()[0].shown_label(), "a");
        assert!(label_text(TWO, "zz", "x")
            .unwrap_err()
            .contains("no account"));
    }

    #[test]
    fn label_text_refuses_empty_and_multiline() {
        assert!(label_text(TWO, "a", "one\ntwo").is_err());
        assert!(label_text(TWO, "a", "   ").is_err());
        assert!(label_text(TWO, "a", &"x".repeat(61)).is_err());
        assert!(label_text(TWO, "a", &"x".repeat(60)).is_ok());
    }

    #[test]
    fn remove_text_takes_one_account_out() {
        let t = remove_text(TWO, "b").unwrap();
        assert!(!t.contains("[provider.b]") && t.contains("# mine"), "{t}");
        assert!(remove_text(TWO, "zz").unwrap_err().contains("no account"));
        let one = remove_text(TWO, "a").unwrap();
        assert!(parse_providers(&remove_text(&one, "b").unwrap()).is_err());
    }

    #[test]
    fn a_reloaded_accounts_list_shows_at_once() {
        let a = Accounts::new(default_accounts());
        let first: &[Account] = a.get();
        assert_eq!(a.len(), 1);
        a.set(parse_providers(TWO).unwrap());
        assert_eq!(a.len(), 2);
        assert_eq!(first.len(), 1, "a borrow taken before stays valid");
    }
}
