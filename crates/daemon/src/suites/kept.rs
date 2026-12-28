// SPDX-License-Identifier: GPL-3.0-or-later

//! The script verdicts a task step's reruns of exit scripts already have (#4146). They are kept
//! per pass (the step's first rerun is pass 0, each further one the next), so a step that starts
//! again after a restart runs only the scripts its current pass has no verdict for. A verdict
//! counts only for the same tree and the same script.

use super::*;

/// One script's verdict in one pass of a step's reruns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptVerdict {
    pub pass: u32,
    /// The tree the script ran on.
    pub tree: String,
    /// The script's id (`s12`).
    pub id: String,
    /// A hash of the script's text.
    pub script: String,
    /// The run's result line, when the script failed.
    pub red: Option<String>,
}

/// The hash of `scripts/exit/<id>.sh` in `cwd`.
pub fn script_hash(cwd: &Path, id: &str) -> String {
    let path = cwd.join("scripts/exit").join(format!("{id}.sh"));
    sel_hash(&[&String::from_utf8_lossy(
        &std::fs::read(path).unwrap_or_default(),
    )])
}

/// The verdicts a run's `results` hold. A script that did not run has none.
pub fn verdicts_of(results: &Results, pass: u32, tree: &str, cwd: &Path) -> Vec<KeptVerdict> {
    results
        .cases
        .iter()
        .filter(|c| !c.name.contains(DEFERRED_SUFFIX) && crate::exhausted::ran(&c.name))
        .filter(|c| is_script_id(exit_id(&c.name)))
        .filter_map(|c| {
            let red = match c.status {
                mason_testing::Status::Pass => None,
                mason_testing::Status::Fail(_) => Some(c.name.replace(['\t', '\n'], " ")),
                _ => return None,
            };
            let id = exit_id(&c.name).to_string();
            Some(KeptVerdict {
                pass,
                tree: tree.to_string(),
                script: script_hash(cwd, &id),
                id,
                red,
            })
        })
        .collect()
}

/// What pass `pass` on `tree` has left of the `asked` names: the result lines of those already
/// red, and the names still to run.
pub fn rerun_left(
    kept: &[KeptVerdict],
    pass: u32,
    tree: &str,
    cwd: &Path,
    asked: &[String],
) -> (Vec<String>, Vec<String>) {
    let (mut red, mut left) = (vec![], vec![]);
    for name in asked {
        let id = exit_id(name);
        let script = script_hash(cwd, id);
        let mine: Vec<&KeptVerdict> = kept
            .iter()
            .filter(|v| v.pass == pass && !tree.is_empty() && v.tree == tree)
            .filter(|v| v.id == id && v.script == script)
            .collect();
        match mine.iter().find_map(|v| v.red.clone()) {
            Some(line) => red.push(line),
            None if mine.is_empty() => left.push(name.clone()),
            None => {}
        }
    }
    (red, left)
}

fn path(who: &Who, suite: &str) -> PathBuf {
    who.log_dir
        .join(format!("{}-r-{suite}.verdicts", who.id_prefix))
}

pub(super) fn read(who: &Who, suite: &str) -> Vec<KeptVerdict> {
    std::fs::read_to_string(path(who, suite))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let [pass, tree, id, script, red] = f[..] else {
                return None;
            };
            Some(KeptVerdict {
                pass: pass.parse().ok()?,
                tree: tree.into(),
                id: id.into(),
                script: script.into(),
                red: (!red.is_empty()).then(|| red.into()),
            })
        })
        .collect()
}

fn append(who: &Who, suite: &str, new: &[KeptVerdict]) {
    use std::io::Write;
    let text: String = new
        .iter()
        .map(|v| {
            format!(
                "{}\t{}\t{}\t{}\t{}\n",
                v.pass,
                v.tree,
                v.id,
                v.script,
                v.red.as_deref().unwrap_or("")
            )
        })
        .collect();
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path(who, suite));
    if let Err(e) = file.and_then(|mut f| f.write_all(text.as_bytes())) {
        tracing::warn!("the verdicts of a rerun of {suite} are not kept: {e}");
    }
}

/// Keep the verdicts of `results`, which the rerun on record as `attempt` gave.
pub(super) fn keep(who: &Who, suite: &Suite, cwd: &Path, attempt: &Attempt, results: &Results) {
    // The key of a later pass ends in `#<pass>`.
    let pass = attempt
        .key
        .split_once('#')
        .and_then(|(_, n)| n.parse().ok())
        .unwrap_or(0);
    let new = verdicts_of(results, pass, &attempt.tree, cwd);
    append(who, &suite.name, &new);
}

/// [`keep`] what the log of a run that is about to be cancelled already shows.
pub(super) fn keep_from_log(who: &Who, suite: &Suite, cwd: &Path, attempt: &Attempt) {
    let Ok(log) = std::fs::read(who.log_dir.join(format!("{}.log", attempt.id))) else {
        return;
    };
    // Whole lines only: a cut last line could name another script.
    let log = String::from_utf8_lossy(&log);
    let text = &log[..log.rfind('\n').map_or(0, |i| i + 1)];
    let parsed = match who.plugin_parser(suite).as_deref() {
        Some(f) => f(text),
        None => mason_testing::parse::parse(suite.parser, text, suite),
    };
    if let Ok(results) = parsed {
        keep(who, suite, cwd, attempt, &results);
    }
}

pub(super) fn forget(who: &Who, suite: &str) {
    let _ = std::fs::remove_file(path(who, suite));
}
