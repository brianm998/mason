// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason provider test <account>`: one real explore session on a provider account, through the
//! real MCP bridge, in a scratch repository (task 1633). Owner-run; no step or suite calls it.

use mason_adapters::claude::Dialect;
use mason_adapters::smoke;
use mason_daemon::{adapter_registry, config, providers};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const COMMANDS: &str = "  mason provider bench <account> [--bin PATH] [--deadline SECS] [--prompt-tokens N] [--server-only]\n\
\x20     measure a model account: decode speed, time to first token at a 30K-token prompt, and a\n\
\x20     fixed set of explore and develop tasks on a scratch repository (contract submissions\n\
\x20     accepted, checks passed). Records `speed_tps` and a history that `mason doctor` shows.\n\
\x20 mason provider test <account> [--keep] [--record DIR] [--bin PATH] [--model M]\n\
\x20                             [--deadline SECS] [--env K=V]...\n\
\x20     one real explore session on the account in a scratch repository: CLI, login, MCP, events,\n\
\x20     submit_plan, tokens and usage. Exit 0 only if the plan was accepted. --record DIR writes the\n\
\x20     scrubbed raw stream to DIR/<adapter>/real_*.jsonl (use crates/adapters/fixtures)\n\
\x20 mason provider test --all\n\
\x20     the project x provider matrix: binary, account, egress host and tier files for every\n\
\x20     project and registered adapter, no session started. Exit 1 if any pair is failing";

pub(crate) fn opt(rest: &mut Vec<String>, name: &str) -> Result<Option<String>, String> {
    let Some(i) = rest.iter().position(|a| a == name) else {
        return Ok(None);
    };
    rest.remove(i);
    if i < rest.len() {
        Ok(Some(rest.remove(i)))
    } else {
        Err(format!("{name} needs a value"))
    }
}

pub(crate) fn flag(rest: &mut Vec<String>, name: &str) -> bool {
    rest.iter()
        .position(|a| a == name)
        .map(|i| rest.remove(i))
        .is_some()
}

pub fn run(mut rest: Vec<String>, config_dir: &Path, data_dir: &Path) -> i32 {
    if rest.first().map(String::as_str) == Some("bench") {
        rest.remove(0);
        return match crate::provider_bench::go(&mut rest, config_dir, data_dir) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("error: {e}\n\n{COMMANDS}");
                1
            }
        };
    }
    if rest.first().map(String::as_str) != Some("test") {
        eprintln!("error: provider what? test, bench, list, adapters, order, add, remove, reload, pause or resume\n\n{COMMANDS}");
        return 1;
    }
    rest.remove(0);
    match go(&mut rest, config_dir, data_dir) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}\n\n{COMMANDS}");
            1
        }
    }
}

/// The distinct efforts the provider's tier mapping (built in, overlaid by its provider file)
/// can send, in the order they are first used.
pub(crate) fn configured_efforts(
    p: mason_daemon::config::Provider,
    config_dir: &Path,
) -> Vec<String> {
    let eff = mason_daemon::tiermap::effective(config_dir, p, "");
    let mut out: Vec<String> = vec![];
    for (_, _, e, _) in eff.mapping.rows() {
        if let Some(x) = &e.effort {
            if !out.contains(x) {
                out.push(x.clone());
            }
        }
    }
    out
}

/// The adapter of `acct` for a session run by hand: `cli` is the agent's binary, `place` where
/// a model account's server is.
pub(crate) fn build(
    acct: &providers::Account,
    cli: &Path,
    place: Option<&mason_daemon::localmodel::Place>,
    config_dir: &Path,
    data_dir: &Path,
) -> Result<Box<dyn mason_adapter_api::AgentAdapter>, String> {
    let desc = adapter_registry::desc(acct.adapter);
    // As a real step passes them: a credits account's key, never the plan's login.
    let (env_file, api_key_only) = acct.session_env();
    let mcp = std::env::current_exe()
        .map(|e| e.with_file_name("mason-mcp"))
        .unwrap_or_else(|_| PathBuf::from("mason-mcp"));
    // A project made only to carry the CLI path into the adapter's constructor.
    let text = format!(
        "path = \"/tmp\"\nbase = \"main\"\ntest = \"true\"\nprovider = \"{}\"\n{} = \"{}\"\n",
        desc.name,
        desc.bin_key,
        cli.display()
    );
    let mut project = config::parse_project("provider-test", &text)?;
    project.config_dir = config_dir.to_path_buf();
    Ok((desc.build)(&adapter_registry::Build {
        project: &project,
        account: &acct.name,
        mcp_bin: mcp,
        state_dir: data_dir.join("provider-test"),
        config_dir: config_dir.to_path_buf(),
        host: None,
        sandbox: None,
        egress: None,
        skills: None,
        user_memory: false,
        edit_checks: vec![],
        env_file,
        api_key_only,
        local_endpoint: place.map(|p| mason_daemon::localmodel::base_url(&p.endpoint)),
        signing: acct.co_author.clone().map_or_else(Default::default, |c| {
            mason_adapter_api::credit::Signing::As(c)
        }),
        bin: None,
    }))
}

