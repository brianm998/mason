// SPDX-License-Identifier: GPL-3.0-or-later

use mason_protocol::{RedTest, SplitNode};
use serde_json::Value;

pub(crate) fn lines(batch: &Value) -> Vec<String> {
    let tests: Vec<RedTest> =
        serde_json::from_value(batch["red_tests"].clone()).unwrap_or_default();
    let splits: Vec<SplitNode> =
        serde_json::from_value(batch["splits"].clone()).unwrap_or_default();
    tests.iter().map(|test| line(test, &splits)).collect()
}

fn line(test: &RedTest, splits: &[SplitNode]) -> String {
    let rerun = match (test.rerun.as_str(), test.outcome.as_str()) {
        (_, "flaky") => "passed on rerun",
        ("reproduced", _) => "real",
        ("passed", _) => "passed on rerun",
        _ => "not rerun",
    };
    let base = match test.base.as_str() {
        _ if !test.base_verdict.is_empty() => test.base_verdict.as_str(),
        "red" => "red at the base",
        "green" => "green at the base",
        "red_different" => "different failure at the base",
        _ => "not run at the base",
    };
    let outcome = match test.outcome.as_str() {
        "excused" => "excused (base red)".into(),
        "flaky" => "flaky (left)".into(),
        "parked" => {
            let tasks = test
                .parked_tasks
                .iter()
                .map(|id| format!("#{id}"))
                .collect::<Vec<_>>();
            let proof = test
                .reproduced_by
                .iter()
                .filter(|s| s.reproduced)
                .find_map(|s| {
                    let split = splits.get(s.split as usize)?;
                    (split.tasks.len() == 1 && test.parked_tasks == split.tasks)
                        .then(|| format!(" (split {} reproduced it alone)", s.split + 1))
                })
                .unwrap_or_default();
            format!("pinned on {}{proof}", tasks.join(", "))
        }
        _ => "unresolved".into(),
    };
    let name = test.name.replace(['\n', '\r'], " ");
    format!("{name} — {rerun}, {base}, {outcome} [{}]", test.suite)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_daemons_base_verdict_is_printed() {
        let mut test = RedTest {
            suite: "u".into(),
            name: "t".into(),
            base: "not_run".into(),
            ..Default::default()
        };
        assert!(line(&test, &[]).contains("not run at the base"));
        test.base_verdict = "known in another batch (#4)".into();
        assert_eq!(
            line(&test, &[]),
            "t — not rerun, known in another batch (#4), unresolved [u]"
        );
    }
}
