// SPDX-License-Identifier: GPL-3.0-or-later

//! The one list of agent adapters (task 1630, decision 1614).
//!
//! Everything that used to `match` on the provider (the project file's `provider =`, the
//! `adapter =` of `providers.toml`, the binary key, the network allowlist's default API host,
//! the billing kinds, the constructor, the effort levels, the usage model) reads an
//! [`AdapterDesc`] from [`ADAPTERS`]. To add an adapter: write `crates/adapters/src/<name>.rs`
//! and its stand-in CLI under `crates/adapters/src/bin/`, then add one entry to [`ADAPTERS`]
//! (see `docs/adapters.md`).

use crate::config::{ProjectCfg, Provider};
use crate::providers::{Billing, Tier, Where};
use mason_adapter_api::credit::Signing;
use mason_adapter_api::editcheck::EditCheck;
use mason_adapter_api::AgentAdapter;
use mason_adapters::claude::Dialect;
use mason_adapters::{hosted::HostLaunch, sandbox::SandboxPolicy, skills::Skills};
use std::path::PathBuf;
use std::sync::Arc;

/// What a constructor gets: the project, the account's name and the machine's paths, and the
/// optional layers a daemon session adds (the step host, the sandbox, the egress proxy).
pub struct Build<'a> {
    pub project: &'a ProjectCfg,
    /// The provider account this session bills to.
    pub account: &'a str,
    pub mcp_bin: PathBuf,
    pub state_dir: PathBuf,
    pub config_dir: PathBuf,
    pub host: Option<HostLaunch>,
    pub sandbox: Option<SandboxPolicy>,
    pub egress: Option<Arc<mason_adapters::egress::Proxy>>,
    /// Skills from the base commit (`None`: the adapter's default).
    pub skills: Option<Skills>,
    /// `[agent] user_memory`, for an adapter whose CLI keeps an auto-memory index.
    pub user_memory: bool,
    pub edit_checks: Vec<EditCheck>,
    /// The account's own env file (task 1631); `None`: the adapter's default one.
    pub env_file: Option<PathBuf>,
    /// A credits account: the API key only, never the plan's login (task 1640).
    pub api_key_only: bool,
    /// A local model account's base URL (task 1635): the Claude adapter points at it, gives
    /// a placeholder token and reads no default env file.
    pub local_endpoint: Option<String>,
    /// How a writing session signs its commits (task 4741).
    pub signing: Signing,
    /// A binary to run instead of the project's own key or the bare name: the one another
    /// project uses for the adapter, when this project has none that resolves.
    pub bin: Option<PathBuf>,
}

/// Who names the model in an adapter's commits (task 4741). A new adapter has to say: the
/// field has no default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreditSource {
    /// The CLI adds the line by itself, with this email; `bare` is the name it uses when
    /// it does not know the model.
    Cli {
        email: &'static str,
        bare: &'static str,
    },
    /// The adapter tells the session the line, with the vendor's email.
    Told {
        email: &'static str,
        bare: &'static str,
    },
    /// The adapter serves many vendors' models, so each account says (`co_author`).
    Account,
}

/// One adapter's description.
pub struct AdapterDesc {
    /// The name in `provider =` and `adapter =`, and the CLI looked up on `PATH`.
    pub name: &'static str,
    /// The setting that names the CLI's path (`claude_bin`).
    pub bin_key: &'static str,
    /// The model API host the network allowlist starts with.
    pub default_host: &'static str,
    /// The billing kinds the adapter understands.
    pub billing: &'static [Billing],
    /// Does the adapter load skills (so the daemon reads them from the base commit for it)?
    pub skills: bool,
    /// Which parser reads the CLI's output, its session id included.
    pub dialect: Dialect,
    /// The CLI path the project sets, if it does.
    pub bin: fn(&ProjectCfg) -> Option<PathBuf>,
    /// The efforts the CLI accepts.
    pub effort_levels: fn() -> Vec<String>,
    /// A bare adapter for asking its usage model, which starts no session.
    pub bare: fn() -> Box<dyn AgentAdapter>,
    pub build: fn(&Build) -> Box<dyn AgentAdapter>,
    /// What `mason doctor` says about login for an account on this adapter.
    pub login_note: &'static str,
    /// How capable, how large a context and where, for an account that says nothing.
    pub default_tier: Tier,
    pub default_context: u64,
    pub default_where: Where,
    /// Does the adapter read an env file of environment lines?
    pub env_file: bool,
    /// The environment variable that points the CLI at another endpoint.
    pub endpoint_env: &'static str,
    /// How the owner installs the CLI (task 1647). Shown by the Providers screen; MASON never
    /// runs it.
    pub install: &'static str,
    /// The command the owner runs to log the CLI in. MASON never performs a login.
    pub login: &'static str,
    /// Who names the model in its commits.
    pub credit: CreditSource,
}

