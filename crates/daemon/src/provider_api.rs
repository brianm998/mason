// SPDX-License-Identifier: GPL-3.0-or-later

//! The Providers screen's API (task 1647): list the accounts, put them in order, add and remove
//! one, test one, and say what each adapter needs. The monitors and `mason provider` use the
//! same functions through `http.rs`.
//!
//! `providers.toml` is edited as text with `toml_edit` (comments and layout stay) and the result
//! is read back by the daemon's own parser before it is written, so a bad request changes
//! nothing and gets the parser's message. A change takes effect at once: the accounts and the
//! broker's per-account session limits are reloaded, with no restart. MASON never logs a CLI in;
//! `add` returns what the owner runs.

use crate::daemon::{now_ms, Daemon};
use crate::providers::{self, Account};
use serde_json::{json, Map, Value};
use std::io::{BufRead, BufReader};
use std::sync::{Arc, Mutex};

/// A refused request: an HTTP-style status and the words for the owner.
#[derive(Debug, PartialEq)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
}

fn bad(m: impl Into<String>) -> ApiError {
    ApiError {
        status: 400,
        message: m.into(),
    }
}

fn conflict(m: impl Into<String>) -> ApiError {
    ApiError {
        status: 409,
        message: m.into(),
    }
}

fn missing(m: impl Into<String>) -> ApiError {
    ApiError {
        status: 404,
        message: m.into(),
    }
}

/// How many lines of a test's output are kept.
const KEEP_LINES: usize = 400;

/// One `mason provider test`, as the Providers screen shows it.
#[derive(Clone, Debug, Default)]
pub struct TestRun {
    /// `running`, `passed` or `failed`.
    pub state: &'static str,
    pub lines: Vec<String>,
    pub started_ms: u64,
    /// 0 while running.
    pub ended_ms: u64,
    pub exit: Option<i32>,
}

impl TestRun {
    pub fn to_json(&self) -> Value {
        json!({
            "state": self.state,
            "lines": self.lines,
            "started_ms": self.started_ms,
            "ended_ms": self.ended_ms,
            "exit": self.exit,
        })
    }
}

/// One edit of the file at a time.
static EDIT: Mutex<()> = Mutex::new(());

fn file_text(d: &Daemon) -> Result<String, ApiError> {
    providers::text_or_default(&d.cfg.config_dir).map_err(bad)
}

/// Check `text` as the daemon would read it, write it, and make the accounts live.
fn commit(d: &Arc<Daemon>, text: &str) -> Result<Vec<Account>, ApiError> {
    let accounts = providers::check_text(text, &d.cfg.config_dir).map_err(bad)?;
    let rcfg = crate::sched::load_resource_cfg(&d.cfg.config_dir).map_err(bad)?;
    providers::check_llm_conflict(&accounts, &rcfg.llm).map_err(bad)?;
    let path = d.cfg.config_dir.join("providers.toml");
    let tmp = d.cfg.config_dir.join("providers.toml.new");
    std::fs::write(&tmp, text)
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| ApiError {
            status: 500,
            message: format!("providers.toml: {e}"),
        })?;
    d.accounts.set(accounts.clone());
    d.broker
        .sync_llm_accounts(&accounts, d.cfg.max_concurrent as u32);
    d.poke();
    crate::locallive::ensure(d);
    Ok(accounts)
}

/// Read `providers.toml` again, as after an edit by hand, and make the accounts live.
pub fn reload(d: &Arc<Daemon>) -> Result<usize, ApiError> {
    reload_as(d, "")
}

/// [`reload`] for the route: the same, and recorded as an owner intervention by `who`.
pub fn reload_as(d: &Arc<Daemon>, who: &str) -> Result<usize, ApiError> {
    let _g = EDIT.lock().unwrap_or_else(|e| e.into_inner());
    let accounts = providers::load(&d.cfg.config_dir).map_err(bad)?;
    let rcfg = crate::sched::load_resource_cfg(&d.cfg.config_dir).map_err(bad)?;
    providers::check_llm_conflict(&accounts, &rcfg.llm).map_err(bad)?;
    d.accounts.set(accounts.clone());
    d.broker
        .sync_llm_accounts(&accounts, d.cfg.max_concurrent as u32);
    d.poke();
    crate::locallive::ensure(d);
    if !who.is_empty() {
        crate::attention::intervene(
            d,
            "provider_reload",
            None,
            who,
            &format!("reloaded providers.toml ({} accounts)", accounts.len()),
            "",
        );
    }
    Ok(accounts.len())
}

