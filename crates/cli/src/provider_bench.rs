// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason provider bench <account>` (task 1636): measure a model account. The server's decode
//! speed and its time to first token at a 30K-token prompt (`mason_daemon::modelbench`), then
//! the fixed explore and develop tasks through the real adapter (`mason_adapters::bench`). The
//! run joins the account's history and its decode speed becomes the account's `speed_tps`.
//! Owner-run, against a real server; no step or suite calls it.

use crate::provider_test::{build, cli_path, flag, opt, place};
use mason_adapters::bench as tasks;
use mason_daemon::{modelbench, providers};
use std::path::Path;
use std::time::Duration;

pub fn go(rest: &mut Vec<String>, config_dir: &Path, data_dir: &Path) -> Result<i32, String> {
    let server_only = flag(rest, "--server-only");
    let bin = opt(rest, "--bin")?;
    let whole = |v: Option<String>, what: &str, default: u64| -> Result<u64, String> {
        match v {
            Some(s) => s
                .parse::<u64>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| format!("{what} wants a whole number, not {s:?}")),
            None => Ok(default),
        }
    };
    let deadline = whole(opt(rest, "--deadline")?, "--deadline", 900)?;
    let prompt_tokens = whole(
        opt(rest, "--prompt-tokens")?,
        "--prompt-tokens",
        modelbench::LONG_PROMPT_TOKENS,
    )?;
    let name = match rest.as_slice() {
        [n] if !n.starts_with("--") => n.clone(),
        [] => return Err("which account?".into()),
        [.., x] => return Err(format!("unexpected argument {x:?}")),
    };
    let accounts = providers::load(config_dir)?;
    let acct = accounts
        .iter()
        .find(|a| a.name == name)
        .ok_or_else(|| format!("no account {name:?} in providers.toml"))?;
    if let Some(why) = acct.uncredited() {
        return Err(why);
    }
    let p = place(acct, config_dir, data_dir).ok_or_else(|| {
        format!(
            "account {name:?} is not a model account (it needs `server` and `endpoint`, or `node`)"
        )
    })??;
    println!(
        "provider bench: account {name}, model {} on {} at {}",
        p.model,
        p.server.name(),
        p.endpoint
    );
    mason_daemon::localmodel::probe(&p.endpoint, p.server, &p.model)?;
    let mut e = modelbench::Entry {
        at_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64),
        account: name.clone(),
        model: p.model.clone(),
        server: p.server.name().into(),
        ..Default::default()
    };
    let long = Duration::from_secs(deadline.max(1800));
    match modelbench::decode_tps(&p.endpoint, &p.model, Duration::from_secs(300)) {
        Ok(t) => {
            println!("  decode speed: {t:.1} tokens/s");
            e.decode_tps = Some(t);
        }
        Err(why) => println!("  decode speed: not measured ({why})"),
    }
    match modelbench::ttft(&p.endpoint, &p.model, prompt_tokens, long) {
        Ok((ms, n)) => {
            println!(
                "  first token after {:.1} s at a {n}-token prompt",
                ms as f64 / 1000.0
            );
            e.ttft_ms = Some(ms);
            e.prompt_tokens = Some(n);
        }
        Err(why) => println!("  first token: not measured ({why})"),
    }
    if !server_only {
        let cli = cli_path(acct, bin.clone(), config_dir).path;
        let adapter = build(acct, &cli, Some(&p), config_dir, data_dir)?;
        let done = tasks::run_all(
            adapter.as_ref(),
            &[],
            Some(&p.model),
            acct.co_author.as_ref(),
            Duration::from_secs(deadline),
            Path::new("/tmp"),
            |o| {
                if o.kind == mason_adapter_api::StepKind::Develop {
                    println!(
                        "  task {}: commit line: {}",
                        o.name,
                        o.credit.as_deref().unwrap_or("none found")
                    );
                }
                println!(
                    "  task {}: {}{}",
                    o.name,
                    o.detail,
                    match o.check_passed {
                        Some(true) => ", check passed",
                        Some(false) => ", check failed",
                        None => "",
                    }
                )
            },
        )?;
        let (explore, develop, checks) = tasks::tally(&done);
        (e.explore, e.develop, e.checks) = (explore, develop, checks);
    }
    modelbench::append(data_dir, &e).map_err(|err| format!("bench history: {err}"))?;
    if let Some(t) = e.decode_tps {
        let said = publish_speed(config_dir, &name, t, || {
            let d = crate::client::find(data_dir).map_err(|e| e.to_string())?;
            d.call("POST", "/providers/reload", Some(&serde_json::json!({})))
                .map_err(|e| e.to_string())
        })?;
        println!("  {said}");
    }
    println!("{}", e.line());
    Ok(if e.decode_tps.is_some() { 0 } else { 1 })
}

/// Write the speed into `providers.toml`, then have the daemon read it again, so the account's
/// card says it at once. A daemon that does not answer is said, not an error: the file is right.
fn publish_speed(
    config_dir: &Path,
    name: &str,
    tps: f64,
    reload: impl FnOnce() -> Result<serde_json::Value, String>,
) -> Result<String, String> {
    modelbench::record_speed(config_dir, name, tps)?;
    let written = format!("speed_tps = {tps:.1} written to providers.toml");
    Ok(match reload() {
        Ok(_) => format!("{written}; the daemon has reloaded the providers"),
        Err(why) => format!(
            "{written}; the daemon did not answer ({why}), so run `mason provider reload` once it does"
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_daemon_reloads_after_the_speed_is_written() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("providers.toml");
        std::fs::write(
            &file,
            "[provider.m]\nadapter = \"claude\"\nbilling = \"free\"\n",
        )
        .unwrap();
        let said = publish_speed(d.path(), "m", 40.0, || {
            // The new figure is on disk when the daemon is asked to read it.
            assert!(std::fs::read_to_string(&file)
                .unwrap()
                .contains("speed_tps"));
            Ok(serde_json::json!({"reloaded": 1}))
        })
        .unwrap();
        assert!(said.contains("reloaded"), "{said}");
        let said = publish_speed(d.path(), "m", 41.0, || Err("no daemon".into())).unwrap();
        assert!(said.contains("did not answer (no daemon)"), "{said}");
    }
}
