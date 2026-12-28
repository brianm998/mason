// SPDX-License-Identifier: GPL-3.0-or-later

//! What a step host's command holds of the machine, written beside the host so a daemon that
//! starts while the command still runs can count it (s589) and hand it to the step that is
//! recovered for it (#2399). Every host writes one: a local agent check, a test step's command,
//! a suite's hosted run.

use mason_step_host::registry::{read_kv, write_kv};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What a step host's command holds of the machine, as recorded at its start.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct HostHold {
    pub dir: PathBuf,
    pub label: String,
    /// Machine units, by class.
    pub uses: BTreeMap<String, u32>,
    /// Ids of the devices the command is on.
    pub devices: Vec<String>,
    /// The task, step run and step the host belongs to, when it belongs to one.
    pub task: Option<u64>,
    pub run: Option<u64>,
    pub step: Option<String>,
    /// The command's time limit in seconds, so a daemon that finds the host again can stop it
    /// at that limit before the step's job has a lease.
    pub limit_s: Option<u64>,
}

const HOLDS_FILE: &str = "holds.kv";

/// The record for `hold` as key/value pairs, in the order they are written.
fn pairs(hold: &HostHold) -> Vec<(&'static str, String)> {
    let uses = hold
        .uses
        .iter()
        .map(|(k, n)| format!("{k}={n}"))
        .collect::<Vec<_>>()
        .join(",");
    let one = |s: &str| s.replace(['\n', ','], " ");
    let mut v = vec![("label", hold.label.replace('\n', " ")), ("uses", uses)];
    if !hold.devices.is_empty() {
        let ids: Vec<String> = hold.devices.iter().map(|d| one(d)).collect();
        v.push(("devices", ids.join(",")));
    }
    if let Some(t) = hold.task {
        v.push(("task", t.to_string()));
    }
    if let Some(r) = hold.run {
        v.push(("run", r.to_string()));
    }
    if let Some(s) = &hold.step {
        v.push(("step", s.replace('\n', " ")));
    }
    if let Some(l) = hold.limit_s {
        v.push(("limit_s", l.to_string()));
    }
    v
}

/// Record `hold` in its host's directory. Nothing to record (no units, no devices): no file.
pub fn write(hold: &HostHold) {
    if hold.uses.is_empty() && hold.devices.is_empty() {
        return;
    }
    let _ = write_kv(&hold.dir.join(HOLDS_FILE), &pairs(hold));
}

/// The record in `dir`, when there is one.
pub fn read(dir: &Path) -> Option<HostHold> {
    let kv = read_kv(&dir.join(HOLDS_FILE)).ok()?;
    let uses = kv
        .get("uses")
        .map(|u| {
            u.split(',')
                .filter_map(|p| {
                    let (k, n) = p.split_once('=')?;
                    Some((k.to_string(), n.parse().ok()?))
                })
                .collect()
        })
        .unwrap_or_default();
    let devices = kv
        .get("devices")
        .map(|d| {
            d.split(',')
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let num = |k: &str| kv.get(k).and_then(|v| v.parse::<u64>().ok());
    Some(HostHold {
        dir: dir.to_path_buf(),
        label: kv.get("label").cloned().unwrap_or_default(),
        uses,
        devices,
        task: num("task"),
        run: num("run"),
        step: kv.get("step").cloned(),
        limit_s: num("limit_s"),
    })
}

/// Every step host under `hosts` whose command still runs and recorded what it holds.
/// A host whose command ended, or that was lost, holds nothing.
pub fn running_holds(hosts: &Path) -> Vec<HostHold> {
    use mason_step_host::registry::{HostState, Registry};
    let Ok(all) = Registry::new(hosts).scan() else {
        return vec![];
    };
    all.into_iter()
        .filter(|h| h.state == HostState::Running)
        .filter_map(|h| {
            let mut hold = read(&h.info.dir)?;
            if hold.label.is_empty() {
                hold.label = h.info.id.clone();
            }
            Some(hold)
        })
        .collect()
}

/// The batch whose verification round started the host `id` (`b<batch>-r<round>...`): a run
/// before the batch lands. A post-land run, a revert's and a check of the base after it are
/// named otherwise.
pub fn round_batch(id: &str) -> Option<u64> {
    let (batch, rest) = id.strip_prefix('b')?.split_once('-')?;
    let round = rest.strip_prefix('r')?;
    round
        .starts_with(|c: char| c.is_ascii_digit())
        .then_some(())?;
    batch.parse().ok()
}

/// The device a command's `MASON_DEVICE` prefix names (`lifecycle::with_device`), if any.
pub fn device_in_command(cmd: &str) -> Option<String> {
    let rest = cmd.strip_prefix("export MASON_DEVICE='")?;
    let end = rest.find("'; ")?;
    Some(rest[..end].replace("'\\''", "'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hold_record_round_trips_units_devices_and_run_identity() {
        let dir = tempfile::tempdir().unwrap();
        let hold = HostHold {
            dir: dir.path().to_path_buf(),
            label: "#7 test".into(),
            uses: BTreeMap::from([("compile".to_string(), 2), ("test-suite".to_string(), 1)]),
            devices: vec!["emu-5554".into(), "sim/1".into()],
            task: Some(7),
            run: Some(31),
            step: Some("test".into()),
            limit_s: Some(1800),
        };
        write(&hold);
        assert_eq!(read(dir.path()), Some(hold));
    }

    #[test]
    fn a_record_of_nothing_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        write(&HostHold {
            dir: dir.path().to_path_buf(),
            label: "x".into(),
            ..Default::default()
        });
        assert!(read(dir.path()).is_none());
    }

    #[test]
    fn only_a_host_of_a_verification_round_names_its_batch() {
        assert_eq!(round_batch("b2555-r2-1-u-cargo-workspace"), Some(2555));
        assert_eq!(round_batch("b7-r1x-floor-cargo-workspace0"), Some(7));
        for other in [
            "b7-post-u-cargo-workspace",
            "b7-revert-lint-fmt",
            "b7-untested-u-cargo-workspace",
            "t7r2-check0",
        ] {
            assert_eq!(round_batch(other), None, "{other}");
        }
    }

    #[test]
    fn the_device_prefix_of_a_command_is_read_back() {
        assert_eq!(
            device_in_command("export MASON_DEVICE='emu-1'; cargo test").as_deref(),
            Some("emu-1")
        );
        assert_eq!(device_in_command("cargo test"), None);
    }
}