/// `GET /providers`: every account in the owner's order, with its availability, description,
/// measured figures and the daemon-wide spend policy.
pub fn list(d: &Arc<Daemon>) -> Result<Value, ApiError> {
    let w = d.world().map_err(|e| ApiError {
        status: 500,
        message: e.to_string(),
    })?;
    let usage =
        serde_json::to_value(crate::views::Ctx::new(d, &w).usage()).map_err(|e| ApiError {
            status: 500,
            message: e.to_string(),
        })?;
    let mut rows: Vec<Value> = usage
        .get("providers")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default();
    let accounts = d.accounts.get();
    let order = crate::proxy::by_priority(accounts);
    let rank = |r: &Value| {
        order
            .iter()
            .position(|a| Some(a.name.as_str()) == r["name"].as_str())
            .unwrap_or(usize::MAX)
    };
    rows.sort_by_key(rank);
    let tests = d.provider_tests.lock().unwrap_or_else(|e| e.into_inner());
    for r in &mut rows {
        let name = r["name"].as_str().unwrap_or_default().to_string();
        if let Some(a) = accounts.iter().find(|a| a.name == name) {
            r["description"] = json!(a.describe());
        }
        r["test"] = tests.get(&name).map_or(Value::Null, TestRun::to_json);
    }
    Ok(json!({
        "providers": rows,
        "policy": d.llm_policy().name(),
        "routing": d.llm_routing().name(),
        "credits_note": providers::credits_unclaimed(accounts).then_some(providers::CREDITS_NOTE),
    }))
}

/// `GET /providers/{name}/models`: see [`crate::tiermap::provider_view`].
pub fn models_view(d: &Arc<Daemon>, name: &str) -> Result<Value, ApiError> {
    let v = crate::tiermap::provider_view(d, name)
        .ok_or_else(|| missing(format!("no account named {name:?}")))?;
    serde_json::to_value(v).map_err(|e| ApiError {
        status: 500,
        message: e.to_string(),
    })
}

/// Serialises the provider mapping files' edits.
static MAP_EDIT: Mutex<()> = Mutex::new(());

/// `POST /providers/mapping/{adapter}`: set one cell of `<config>/providers/<adapter>.toml`, or
/// with an empty `model` put it back to the built-in table. `body` has `tier` (deep, light,
/// strong, diagnose), `level` (not for diagnose) and `model`. The effort of the cell stays when
/// the new model takes it, else it is dropped and the reply says so. Takes effect for the next
/// session launch; nothing running changes.
pub fn set_tier_model(
    d: &Arc<Daemon>,
    who: &str,
    adapter: &str,
    body: &Value,
) -> Result<Value, ApiError> {
    let provider = crate::adapter_registry::lookup(adapter)
        .ok_or_else(|| missing(format!("no adapter named {adapter:?}")))?;
    let (_, caps) = crate::jobs::provider_caps_of(provider);
    set_tier_model_with(d, who, adapter, body, &caps.model_efforts)
}

