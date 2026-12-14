// SPDX-License-Identifier: GPL-3.0-or-later

//! Suites a landing split blamed a task for (decision 2502). When a split finds that a task
//! reproduces a red suite alone, the task's next test step runs that suite whole instead of
//! narrowing it by the change since its last green step: the narrowing is what let the task
//! pass before and red the next batch again. The marks live in the task's directory, one
//! `suite<TAB>batch` line each, and go when a test step of the task is green.

use std::path::Path;

/// The file in a task's directory.
pub const FILE: &str = "blamed-whole.txt";

/// The suites marked for the task's next test step, with the batch that blamed it.
pub fn marked(dir: &Path) -> Vec<(String, u64)> {
    std::fs::read_to_string(dir.join(FILE))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (s, b) = l.split_once('\t')?;
            Some((s.to_string(), b.trim().parse().ok()?))
        })
        .collect()
}

/// The batch that blamed the task for `suite`, if it is marked.
pub fn batch_of(dir: &Path, suite: &str) -> Option<u64> {
    marked(dir)
        .into_iter()
        .find(|(s, _)| s == suite)
        .map(|(_, b)| b)
}

/// Mark `suites` for the task, keeping what other suites were marked.
pub fn record<'a>(dir: &Path, suites: impl IntoIterator<Item = &'a String>, batch: u64) {
    let mut all = marked(dir);
    for s in suites {
        all.retain(|(o, _)| o != s);
        all.push((s.clone(), batch));
    }
    if all.is_empty() {
        return;
    }
    let _ = std::fs::create_dir_all(dir);
    let text: String = all.iter().map(|(s, b)| format!("{s}\t{b}\n")).collect();
    let _ = std::fs::write(dir.join(FILE), text);
}

/// Forget every mark: a green test step ran them whole.
pub fn clear(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(FILE));
}

/// The note a suite run whole for this reason carries.
pub fn note(suite: &str, batch: u64) -> String {
    format!("{suite}: run whole: landing batch #{batch} found it red with this task alone")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_round_trip_and_clear() {
        let d = std::env::temp_dir().join(format!("bw-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        record(&d, [&"a".to_string(), &"b".to_string()], 7);
        record(&d, [&"a".to_string()], 9);
        assert_eq!(batch_of(&d, "a"), Some(9));
        assert_eq!(batch_of(&d, "b"), Some(7));
        assert_eq!(batch_of(&d, "c"), None);
        clear(&d);
        assert!(marked(&d).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
