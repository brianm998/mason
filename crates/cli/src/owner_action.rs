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

/// One typed block (#2327) under its item, indented; an edit names its file.
fn block_lines(b: &Value) -> Vec<String> {
    let s = |k: &str| b[k].as_str().unwrap_or("");
    let ind = "       ";
    let body = |t: &str| -> Vec<String> { t.lines().map(|l| format!("{ind}  {l}")).collect() };
    let mut out = vec![];
    match s("kind") {
        "command" => {
            let mut h = format!("{ind}run");
            if !s("host").is_empty() {
                h.push_str(&format!(" on {}", s("host")));
            }
            if !s("dir").is_empty() {
                h.push_str(&format!(" in {}", s("dir")));
            }
            out.push(format!("{h}:"));
            out.extend(body(s("run")));
        }
        "edit" => {
            out.push(format!("{ind}edit {} ({}):", s("file"), s("action")));
            out.extend(body(s("text")));
        }
        "content" => {
            let l = s("label");
            out.push(format!("{ind}{}:", if l.is_empty() { "copy" } else { l }));
            out.extend(body(s("text")));
        }
        _ => out.extend(s("text").lines().map(|l| format!("{ind}{l}"))),
    }
    out
}

/// The checklist lines for `t["owner_action"]`: nothing for any other task.
pub fn lines(t: &Value) -> Vec<String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    lines_at(t, now)
}

/// [`lines`] as of `now_ms`: during the grace after the last tick it says when the task closes.
pub fn lines_at(t: &Value, now_ms: u64) -> Vec<String> {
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
        if i["can_untick"].as_bool() == Some(true) {
            if let Some(cmd) = i["untick"].as_str() {
                l.push_str(&format!("; undo: {cmd}"));
            }
        }
        out.push(l);
        for b in i["blocks"].as_array().into_iter().flatten() {
            out.extend(block_lines(b));
        }
    }
    let n_done = items.iter().filter(|i| done(i)).count();
    let closes = t["owner_action_closes_at_ms"].as_u64().unwrap_or(0);
    if closes != 0 {
        let s = closes.saturating_sub(now_ms).div_ceil(1000);
        out.push(format!(
            "  all done, closes in {s} s unless you undo a tick (mason task untick <id> <NAME>)"
        ));
    }
    out.push(format!("  {n_done} of {} done", items.len()));
    out
}

/// The closing line (if any) and the "N of M done" line: what `mason task tick` and `untick`
/// print after the change.
pub fn tail(t: &Value) -> Vec<String> {
    let l = lines(t);
    let from = l
        .len()
        .saturating_sub(if l.iter().any(|x| x.contains("closes in")) {
            2
        } else {
            1
        });
    l[from..].iter().map(|x| x.trim().to_string()).collect()
}

/// What `mason task untick` prints when the daemon refuses.
pub fn untick_refusal(id: u64, item: &str, why: &str) -> String {
    format!("Cannot untick {item} on task #{id}: {why}")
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
    fn blocks_print_under_their_item_and_an_edit_names_its_file() {
        let t = json!({"owner_action": [
            {"name": "CFG", "scope": "manual", "status": "cant_verify", "status_text": "",
             "tick": "mason task tick 7 CFG", "blocks": [
                {"kind": "text", "text": "Edit the config, then reload."},
                {"kind": "edit", "file": "~/.config/mason/daemon.toml", "action": "add",
                 "text": "[x]\ny = 1"},
                {"kind": "command", "run": "mason project reload", "host": "this Mac"}]}
        ]});
        let l = lines(&t);
        assert_eq!(l[2], "       Edit the config, then reload.");
        assert_eq!(l[3], "       edit ~/.config/mason/daemon.toml (add):");
        assert_eq!(l[4], "         [x]");
        assert_eq!(l[5], "         y = 1");
        assert_eq!(l[6], "       run on this Mac:");
        assert_eq!(l[7], "         mason project reload");
    }

    #[test]
    fn a_ticked_item_shows_its_undo_and_the_grace_says_when_it_closes() {
        let t = json!({"owner_action_closes_at_ms": 100_000, "owner_action": [
            {"name": "A", "scope": "manual", "status": "ticked", "status_text": "you marked it done",
             "tick": "mason task tick 7 A", "can_untick": true, "untick": "mason task untick 7 A"}
        ]});
        let l = lines_at(&t, 58_500);
        assert!(l[1].ends_with("; undo: mason task untick 7 A"), "{l:?}");
        assert_eq!(
            l[2],
            "  all done, closes in 42 s unless you undo a tick (mason task untick <id> <NAME>)"
        );
        assert_eq!(l[3], "  1 of 1 done");
        let t = json!({"owner_action": t["owner_action"]});
        assert_eq!(lines_at(&t, 0).len(), 3);
    }

    #[test]
    fn a_refusal_reads_as_the_task_page_says_it() {
        assert_eq!(
            refusal(7, "APPLE_TEAM_ID", "APPLE_TEAM_ID is missing and the token can read the names: add it, it is checked again on its own"),
            "Cannot tick APPLE_TEAM_ID on task #7: APPLE_TEAM_ID is missing and the token can read the names: add it, it is checked again on its own"
        );
    }
}