/// [`set_tier_model`] with the adapter's per-model efforts given (its CLI catalogue).
pub fn set_tier_model_with(
    d: &Arc<Daemon>,
    who: &str,
    adapter: &str,
    body: &Value,
    model_efforts: &[mason_adapter_api::ModelInfo],
) -> Result<Value, ApiError> {
    let provider = crate::adapter_registry::lookup(adapter)
        .ok_or_else(|| missing(format!("no adapter named {adapter:?}")))?;
    let adapter = provider.name();
    let field = |k: &str| body[k].as_str().unwrap_or_default().trim().to_string();
    let (tier, level, model) = (field("tier"), field("level"), field("model"));
    if tier == "repeat_diagnose" {
        return Err(bad(
            "the repeated-red diagnosis follows deep medium; set deep.medium instead",
        ));
    }
    let diagnose = tier == "diagnose";
    let level = if diagnose { String::new() } else { level };
    let efforts = crate::tiermap::effort_levels(provider);
    let _g = MAP_EDIT.lock().unwrap_or_else(|e| e.into_inner());
    let path = d
        .cfg
        .config_dir
        .join("providers")
        .join(format!("{adapter}.toml"));
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(bad(format!("{}: cannot be read ({e})", path.display()))),
    };
    // What is in force for the cell now (file and built-in; the project layers are not edited here).
    let eff = crate::tiermap::effective(&d.cfg.config_dir, provider, "");
    let (now, _) = if diagnose {
        crate::tiermap::diagnose_entry(&eff, provider, (None, None))
    } else {
        let t = mason_definition::tiers::Tier::parse(&tier).ok_or_else(|| {
            bad(format!(
                "`{tier}` is not a tier; tiers are deep, light, strong, diagnose"
            ))
        })?;
        let l = mason_definition::tiers::Level::parse(&level).ok_or_else(|| {
            bad(format!(
                "`{level}` is not a level; levels are low, medium, high"
            ))
        })?;
        (
            eff.mapping.entry(t, l),
            mason_definition::tiers::MapSource::Builtin,
        )
    };
    let mut effort = now.effort.clone();
    let mut note = String::new();
    if model.is_empty() {
        effort = None;
    } else if let Some(e) = effort.clone() {
        if let Some(info) = model_efforts.iter().find(|i| i.slug == model) {
            if !info.efforts.is_empty() && !info.efforts.contains(&e) {
                note = format!("{model} does not take effort {e}; the effort was dropped");
                effort = None;
            }
        }
    }
    let new = crate::tiermap::set_cell(&text, &efforts, &tier, &level, &model, effort.as_deref())
        .map_err(bad)?;
    if new != text {
        let dir = path.parent().unwrap_or(&d.cfg.config_dir);
        std::fs::create_dir_all(dir).map_err(|e| bad(format!("{}: {e}", dir.display())))?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, &new)
            .and_then(|()| std::fs::rename(&tmp, &path))
            .map_err(|e| bad(format!("{}: {e}", path.display())))?;
    }
    let cell = if diagnose {
        "diagnose".to_string()
    } else {
        format!("{tier}.{level}")
    };
    let shown = |m: &str| {
        if m.is_empty() {
            "built-in".to_string()
        } else {
            m.to_string()
        }
    };
    let from = now.model.clone().unwrap_or_default();
    crate::attention::intervene(
        d,
        "provider_mapping",
        None,
        who,
        &format!("{adapter} {cell}: {} -> {}", shown(&from), shown(&model)),
        &note,
    );
    let view = d
        .accounts
        .get()
        .iter()
        .find(|a| a.adapter == provider)
        .and_then(|a| crate::tiermap::provider_view(d, &a.name))
        .and_then(|v| serde_json::to_value(v).ok())
        .unwrap_or(Value::Null);
    Ok(json!({
        "adapter": adapter,
        "cell": cell,
        "from": from,
        "model": model,
        "effort": effort.unwrap_or_default(),
        "note": note,
        "view": view,
    }))
}

/// `GET /providers/adapters`: the registry, with what each adapter needs.
pub fn adapters() -> Value {
    let rows: Vec<Value> = crate::adapter_registry::ADAPTERS
        .iter()
        .map(|a| {
            json!({
                "name": a.name,
                "cli": a.name,
                "install": a.install,
                "login": a.login,
                "login_note": a.login_note,
                "billing": a.billing.iter().map(|b| b.name()).collect::<Vec<_>>(),
                "env_file": a.env_file,
                "default_tier": a.default_tier.name(),
                "default_context": a.default_context,
                "default_where": a.default_where.name(),
                "default_host": a.default_host,
            })
        })
        .collect();
    json!({"adapters": rows})
}

