// SPDX-License-Identifier: GPL-3.0-or-later

//! Owner steps on decision-card options (task 1622): a card whose recommended option carries
//! steps on a registered node shows them in the task view; a steps chat's agent revises them with
//! `revise_steps` (a new version, the card's hash unchanged); the answer's `steps_run` reaches the
//! resumed agent as a note naming the revised version. MASON runs none of the commands.

use crate::support;
use mason_adapter_api::card;
use mason_core::*;
use mason_daemon::{attention, ownersteps, Daemon};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::*;

fn step(host: &str, run: &str) -> Value {
    json!({"host": host, "dir": "/tmp", "run": run, "why": "the relay must be up", "expect": "prints ok"})
}

fn steps_card(hosts: [&str; 2]) -> Value {
    json!({
        "ask": "How should the relay on marmot be fixed?",
        "why": "Only the owner can reach the keychain on that machine.",
        "options": [
            {"label": "Restart the relay on marmot and unlock the keychain", "recommended": true,
             "owner_steps": [step(hosts[0], "security unlock-keychain login.keychain"),
                             step(hosts[1], "launchctl kickstart -k gui/501/relay")]},
            {"label": "Leave the relay down for now"}
        ],
        "evidence": ["relay log: keychain locked"]
    })
}

fn revision() -> Value {
    json!({"option": 1, "why": "the label is login.keychain-db on this machine", "steps": [
        step("marmot", "security unlock-keychain login.keychain-db"),
        step("marmot", "launchctl kickstart -k gui/501/relay"),
        step("coordinator", "mason node doctor marmot")]})
}

fn world(script_steps: Vec<Value>) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"steps": {
            "explore": [explore_turn()],
            "develop": script_steps,
            "steps": [[{"call": {"tool": "revise_steps", "args": revision()}}]],
        }}),
    );
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    d.store
        .put_node(
            &mason_store::NodeRow {
                nid: "n1".into(),
                name: "marmot".into(),
                host: "127.0.0.1".into(),
                port: 1,
                fingerprint: "f".into(),
                paired_at: 1,
            },
            false,
        )
        .unwrap();
    (s, d)
}

fn ask(card: Value) -> Value {
    json!([{"call": {"tool": "ask", "args": card}}])
}