fn claude_bin(p: &ProjectCfg) -> Option<PathBuf> {
    p.claude_bin.clone()
}

fn codex_bin(p: &ProjectCfg) -> Option<PathBuf> {
    p.agent().codex_bin
}

fn agy_bin(p: &ProjectCfg) -> Option<PathBuf> {
    p.agent().agy_bin
}

fn build_agy(b: &Build) -> Box<dyn AgentAdapter> {
    use mason_adapters::antigravity::AntigravityAdapter;
    let bin = b
        .bin
        .clone()
        .or_else(|| agy_bin(b.project))
        .unwrap_or_else(|| PathBuf::from("agy"));
    let mut a = AntigravityAdapter::new(bin, b.mcp_bin.clone(), b.state_dir.clone());
    if let Some(h) = b.host.clone() {
        a = a.with_host(h);
    }
    a.sandbox = b.sandbox.clone();
    a.egress = b.egress.clone();
    a.signing = b.signing.clone();
    Box::new(a)
}

fn copilot_bin(p: &ProjectCfg) -> Option<PathBuf> {
    p.agent().copilot_bin
}

fn build_copilot(b: &Build) -> Box<dyn AgentAdapter> {
    use mason_adapters::copilot::CopilotAdapter;
    let bin = b
        .bin
        .clone()
        .or_else(|| copilot_bin(b.project))
        .unwrap_or_else(|| PathBuf::from("copilot"));
    let mut a = CopilotAdapter::new(bin, b.mcp_bin.clone(), b.state_dir.clone());
    if let Some(h) = b.host.clone() {
        a = a.with_host(h);
    }
    a.sandbox = b.sandbox.clone();
    a.egress = b.egress.clone();
    a.signing = b.signing.clone();
    Box::new(a)
}

fn opencode_bin(p: &ProjectCfg) -> Option<PathBuf> {
    p.agent().opencode_bin
}

fn build_claude(b: &Build) -> Box<dyn AgentAdapter> {
    use mason_adapters::claude::ClaudeAdapter;
    let bin = b
        .bin
        .clone()
        .or_else(|| claude_bin(b.project))
        .unwrap_or_else(|| PathBuf::from("claude"));
    let mut a = ClaudeAdapter::new(bin, b.mcp_bin.clone(), b.state_dir.clone());
    if let Some(h) = b.host.clone() {
        a = a.with_host(h);
    }
    a.local_base_url = b.local_endpoint.clone();
    // A local model never reads the owner's default `claude.env` (their Anthropic login).
    a.env_file = match (&b.env_file, &b.local_endpoint) {
        (Some(f), _) => Some(f.clone()),
        (None, Some(_)) => None,
        (None, None) => Some(b.config_dir.join("claude.env")),
    };
    a.api_key_only = b.api_key_only;
    a.sandbox = b.sandbox.clone();
    a.egress = b.egress.clone();
    if let Some(s) = b.skills.clone() {
        a.skills = s;
    }
    a.user_memory = b.user_memory;
    a.edit_checks = b.edit_checks.clone();
    a.signing = b.signing.clone();
    Box::new(a)
}