/// Where a model account's server is. For an account with `node`, the node's address comes from
/// the running daemon (`GET /nodes`) and the rest from `[nodes.<name>.llm]` in `daemon.toml`.
pub fn place(
    acct: &providers::Account,
    config_dir: &Path,
    data_dir: &Path,
) -> Option<Result<mason_daemon::localmodel::Place, String>> {
    let nodes = config::load_nodes(config_dir);
    let host = acct.node.as_deref().and_then(|n| {
        let v = crate::client::find(data_dir)
            .ok()?
            .call("GET", "/nodes", None)
            .ok()?;
        v["nodes"]
            .as_array()?
            .iter()
            .find(|r| r["name"].as_str() == Some(n) && r["paired"] == true)
            .and_then(|r| r["host"].as_str().map(String::from))
    });
    let nodes = match (&acct.node, nodes) {
        (Some(_), Err(e)) => return Some(Err(e)),
        (_, n) => n.unwrap_or_default(),
    };
    let llm = acct.node.as_deref().and_then(|n| nodes.llm.get(n));
    mason_daemon::localmodel::place_of(acct, host.as_deref(), llm)
}

/// The CLI to run and where it came from.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Cli {
    pub path: PathBuf,
    pub from: String,
    /// A line naming the projects that disagree, when they do.
    pub note: Option<String>,
}

/// The CLI to run: `--bin`, else `<ADAPTER>_BIN` in the environment, else the binary the
/// projects give the account (as a step resolves it), else its name on `PATH`.
pub(crate) fn choose_cli(
    acct: &providers::Account,
    given: Option<String>,
    env: Option<std::ffi::OsString>,
    projects: &[config::ProjectCfg],
) -> Cli {
    let name = adapter_registry::desc(acct.adapter).name;
    if let Some(g) = given {
        return Cli {
            path: g.into(),
            from: "--bin".into(),
            note: None,
        };
    }
    if let Some(e) = env {
        return Cli {
            path: e.into(),
            from: format!("{}_BIN", name.to_uppercase()),
            note: None,
        };
    }
    if let Some(p) = mason_daemon::agentbin::for_account(projects, acct) {
        let note = (!p.others.is_empty()).then(|| {
            format!(
                "other projects name another binary: {}",
                p.others.join(", ")
            )
        });
        return Cli {
            path: p.program,
            from: p.from,
            note,
        };
    }
    Cli {
        path: PathBuf::from(name),
        from: "PATH".into(),
        note: None,
    }
}

/// [`choose_cli`] with this process's environment and the registered projects.
pub(crate) fn cli_path(acct: &providers::Account, given: Option<String>, config_dir: &Path) -> Cli {
    let name = adapter_registry::desc(acct.adapter).name;
    let projects = config::load_projects(config_dir).unwrap_or_default();
    choose_cli(
        acct,
        given,
        std::env::var_os(format!("{}_BIN", name.to_uppercase())),
        &projects,
    )
}