fn file_it(d: &Arc<Daemon>) -> TaskId {
    file_task_as(
        d,
        "Needs steps",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    )
}

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !f() {
        assert!(Instant::now() < end, "gave up waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn steps_show_in_the_task_view_are_revised_in_a_chat_and_reach_the_agent_in_the_answer() {
    let (_s, d) = world(vec![ask(steps_card(["marmot", "marmot"])), develop_turn()]);
    let t = file_it(&d);
    wait_state(&d, t, State::NeedsAttention, 60);
    let (c, h) = attention::card_of(&d, &task_of(&d, t)).expect("a card");
    assert_eq!(c.origin, card::Origin::Agent, "{:?}", c.problems);
    assert_eq!(c.options[0].owner_steps.len(), 2);

    // The task view shows them, at version 0.
    let v = attention::card_json_for(&d, t, &c, &h);
    assert_eq!(v["options"][0]["owner_steps"][0]["host"], "marmot");
    assert_eq!(v["options"][0]["steps_version"], 0);
    assert!(v["options"][1].get("owner_steps").is_none());

    // The chat opens on the option that has steps, and not on one that has none.
    assert_eq!(
        ownersteps::open_session(&d, t, 2, "brian").unwrap_err().0,
        409
    );
    let opened = ownersteps::open_session(&d, t, 1, "brian").unwrap();
    let sid = opened["session"]["id"].as_u64().unwrap();
    assert_eq!(opened["session"]["kind"], "steps");
    let again = ownersteps::open_session(&d, t, 1, "brian").unwrap();
    assert_eq!(again["session"]["id"].as_u64().unwrap(), sid);

    // The owner writes; the agent revises the steps.
    mason_daemon::usersession::post(&d, sid, "the keychain file is login.keychain-db", "brian")
        .unwrap();
    until("the revision", || {
        d.store
            .owner_messages(sid, 0)
            .unwrap()
            .iter()
            .any(|m| m.text.contains("steps revised: option 1 is now version 1"))
    });
    // The card is the same card: the same hash, so the waiting answer is not invalidated.
    let (_, h2) = attention::card_of(&d, &task_of(&d, t)).unwrap();
    assert_eq!(h, h2);
    let v = attention::card_json_for(&d, t, &c, &h);
    assert_eq!(v["options"][0]["steps_version"], 1);
    assert_eq!(v["options"][0]["owner_steps"].as_array().unwrap().len(), 3);
    assert!(v["options"][0]["owner_steps"][0]["run"]
        .as_str()
        .unwrap()
        .contains("login.keychain-db"));

    // A steps_run naming a version that does not exist, or a bad status, is refused.
    let bad = json!({"version": 5, "steps": []});
    assert_eq!(
        attention::answer_with_steps(&d, t, "1", &h, "brian", None, Some(&bad))
            .unwrap_err()
            .0,
        400
    );
    let bad = json!({"version": 1, "steps": [{"status": "maybe"}]});
    assert!(attention::answer_with_steps(&d, t, "1", &h, "brian", None, Some(&bad)).is_err());

    // The answer says what was run; the resumed agent is told.
    let run = json!({"version": 1, "steps": [
        {"status": "done"},
        {"status": "changed", "note": "had to use sudo"},
        {"status": "skipped", "note": "marmot was already up"}]});
    attention::answer_with_steps(&d, t, "1", &h, "brian", None, Some(&run)).unwrap();
    wait_state(&d, t, State::Landed, 90);
    let notes = std::fs::read_to_string(d.cfg.task_dir(t.0).join("decisions.txt")).unwrap();
    assert!(
        notes.contains("Owner steps run (option 1, version 1"),
        "{notes}"
    );
    assert!(notes.contains(&format!("steps session #{sid}")), "{notes}");
    assert!(
        notes.contains("changed. Owner's note: had to use sudo"),
        "{notes}"
    );
    assert!(notes.contains("skipped."), "{notes}");
    // The chat ended with the question.
    assert_eq!(d.store.owner_session(sid).unwrap().unwrap().state, "ended");
}

#[test]
fn an_unknown_host_is_a_problem_the_agent_is_told_about_and_the_card_still_arrives() {
    let (_s, d) = world(vec![ask(steps_card(["nowhere", "any"])), develop_turn()]);
    let t = file_it(&d);
    wait_state(&d, t, State::NeedsAttention, 60);
    let (c, _) = attention::card_of(&d, &task_of(&d, t)).expect("a card");
    assert_eq!(c.origin, card::Origin::Fallback);
    assert!(
        c.problems
            .iter()
            .any(|p| p.contains("unknown host \"nowhere\"")),
        "{:?}",
        c.problems
    );
    // The fallback keeps the steps.
    assert_eq!(c.options[0].owner_steps.len(), 2);
    let logs = mason_daemon::http::render_logs(&d, t.0);
    assert!(logs.contains("unknown host \"nowhere\""), "{logs}");
}

#[test]
fn a_revision_with_an_unknown_host_is_refused_and_stores_nothing() {
    let (_s, d) = world(vec![ask(steps_card(["marmot", "any"])), develop_turn()]);
    let t = file_it(&d);
    wait_state(&d, t, State::NeedsAttention, 60);
    let (c, h) = attention::card_of(&d, &task_of(&d, t)).unwrap();
    let sid = ownersteps::open_session(&d, t, 1, "brian").unwrap()["session"]["id"]
        .as_u64()
        .unwrap();
    let mut args = revision();
    args["steps"][0]["host"] = json!("ghost");
    let e = ownersteps::revise(&d, sid, &args).unwrap_err();
    assert!(e.contains("ghost"), "{e}");
    args["option"] = json!(2);
    args["steps"][0]["host"] = json!("marmot");
    assert!(ownersteps::revise(&d, sid, &args).is_err());
    assert!(d.store.step_versions(t.0, &h).unwrap().is_empty());
    assert_eq!(ownersteps::current(&d, t, &h, &c, 1).unwrap().version, 0);
}

fn branch_card(extra: Value) -> Value {
    let mut s = json!({"host": "marmot", "run": "git fetch origin && git checkout mason/scratch/t0",
                       "why": "run the failing test there"});
    for (k, v) in extra.as_object().unwrap() {
        s[k] = v.clone();
    }
    json!({
        "ask": "Should the failing test be run on marmot?",
        "why": "Only the owner can reach that machine.",
        "options": [
            {"label": "Run the test on marmot and report", "recommended": true, "owner_steps": [s]},
            {"label": "Skip the check"}
        ],
        "evidence": ["the test fails only there"]
    })
}

#[test]
fn a_node_step_without_dir_and_expect_is_refused_and_a_complete_one_pushes_the_task_branch() {
    // The first card has neither; the agent is told both and the card is rebuilt.
    let (s, d) = world(vec![ask(branch_card(json!({}))), develop_turn()]);
    let t = file_it(&d);
    assert_eq!(t.0, 0);
    wait_state(&d, t, State::NeedsAttention, 60);
    let (c, _) = attention::card_of(&d, &task_of(&d, t)).expect("a card");
    assert_eq!(c.origin, card::Origin::Fallback);
    assert!(
        c.problems.iter().any(|p| p.contains(".dir: required")),
        "{:?}",
        c.problems
    );
    assert!(
        c.problems.iter().any(|p| p.contains(".expect: required")),
        "{:?}",
        c.problems
    );
    // Nothing was pushed for a card that was refused.
    let heads = sh(
        &s.origin,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    );
    assert!(!heads.contains("mason/scratch/t0"), "{heads}");

    // A corrected card is accepted, and the branch is on the remote.
    let (s, d) = world(vec![
        ask(branch_card(
            json!({"dir": "~/git/scratch", "expect": "test passes; else paste the output"}),
        )),
        develop_turn(),
    ]);
    let t = file_it(&d);
    wait_state(&d, t, State::NeedsAttention, 60);
    let (c, _) = attention::card_of(&d, &task_of(&d, t)).expect("a card");
    assert_eq!(c.origin, card::Origin::Agent, "{:?}", c.problems);
    let heads = sh(
        &s.origin,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    );
    assert!(heads.contains("mason/scratch/t0"), "{heads}");
}

#[test]
fn a_coordinator_step_naming_the_task_branch_pushes_it() {
    for host in ["coordinator", "any"] {
        let (s, d) = world(vec![
            ask(branch_card(json!({"host": host}))),
            develop_turn(),
        ]);
        let t = file_it(&d);
        assert_eq!(t.0, 0);
        wait_state(&d, t, State::NeedsAttention, 60);
        let (c, _) = attention::card_of(&d, &task_of(&d, t)).expect("a card");
        assert_eq!(c.origin, card::Origin::Agent, "{host}: {:?}", c.problems);
        let heads = sh(
            &s.origin,
            &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
        );
        assert!(heads.contains("mason/scratch/t0"), "{host}: {heads}");
    }
}

#[test]
fn a_coordinator_step_is_refused_when_the_task_branch_cannot_be_pushed() {
    let (s, d) = world(vec![
        ask(branch_card(json!({"host": "coordinator"}))),
        develop_turn(),
    ]);
    // Fetches still work; only the push finds no remote.
    let gone = s.root.path().join("gone.git");
    sh(
        &s.repo,
        &["config", "remote.origin.pushurl", gone.to_str().unwrap()],
    );
    let t = file_it(&d);
    wait_state(&d, t, State::NeedsAttention, 60);
    let (c, _) = attention::card_of(&d, &task_of(&d, t)).expect("a card");
    assert_eq!(c.origin, card::Origin::Fallback);
    assert!(
        c.problems
            .iter()
            .any(|p| p.contains("branch not on the remote")),
        "{:?}",
        c.problems
    );
}
