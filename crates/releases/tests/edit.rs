// SPDX-License-Identifier: GPL-3.0-or-later

//! The Release tab's edits: each op, the fields fixed once builds exist, private destinations
//! only, and a result that always parses.

use mason_releases::edit::{apply, form, Op, LOCKED_MSG};
use mason_releases::{parse, Destination, NotesStyle, PlayTrack};
use serde_json::json;

const TEXT: &str = include_str!("fixtures/valid-reelvault-trains.toml");
const ONE: &str = include_str!("fixtures/valid-mason.toml");

fn set(train: &str, key: &str, v: serde_json::Value) -> Op {
    Op::Set {
        train: train.into(),
        key: key.into(),
        value: v,
    }
}

#[test]
fn a_field_changes_in_place_and_the_result_parses() {
    let t = apply(
        &set("mason", "notes.style", json!("user-facing")),
        ONE,
        false,
    )
    .unwrap();
    assert_eq!(parse(&t).unwrap().trains[0].notes, NotesStyle::UserFacing);
    let changed = ONE.lines().zip(t.lines()).filter(|(a, b)| a != b).count();
    assert_eq!(changed, 1, "{t}");
    let t = apply(
        &set("mason", "assets.patterns", json!(["a-{version}.zip"])),
        ONE,
        false,
    )
    .unwrap();
    assert_eq!(
        parse(&t).unwrap().trains[0].assets.patterns,
        vec!["a-{version}.zip".to_string()]
    );
    let t = apply(
        &set(
            "mason",
            "github.workflows",
            json!([{"file": ".github/workflows/x.yml", "required": false}]),
        ),
        ONE,
        false,
    )
    .unwrap();
    assert!(t.contains("x.yml"), "{t}");
    let t = apply(
        &Op::Unset {
            train: "mason".into(),
            key: "notes.style".into(),
        },
        ONE,
        false,
    )
    .unwrap();
    assert!(!t.contains("style"), "{t}");
}

#[test]
fn tag_version_and_build_placement_are_fixed_once_builds_exist() {
    for (key, v) in [
        ("tag", json!("r{version}-{build}")),
        ("version.scheme", json!("calver")),
        ("build.input", json!("number")),
    ] {
        let e = apply(&set("mason", key, v.clone()), ONE, true).unwrap_err();
        assert!(e[0].contains(LOCKED_MSG), "{key}: {e:?}");
        // The other fields of the file still agree with the new value, or the edit says why not.
        match apply(&set("mason", key, v), ONE, false) {
            Ok(t) => assert!(parse(&t).is_ok(), "{key}: {t}"),
            Err(e) => assert!(!e[0].contains(LOCKED_MSG), "{key}: {e:?}"),
        }
    }
    let t = apply(
        &set("mason", "tag", json!("r{version}-{build}")),
        ONE,
        false,
    )
    .unwrap();
    assert_eq!(parse(&t).unwrap().trains[0].tag, "r{version}-{build}");
    // Other fields stay editable with builds.
    assert!(apply(&set("mason", "notes.style", json!("changelog")), ONE, true).is_ok());
    assert!(apply(&set("mason", "build.floor", json!(5)), ONE, true).is_ok());
}

#[test]
fn only_private_destinations_are_offered() {
    let ok = apply(
        &Op::SetDestinations {
            train: "ios".into(),
            destinations: vec![
                json!({"kind": "github-draft"}),
                json!({"kind": "play", "track": "closed:beta-testers"}),
                json!({"kind": "firebase"}),
            ],
        },
        TEXT,
        true,
    )
    .unwrap();
    let c = parse(&ok).unwrap();
    assert_eq!(
        c.train("ios").unwrap().destinations,
        vec![
            Destination::GithubDraft,
            Destination::Play(PlayTrack::Closed("beta-testers".into())),
            Destination::Firebase
        ]
    );
    for d in [
        json!({"kind": "appstore"}),
        json!({"kind": "publish"}),
        json!({"kind": "play", "track": "production"}),
        json!({"kind": "play", "track": "open"}),
        json!({"kind": "carrier-pigeon"}),
    ] {
        let e = apply(
            &Op::SetDestinations {
                train: "ios".into(),
                destinations: vec![json!({"kind": "github-draft"}), d.clone()],
            },
            TEXT,
            false,
        )
        .unwrap_err();
        assert!(!e.is_empty(), "{d}");
    }
    let e = apply(
        &Op::SetDestinations {
            train: "ios".into(),
            destinations: vec![json!({"kind": "appstore"})],
        },
        TEXT,
        false,
    )
    .unwrap_err();
    assert!(e[0].contains("public"), "{e:?}");
    // Without the private draft the file is refused.
    let e = apply(
        &Op::SetDestinations {
            train: "ios".into(),
            destinations: vec![json!({"kind": "testflight"})],
        },
        TEXT,
        false,
    )
    .unwrap_err();
    assert!(e[0].contains("github-draft"), "{e:?}");
}

#[test]
fn unknown_trains_and_fields_are_refused() {
    assert!(apply(&set("nope", "notes.style", json!("changelog")), ONE, false).is_err());
    let e = apply(&set("mason", "provider", json!("script")), ONE, false).unwrap_err();
    assert!(e[0].contains("not a release setting"), "{e:?}");
    let e = apply(&set("mason", "notes.style", json!("loud")), ONE, false).unwrap_err();
    assert!(e[0].contains("style"), "{e:?}");
}

#[test]
fn the_form_lists_each_train_and_which_have_builds() {
    let f = form(TEXT, &["ios".to_string()]);
    let trains = f["trains"].as_array().unwrap();
    assert_eq!(trains.len(), 3);
    let ios = trains.iter().find(|t| t["name"] == "ios").unwrap();
    assert_eq!(ios["has_builds"], true);
    assert_eq!(ios["destinations"][1]["kind"], "testflight");
    assert_eq!(trains[0]["has_builds"], false);
    assert!(f["kinds"].as_array().unwrap().len() == 5);
    assert_eq!(form("not = [valid", &[])["trains"], json!([]));
}
