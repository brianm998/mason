// SPDX-License-Identifier: GPL-3.0-or-later

//! Whether this build can read the configuration (task #3990). A file that cannot be read
//! stops masond at start; that is a refusal, not a crash, so it must not roll the build back.
//! The same check runs in a new build's self-test, before the build takes over.

use crate::update::Runtimes;
use std::path::Path;

/// What [`note`] writes, under the data directory.
const NOTE: &str = "config-refused";
const ALERT: &str = "masond did not start: ";
const EARLIER: &str = "\n\nAlso standing: ";

/// Load everything a start reads from `config_dir`. The error names each file that cannot be
/// read by its full path, with the line where the parser gives one.
pub fn check(config_dir: &Path) -> Result<(), String> {
    use crate::config::*;
    let named = |file: &str, e: String| {
        let e = e.strip_prefix(&format!("{file}: ")).unwrap_or(&e);
        format!("{}: {e}", config_dir.join(file).display())
    };
    let d = config_dir;
    (|| -> Result<(), String> {
        load_daemon_port(d)?;
        load_retention_days(d)?;
        load_force_ttl_h(d)?;
        load_debts(d)?;
        load_debt_pay(d)?;
        load_debt_budget(d)?;
        load_idle_end_h(d)?;
        load_move_after(d)?;
        load_health(d)?;
        load_flow(d)?;
        load_task_budget(d)?;
        load_release_window(d)?;
        load_second_stage(d)?;
        load_onboarding(d)?;
        load_newproject(d)?;
        load_lan(d)?;
        load_node(d)?;
        load_llm_policy(d)?;
        load_llm_routing(d)?;
        load_telemetry(d)?;
        load_nodes(d)?;
        load_store_dir(d)?;
        load_targets(d)?;
        load_agents_defaults(d)?;
        Ok(())
    })()
    .map_err(|e| named("daemon.toml", e))?;
    let accounts = crate::providers::load(d).map_err(|e| named("providers.toml", e))?;
    let resources = crate::sched::load_resource_cfg(d).map_err(|e| named("resources.toml", e))?;
    crate::providers::check_llm_conflict(&accounts, &resources.llm)
        .map_err(|e| named("providers.toml", e))?;
    let mut ids: Vec<String> = std::fs::read_dir(d.join("projects"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .filter_map(|p| p.file_stem()?.to_str().map(String::from))
        .collect();
    ids.sort();
    let bad: Vec<String> = ids
        .iter()
        .filter_map(|id| {
            let e = load_project(d, id).err()?;
            let file = format!("projects/{id}.toml");
            let path = d.join(&file).display().to_string();
            let e = e.strip_prefix(&format!("{path}: ")).unwrap_or(&e);
            let e = e.strip_prefix(&format!("{id}: ")).unwrap_or(e);
            Some(format!("{path}: {e}"))
        })
        .collect();
    if bad.is_empty() {
        Ok(())
    } else {
        Err(bad.join("\n"))
    }
}

/// Keep why masond would not start: for `mason status` while it is down, and as an alert the
/// next daemon raises. An alert already standing is kept after it.
pub fn note(data_dir: &Path, why: &str) {
    let _ = std::fs::create_dir_all(data_dir);
    let _ = std::fs::write(data_dir.join(NOTE), why);
    let rt = Runtimes::new(data_dir);
    let earlier = rt.alert().and_then(|a| {
        if a.starts_with(ALERT) {
            a.split_once(EARLIER).map(|(_, e)| e.to_string())
        } else {
            Some(a)
        }
    });
    let mut text = format!("{ALERT}{why}");
    if let Some(e) = earlier {
        text = format!("{text}{EARLIER}{e}");
    }
    rt.leave_alert(&text);
}

/// Why the last start was refused for its configuration, if no start has succeeded since.
pub fn reason(data_dir: &Path) -> Option<String> {
    std::fs::read_to_string(data_dir.join(NOTE)).ok()
}

/// A daemon started: the note is out of date.
pub fn clear(data_dir: &Path) {
    let _ = std::fs::remove_file(data_dir.join(NOTE));
}
