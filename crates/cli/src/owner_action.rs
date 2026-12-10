// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason task show`'s checklist of an owner-action task (#2249): one line per item with its
//! status and the command that marks it done, then "N of M done". `mason task tick` prints a
//! refusal the way the task page says it.

use serde_json::Value;

/// The status in a few words.
fn status_word(s: &str) -> &str {
    match s {
        "present" => "present",
        "missing" => "missing",
        "ticked" => "done (ticked)",
        "cant_verify" => "not done",
        _ => "?",
    }
}

/// Done: present, or ticked by the owner.
fn done(i: &Value) -> bool {
    matches!(i["status"].as_str(), Some("present" | "ticked"))
}

/// The checklist lines for `t["owner_action"]`: nothing for any other task.
pub fn lines(t: &Value) -> Vec<String> {
    let items: Vec<&Value> = t["owner_action"].as_array().into_iter().flatten().collect();
    if items.is_empty() {
        return vec![];
    }
    let mut out = vec!["  checklist".to_string()];
    for (n, i) in items.iter().enumerate() {
        let name = i["name"].as_str().unwrap_or("?");
        let scope = i["scope"].as_str().unwrap_or("?");
        let status = status_word(i["status"].as_str().unwrap_or(""));
        let text = i["status_text"].as_str().filter(|s| !s.is_empty());
        let mut l = format!("    {}. {name} ({scope}): {status}", n + 1);
        if let Some(text) = text {
            l.push_str(&format!(" - {text}"));
        }
        if !done(i) {
            if let Some(cmd) = i["tick"].as_str() {
                l.push_str(&format!("; mark done: {cmd}"));
            }
        }
        out.push(l);
    }
    let n_done = items.iter().filter(|i| done(i)).count();
    out.push(format!("  {n_done} of {} done", items.len()));
    out
}

/// What `mason task tick` prints when the daemon refuses: the reason as the task page words
/// it, without the HTTP status.
pub fn refusal(id: u64, item: &str, why: &str) -> String {
    format!("Cannot tick {item} on task #{id}: {why}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_item_has_its_status_and_tick_command_then_the_count() {
        let t = json!({"owner_action": [
            {"name": "SIGNING_KEY", "scope": "repo", "status": "cant_verify",
             "status_text": "can't verify: no token: tick it once it is added",
             "tick": "mason task tick 7 SIGNING_KEY"},
            {"name": "Publish the draft", "scope": "manual", "status": "ticked",
             "status_text": "you marked it done", "tick": "mason task tick 7 'Publish the draft'"},
            {"name": "TEAM", "scope": "var", "status": "missing", "status_text": "",
             "tick": "mason task tick 7 TEAM"}
        ]});
        assert_eq!(
            lines(&t),
            vec![
                "  checklist",
                "    1. SIGNING_KEY (repo): not done - can't verify: no token: tick it once it is \
                 added; mark done: mason task tick 7 SIGNING_KEY",
                "    2. Publish the draft (manual): done (ticked) - you marked it done",
                "    3. TEAM (var): missing; mark done: mason task tick 7 TEAM",
                "  1 of 3 done",
            ]
        );
        assert!(lines(&json!({"title": "a code task"})).is_empty());
    }

    #[test]
    fn a_refusal_reads_as_the_task_page_says_it() {
        assert_eq!(
            refusal(7, "APPLE_TEAM_ID", "APPLE_TEAM_ID is missing and the token can read the names: add it, it is checked again on its own"),
            "Cannot tick APPLE_TEAM_ID on task #7: APPLE_TEAM_ID is missing and the token can read the names: add it, it is checked again on its own"
        );
    }
}