fn build_codex(b: &Build) -> Box<dyn AgentAdapter> {
    use mason_adapters::codex::CodexAdapter;
    let bin = b
        .bin
        .clone()
        .or_else(|| codex_bin(b.project))
        .unwrap_or_else(|| PathBuf::from("codex"));
    let mut a = CodexAdapter::new(bin, b.mcp_bin.clone(), b.state_dir.clone());
    // The CLI runs with the project's `CODEX_HOME`, so the adapter reads the model list
    // there too: the model it names is the one that runs.
    let home = b.project.agent_env.iter().find(|(k, _)| k == "CODEX_HOME");
    if let Some(home) = home.filter(|(_, v)| !v.is_empty()) {
        let mut env: Vec<(String, String)> = std::env::vars().collect();
        env.retain(|(k, _)| k != "CODEX_HOME");
        env.push(home.clone());
        a.parent_env = Some(env);
    }
    if let Some(h) = b.host.clone() {
        a = a.with_host(h);
    }
    a.sandbox = b.sandbox.clone();
    a.egress = b.egress.clone();
    a.signing = b.signing.clone();
    Box::new(a)
}

fn build_opencode(b: &Build) -> Box<dyn AgentAdapter> {
    use mason_adapters::opencode::OpencodeAdapter;
    let bin = b
        .bin
        .clone()
        .or_else(|| opencode_bin(b.project))
        .unwrap_or_else(|| PathBuf::from("opencode"));
    let mut a = OpencodeAdapter::new(bin, b.mcp_bin.clone(), b.state_dir.clone());
    if let Some(h) = b.host.clone() {
        a = a.with_host(h);
    }
    a.sandbox = b.sandbox.clone();
    a.egress = b.egress.clone();
    a.signing = b.signing.clone();
    Box::new(a)
}