/// `POST /providers/order`: `names` in the order the proxy should try them.
pub fn order(d: &Arc<Daemon>, who: &str, names: &[String]) -> Result<Value, ApiError> {
    let _g = EDIT.lock().unwrap_or_else(|e| e.into_inner());
    let text = file_text(d)?;
    let new = providers::order_text(&text, names).map_err(bad)?;
    commit(d, &new)?;
    crate::attention::intervene(
        d,
        "provider_order",
        None,
        who,
        &format!("provider order: {}", names.join(", ")),
        "",
    );
    Ok(json!({"order": names}))
}

/// `POST /providers/{name}/label`: rename the label an account is shown under (empty clears it).
pub fn set_label(d: &Arc<Daemon>, who: &str, name: &str, label: &str) -> Result<Value, ApiError> {
    let _g = EDIT.lock().unwrap_or_else(|e| e.into_inner());
    let text = file_text(d)?;
    let new = providers::label_text(&text, name, label).map_err(bad)?;
    commit(d, &new)?;
    crate::attention::intervene(
        d,
        "provider_label",
        None,
        who,
        &format!("provider {name} label: {label:?}"),
        "",
    );
    Ok(json!({"name": name, "label": label}))
}

/// `POST /providers`: add an account. `body` holds `name` and the keys of `providers.toml`.
/// The reply says what the owner does next (install, log in); MASON does none of it.
pub fn add(d: &Arc<Daemon>, who: &str, body: &Value) -> Result<Value, ApiError> {
    let obj = body
        .as_object()
        .ok_or_else(|| bad("the body is an object with `name` and the account's settings"))?;
    let name = obj
        .get("name")
        .and_then(|n| n.as_str())
        .ok_or_else(|| bad("`name` is required"))?;
    let fields: Map<String, Value> = obj
        .iter()
        .filter(|(k, _)| k.as_str() != "name" && k.as_str() != "by")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let _g = EDIT.lock().unwrap_or_else(|e| e.into_inner());
    let text = file_text(d)?;
    let new = providers::add_text(&text, name, &fields).map_err(bad)?;
    let edited = providers::check_text(&new, &d.cfg.config_dir).map_err(bad)?;
    if let Some(why) = edited
        .iter()
        .find(|a| a.name == name)
        .and_then(|a| a.uncredited())
    {
        return Err(bad(why));
    }
    let accounts = commit(d, &new)?;
    let a = accounts
        .iter()
        .find(|a| a.name == name)
        .ok_or_else(|| bad("the account is not in the file after the edit"))?;
    let desc = crate::adapter_registry::desc(a.adapter);
    crate::attention::intervene(
        d,
        "provider_add",
        None,
        who,
        &format!(
            "added provider {name} ({}, {})",
            desc.name,
            a.billing.name()
        ),
        "",
    );
    let mut next = vec![
        format!(
            "Install the {} CLI if it is not installed: {}",
            desc.name, desc.install
        ),
        format!("Log it in yourself (MASON never does): {}", desc.login),
    ];
    if let Some(f) = &a.env_file {
        next.push(format!(
            "Put the account's environment lines in {} (secrets stay in that file)",
            f.display()
        ));
    }
    next.push(format!("Then test it: mason provider test {name}"));
    Ok(json!({
        "added": name,
        "adapter": desc.name,
        "install": desc.install,
        "login": desc.login,
        "instructions": next,
    }))
}

/// `DELETE /providers/{name}`: refused while a session runs on it or a project names it.
pub fn remove(d: &Arc<Daemon>, who: &str, name: &str) -> Result<Value, ApiError> {
    let _g = EDIT.lock().unwrap_or_else(|e| e.into_inner());
    if !d.accounts.iter().any(|a| a.name == name) {
        return Err(missing(format!("no account {name:?}")));
    }
    let running = d.broker.used(&crate::sched::llm_resource(name));
    if running > 0 {
        return Err(conflict(format!(
            "{running} session(s) are running on {name}; pause it and remove it when they end"
        )));
    }
    let names_it = |p: &&&crate::config::ProjectCfg| {
        let a = p.agent();
        a.account.as_deref() == Some(name) || a.accounts.iter().any(|n| n == name)
    };
    if let Some(p) = d.projects().values().find(names_it) {
        return Err(conflict(format!(
            "project {} names account {name}; change that first",
            p.id
        )));
    }
    let text = file_text(d)?;
    let new = providers::remove_text(&text, name).map_err(bad)?;
    commit(d, &new)?;
    crate::attention::intervene(
        d,
        "provider_remove",
        None,
        who,
        &format!("removed provider {name}"),
        "",
    );
    Ok(json!({"removed": name}))
}

