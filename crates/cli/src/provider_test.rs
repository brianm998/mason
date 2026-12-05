// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason provider test <account>`: one real explore session on a provider account, through the
//! real MCP bridge, in a scratch repository (task 1633). Owner-run; no step or suite calls it.

use mason_adapters::claude::Dialect;
use mason_adapters::smoke;
use mason_daemon::{adapter_registry, config, providers};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const COMMANDS: &str = "  mason provider test <account> [--keep] [--record DIR] [--bin PATH] [--model M]\n\
\x20                             [--deadline SECS] [--env K=V]...\n\
\x20     one real explore session on the account in a scratch repository: CLI, login, MCP, events,\n\
\x20     submit_plan, tokens and usage. Exit 0 only if the plan was accepted. --record DIR writes the\n\
\x20     scrubbed raw stream to DIR/<adapter>/real_*.jsonl (use crates/adapters/fixtures)";

fn opt(rest: &mut Vec<String>, name: &str) -> Result<Option<String>, String> {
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

fn flag(rest: &mut Vec<String>, name: &str) -> bool {
    rest.iter()
        .position(|a| a == name)
        .map(|i| rest.remove(i))
        .is_some()
}

pub fn run(mut rest: Vec<String>, config_dir: &Path, data_dir: &Path) -> i32 {
    if rest.first().map(String::as_str) != Some("test") {
        eprintln!("error: provider what? test\n\n{COMMANDS}");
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

/// The CLI to run: `--bin`, else `<ADAPTER>_BIN` in the environment, else its name on `PATH`.
fn cli_path(adapter: &str, given: Option<String>) -> PathBuf {
    given
        .map(PathBuf::from)
        .or_else(|| std::env::var_os(format!("{}_BIN", adapter.to_uppercase())).map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(adapter))
}

fn go(rest: &mut Vec<String>, config_dir: &Path, data_dir: &Path) -> Result<i32, String> {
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
    let desc = adapter_registry::desc(acct.adapter);
    let cli = cli_path(desc.name, bin);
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
    let adapter = (desc.build)(&adapter_registry::Build {
        project: &project,
        account: &acct.name,
        mcp_bin: mcp,
        state_dir: data_dir.join("provider-test"),
        config_dir: config_dir.to_path_buf(),
        host: None,
        sandbox: None,
        egress: None,
        skills: None,
        edit_checks: vec![],
        env_file: None,
        local_endpoint: acct
            .local_model()
            .map(|(e, _, _)| mason_daemon::localmodel::base_url(e)),
    });
    let dialect = match desc.name {
        "codex" => Dialect::Codex,
        "agy" => Dialect::Antigravity,
        "opencode" => Dialect::Opencode,
        _ => Dialect::Claude,
    };
    let mut opts = smoke::Options::new(dialect);
    opts.env = env;
    opts.model = model;
    opts.deadline = Duration::from_secs(deadline);
    opts.keep = keep;
    opts.record = record;
    println!(
        "provider test: account {} ({} adapter, {}), CLI {}",
        acct.name,
        desc.name,
        acct.billing.name(),
        cli.display()
    );
    let report = smoke::run(adapter.as_ref(), &opts, Path::new("/tmp"))?;
    print!("{}", report.render());
    Ok(if report.accepted { 0 } else { 1 })
}