/// Every adapter, the default (`claude`) first. Add a new one here.
pub static ADAPTERS: &[AdapterDesc] = &[
    AdapterDesc {
        name: "claude",
        bin_key: "claude_bin",
        default_host: "api.anthropic.com",
        billing: &[
            Billing::Free,
            Billing::Subscription,
            Billing::Credits,
            Billing::Api,
        ],
        skills: true,
        dialect: Dialect::Claude,
        bin: claude_bin,
        effort_levels: || {
            mason_adapters::claude::EFFORT_LEVELS
                .map(String::from)
                .to_vec()
        },
        bare: || Box::new(mason_adapters::claude::ClaudeAdapter::new("claude", "", "")),
        build: build_claude,
        login_note: "a step that finds the claude CLI logged out stops with \"Not logged in\"",
        default_tier: Tier::Frontier,
        default_context: 200_000,
        default_where: Where::Remote,
        env_file: true,
        endpoint_env: "ANTHROPIC_BASE_URL",
        install: "npm install -g @anthropic-ai/claude-code",
        login: "claude  (then /login)",
        credit: CreditSource::Cli {
            email: "noreply@anthropic.com",
            bare: "Claude Code",
        },
    },
    AdapterDesc {
        name: "codex",
        bin_key: "codex_bin",
        default_host: "api.openai.com",
        billing: &[
            Billing::Free,
            Billing::Subscription,
            Billing::Credits,
            Billing::Api,
        ],
        skills: false,
        dialect: Dialect::Codex,
        bin: codex_bin,
        effort_levels: || {
            mason_adapters::codex::EFFORT_LEVELS
                .map(String::from)
                .to_vec()
        },
        bare: || Box::new(mason_adapters::codex::CodexAdapter::new("codex", "", "")),
        build: build_codex,
        login_note: "a step that finds the codex CLI logged out stops with \"Not logged in\"",
        default_tier: Tier::Strong,
        default_context: 200_000,
        default_where: Where::Remote,
        env_file: false,
        endpoint_env: "OPENAI_BASE_URL",
        install: "npm install -g @openai/codex",
        login: "codex login",
        credit: CreditSource::Told {
            email: mason_adapters::codex::VENDOR_EMAIL,
            bare: "Codex",
        },
    },
    // Google Antigravity CLI on a personal account's free plan. Not checked against the
    // real CLI (docs/stages/s1639.md). The host is the one Gemini CLI used for the same
    // account type, not one recorded from `agy`; the free plan has no overage or credits.
    AdapterDesc {
        name: "agy",
        bin_key: "agy_bin",
        default_host: "cloudcode-pa.googleapis.com",
        billing: &[Billing::Free],
        skills: false,
        dialect: Dialect::Antigravity,
        bin: agy_bin,
        effort_levels: || {
            mason_adapters::antigravity::EFFORT_LEVELS
                .map(String::from)
                .to_vec()
        },
        bare: || {
            Box::new(mason_adapters::antigravity::AntigravityAdapter::new(
                "agy", "", "",
            ))
        },
        build: build_agy,
        login_note: "a step that finds the agy CLI signed out stops with \"Not logged in\"",
        default_tier: Tier::Strong,
        default_context: 1_000_000,
        default_where: Where::Remote,
        env_file: false,
        endpoint_env: "GOOGLE_GEMINI_BASE_URL",
        install: "install the Antigravity CLI (`agy`) from Google",
        login: "agy  (sign in when asked)",
        credit: CreditSource::Account,
    },
    AdapterDesc {
        name: "opencode",
        bin_key: "opencode_bin",
        // The Zen host; an account on another backend (OpenRouter, Groq) lists its own host.
        default_host: "opencode.ai",
        billing: &[Billing::Free, Billing::Credits, Billing::Api],
        skills: false,
        dialect: Dialect::Opencode,
        bin: opencode_bin,
        effort_levels: || {
            mason_adapters::opencode::EFFORT_LEVELS
                .map(String::from)
                .to_vec()
        },
        bare: || {
            Box::new(mason_adapters::opencode::OpencodeAdapter::new(
                "opencode", "", "",
            ))
        },
        build: build_opencode,
        login_note: "a step that finds opencode logged out (`opencode auth login`) stops with \"Not logged in\"",
        default_tier: Tier::Basic,
        default_context: 128_000,
        default_where: Where::Remote,
        env_file: false,
        endpoint_env: "OPENCODE_BASE_URL",
        install: "npm install -g opencode-ai",
        login: "opencode auth login",
        credit: CreditSource::Account,
    },
    // GitHub Copilot CLI on the Copilot Free plan (monthly credit allowance). Not checked
    // against the real CLI (docs/stages/s1659.md). The host is the Copilot API's, never
    // github.com's API: the session has no GitHub access, MASON is the only bridge to it.
    AdapterDesc {
        name: "copilot",
        bin_key: "copilot_bin",
        default_host: "api.githubcopilot.com",
        billing: &[Billing::Free],
        skills: false,
        dialect: Dialect::Copilot,
        bin: copilot_bin,
        effort_levels: || {
            mason_adapters::copilot::EFFORT_LEVELS
                .map(String::from)
                .to_vec()
        },
        bare: || {
            Box::new(mason_adapters::copilot::CopilotAdapter::new(
                "copilot", "", "",
            ))
        },
        build: build_copilot,
        login_note: "a step that finds the Copilot CLI logged out (`copilot login`) stops with \"Not logged in\"",
        default_tier: Tier::Basic,
        default_context: 128_000,
        default_where: Where::Remote,
        env_file: false,
        endpoint_env: "COPILOT_PROVIDER_BASE_URL",
        install: "npm install -g @github/copilot",
        login: "copilot login",
        credit: CreditSource::Account,
    },
];

/// The registered names, in the form an error text lists them: `` `claude`, `codex` or `agy` ``.
pub fn names_text() -> String {
    let v: Vec<String> = ADAPTERS.iter().map(|a| format!("`{}`", a.name)).collect();
    match v.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => v.join(""),
    }
}

pub fn names() -> Vec<&'static str> {
    ADAPTERS.iter().map(|a| a.name).collect()
}

/// The provider a name stands for, or `None`.
pub fn lookup(name: &str) -> Option<Provider> {
    ADAPTERS
        .iter()
        .find(|a| a.name == name)
        .map(|a| Provider::from_registered(a.name))
}

/// Can the adapter resume a session it started? Every registered adapter can; kept as a
/// function so a new adapter entry needs no extra field.
pub fn can_resume(_p: Provider) -> bool {
    true
}