/// The `mason` CLI the daemon runs.
fn cli_of(d: &Daemon) -> std::path::PathBuf {
    d.cfg
        .cli_bin
        .clone()
        .unwrap_or_else(|| d.cfg.mcp_bin.with_file_name("mason"))
}

fn update(d: &Daemon, name: &str, f: impl FnOnce(&mut TestRun)) {
    let mut m = d.provider_tests.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = m.get_mut(name) {
        f(t);
    }
    drop(m);
    d.poke();
}

/// `POST /providers/{name}/test`: run `mason provider test <name>` in the background. Its
/// output is kept line by line and the screens are poked at each line and at the end; ask
/// `GET /providers` (or `GET /providers/{name}/test`) for it. `opts` may hold `bin`, `model` and
/// `deadline_s`, passed on to the command.
pub fn start_test(d: &Arc<Daemon>, name: &str, opts: &Value) -> Result<Value, ApiError> {
    if !d.accounts.iter().any(|a| a.name == name) {
        return Err(missing(format!("no account {name:?}")));
    }
    let mut args: Vec<String> = vec!["provider".into(), "test".into(), name.into()];
    for (key, flag) in [("bin", "--bin"), ("model", "--model")] {
        if let Some(v) = opts[key].as_str().filter(|v| !v.is_empty()) {
            args.push(flag.into());
            args.push(v.into());
        }
    }
    if let Some(s) = opts["deadline_s"].as_u64() {
        args.push("--deadline".into());
        args.push(s.to_string());
    }
    {
        let mut m = d.provider_tests.lock().unwrap_or_else(|e| e.into_inner());
        if m.get(name).is_some_and(|t| t.state == "running") {
            return Err(conflict(format!("a test of {name} is running")));
        }
        m.insert(
            name.to_string(),
            TestRun {
                state: "running",
                started_ms: now_ms(),
                lines: vec![format!("mason {}", args.join(" "))],
                ..Default::default()
            },
        );
    }
    d.poke();
    let d2 = d.clone();
    let name2 = name.to_string();
    std::thread::spawn(move || run_test(&d2, &name2, &args));
    Ok(json!({"started": name}))
}

fn run_test(d: &Arc<Daemon>, name: &str, args: &[String]) {
    use std::process::{Command, Stdio};
    let spawned = Command::new(cli_of(d))
        .args(args)
        .env("MASON_CONFIG_DIR", &d.cfg.config_dir)
        .env("MASON_DATA_DIR", &d.cfg.data_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            update(d, name, |t| {
                t.lines.push(format!("cannot run the mason CLI: {e}"));
                t.state = "failed";
                t.ended_ms = now_ms();
            });
            return;
        }
    };
    let mut readers = vec![];
    let out = child
        .stdout
        .take()
        .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>);
    let err = child
        .stderr
        .take()
        .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>);
    for r in [out, err].into_iter().flatten() {
        let d2 = d.clone();
        let n = name.to_string();
        readers.push(std::thread::spawn(move || {
            for line in BufReader::new(r).lines().map_while(Result::ok) {
                update(&d2, &n, |t| {
                    t.lines.push(line);
                    if t.lines.len() > KEEP_LINES {
                        t.lines.remove(1);
                    }
                });
            }
        }));
    }
    let status = child.wait();
    for r in readers {
        let _ = r.join();
    }
    let code = status.as_ref().ok().and_then(|s| s.code());
    update(d, name, |t| {
        t.exit = code;
        t.ended_ms = now_ms();
        t.state = if code == Some(0) { "passed" } else { "failed" };
        if let Err(e) = &status {
            t.lines.push(format!("waiting for the command failed: {e}"));
        }
    });
}

/// `GET /providers/{name}/test`: the last test of an account, or `null`.
pub fn test_state(d: &Daemon, name: &str) -> Value {
    d.provider_tests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(name)
        .map_or(Value::Null, TestRun::to_json)
}