fn go(rest: &mut Vec<String>, config_dir: &Path, data_dir: &Path) -> Result<i32, String> {
    if flag(rest, "--all") {
        // Every project against every provider, from the files; starts no session.
        let (lines, code) = crate::doctor::matrix_report(config_dir)?;
        for l in lines {
            println!("{l}");
        }
        return Ok(code);
    }
    let keep = flag(rest, "--keep");
    let record = opt(rest, "--record")?.map(PathBuf::from);
    let bin = opt(rest, "--bin")?;
    let model = opt(rest, "--model")?;
    let deadline = match opt(rest, "--deadline")? {
        Some(s) => s
            .parse::<u64>()
            .map_err(|_| format!("--deadline wants whole seconds, not {s:?}"))?,
        None => 300,
    };
    let mut env = vec![];
    while let Some(kv) = opt(rest, "--env")? {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| format!("--env wants K=V, not {kv:?}"))?;
        env.push((k.to_string(), v.to_string()));
    }
    let name = match rest.as_slice() {
        [n] if !n.starts_with("--") => n.clone(),
        [] => return Err("which account?".into()),
        [.., x] => return Err(format!("unexpected argument {x:?}")),
    };
    let accounts = providers::load(config_dir)?;
    let Some(acct) = accounts.iter().find(|a| a.name == name) else {
        let have: Vec<&str> = accounts.iter().map(|a| a.name.as_str()).collect();
        return Err(format!(
            "no account {name:?} in providers.toml (accounts: {})",
            have.join(", ")
        ));
    };
    if let Some(why) = acct.uncredited() {
        return Err(why);
    }
    let place = place(acct, config_dir, data_dir).transpose()?;
    let model = model.or_else(|| place.as_ref().map(|p| p.model.clone()));
    let desc = adapter_registry::desc(acct.adapter);
    let found = cli_path(acct, bin, config_dir);
    let cli = found.path.clone();
    let adapter = build(acct, &cli, place.as_ref(), config_dir, data_dir)?;
    let dialect = match desc.name {
        "codex" => Dialect::Codex,
        "agy" => Dialect::Antigravity,
        "opencode" => Dialect::Opencode,
        "copilot" => Dialect::Copilot,
        _ => Dialect::Claude,
    };
    let mut opts = smoke::Options::new(dialect);
    opts.env = env;
    opts.model = model;
    opts.deadline = Duration::from_secs(deadline);
    opts.keep = keep;
    opts.record = record;
    println!("CLI {} ({})", cli.display(), found.from);
    if let Some(n) = &found.note {
        println!("  {n}");
    }
    println!(
        "provider test: account {} ({} adapter, {})",
        acct.name,
        desc.name,
        acct.billing.name()
    );
    // Each effort the account's tier mapping can send (task 2793): a refused one is found here,
    // not by a task. A mapping that names none runs the one session at the CLI's own effort.
    let efforts = configured_efforts(acct.adapter, config_dir);
    let mut code = 0;
    if efforts.is_empty() {
        let report = smoke::run(adapter.as_ref(), &opts, Path::new("/tmp"))?;
        print!("{}", report.render());
        return Ok(if report.accepted { 0 } else { 1 });
    }
    for e in &efforts {
        opts.effort = Some(e.clone());
        println!("--- effort {e}");
        let report = smoke::run(adapter.as_ref(), &opts, Path::new("/tmp"))?;
        print!("{}", report.render());
        if !report.accepted || !report.effort_refused.is_empty() {
            println!("effort {e}: FAIL (refused or not accepted)");
            code = 1;
        }
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_daemon::config::Provider;
    use mason_daemon::providers::{Account, Billing};

    fn proj(id: &str, extra: &str) -> config::ProjectCfg {
        let t = format!("path = \"/tmp\"\nbase = \"main\"\ntest = \"true\"\n{extra}\n");
        config::parse_project(id, &t).unwrap()
    }

    #[test]
    fn the_binary_comes_from_the_flag_then_the_environment_then_projects_then_path() {
        let a = Account::plain("work", Provider::Claude, Billing::Subscription);
        let ps = [
            proj("a", "claude_bin = \"/x/a\"\naccount = \"work\""),
            proj("b", "claude_bin = \"/x/b\""),
        ];
        let c = choose_cli(&a, Some("/f".into()), Some("/e".into()), &ps);
        assert_eq!((c.path, c.from.as_str()), ("/f".into(), "--bin"));
        let c = choose_cli(&a, None, Some("/e".into()), &ps);
        assert_eq!((c.path, c.from.as_str()), ("/e".into(), "CLAUDE_BIN"));
        let c = choose_cli(&a, None, None, &ps);
        assert_eq!(c.path, PathBuf::from("/x/a"));
        assert_eq!(c.from, "claude_bin of project a");
        assert!(c.note.unwrap().contains("b: /x/b"));
        let c = choose_cli(&a, None, None, &[]);
        assert_eq!((c.path, c.from.as_str()), ("claude".into(), "PATH"));
    }

    #[test]
    fn only_a_claude_credits_account_gets_the_key_only_rule_and_its_env_file() {
        let mut credits = Account::plain("c", Provider::Claude, Billing::Credits);
        credits.env_file = Some("/k/env".into());
        assert_eq!(credits.session_env(), (Some("/k/env".into()), true));
        let sub = Account::plain("s", Provider::Claude, Billing::Subscription);
        assert_eq!(sub.session_env(), (None, false));
    }
}