/// Can the adapter run a read-only session? Every registered adapter can.
pub fn can_read_only(_p: Provider) -> bool {
    true
}

/// The description of a provider. A `Provider` is only made from a registered name.
pub fn desc(p: Provider) -> &'static AdapterDesc {
    ADAPTERS
        .iter()
        .find(|a| a.name == p.name())
        .unwrap_or(&ADAPTERS[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_is_complete() {
        for a in ADAPTERS {
            assert!(!a.name.is_empty());
            assert!(!a.default_host.is_empty(), "{} has no network host", a.name);
            assert!(!a.bin_key.is_empty(), "{} has no binary key", a.name);
            assert!(!a.billing.is_empty(), "{} has no billing kind", a.name);
            // An adapter whose CLI has no effort setting (agy, copilot) lists none: any effort an
            // account names for it is refused.
            assert!(
                !(a.effort_levels)().is_empty() || a.name == "agy" || a.name == "copilot",
                "{} has no efforts",
                a.name
            );
            assert!(!a.login_note.is_empty());
            let p = lookup(a.name).unwrap();
            assert_eq!(desc(p).name, a.name);
        }
        let mut n = names();
        n.sort_unstable();
        n.dedup();
        assert_eq!(n.len(), ADAPTERS.len(), "names are unique");
    }

    #[test]
    fn unknown_name_lists_the_registered_ones() {
        assert!(lookup("nope").is_none());
        let t = names_text();
        for a in ADAPTERS {
            assert!(t.contains(&format!("`{}`", a.name)), "{t}");
        }
        let e = crate::providers::parse_providers(
            "[provider.x]\nadapter = \"nope\"\nbilling = \"api\"\n",
        )
        .unwrap_err();
        assert!(e.contains(&names_text()), "{e}");
        let doc: toml_edit::DocumentMut = "provider = \"nope\"\n".parse().unwrap();
        let e = crate::config::parse_agent("p", &doc).unwrap_err();
        assert!(e.contains(&names_text()), "{e}");
    }

    /// A project that sets no provider keys, with a stand-in CLI for every registered adapter
    /// on its PATH and an account for each: every adapter must work for it, so a new entry
    /// without its binary key, host, tier map or account support fails here.
    #[test]
    fn every_registered_adapter_works_for_a_default_project() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        for a in ADAPTERS {
            let f = dir.path().join(a.name);
            std::fs::write(&f, "#!/bin/sh\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let text = format!(
            "path = \"/tmp\"\nbase = \"main\"\ntest = \"true\"\n[agent_env]\nPATH = \"{}\"\n",
            dir.path().display()
        );
        let p = crate::config::parse_project("fx", &text).unwrap();
        let accounts: Vec<crate::providers::Account> = ADAPTERS
            .iter()
            .map(|a| {
                crate::providers::Account::plain(a.name, lookup(a.name).unwrap(), a.billing[0])
            })
            .collect();
        for a in ADAPTERS {
            let prov = lookup(a.name).unwrap();
            assert!(
                (a.bin)(&p).is_none(),
                "{} reads a key the fixture never set",
                a.name
            );
            assert!(
                crate::config::default_network_hosts(prov).contains(&a.default_host.to_string()),
                "{}: the default allowlist lacks its API host",
                a.name
            );
            // The bin key the entry names must be one the project file reads. It goes before
            // `text`, which ends inside the `[agent_env]` table.
            let keyed = crate::config::parse_project(
                "fx",
                &format!("{} = \"/x/{}\"\n{text}", a.bin_key, a.name),
            )
            .unwrap();
            assert_eq!(
                (a.bin)(&keyed),
                Some(PathBuf::from(format!("/x/{}", a.name))),
                "{}: `{}` is not read from the project file",
                a.name,
                a.bin_key
            );
            let pair = crate::agentbin::pair_readiness(&p, prov, &[&p], &accounts, cfg.path());
            assert_eq!(
                pair,
                crate::agentbin::Pair::Ready,
                "{} is not usable: {}",
                a.name,
                pair.text()
            );
        }
    }
}
