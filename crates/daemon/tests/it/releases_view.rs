// SPDX-License-Identifier: GPL-3.0-or-later

//! The Releases and Release views (#1690): five scripted cases, each folded from events with
//! fixed times, built into views and compared with the goldens in `schemas/golden/releases/`.
//! The goldens are reviewed by hand and no test writes them. No daemon, git or network is
//! involved: the views read a world and a snapshot.

use mason_core::*;
use mason_daemon::releases::accounting::{ProjectSnap, Snap};
use mason_daemon::releases::view::{release_view, releases_view};
use mason_engine::{reduce_in_place, World};
use mason_protocol::{
    decode_server, encode_server, server_message, view::Body, Encoding, ServerMessage, View,
    ViewUpdate,
};
use mason_releases::accounting::{Account, Group, Landed, Placement, Waiter};
use mason_releases::{plan, Facts, Record};
use serde_json::Value;
use std::collections::BTreeMap;

const TRAIN: &str = r#"# SPDX-License-Identifier: GPL-3.0-or-later
schema = 1

[[train]]
name = "scratch"
tag = "v{version}-{build}"
provider = "script"

[train.build]
input = "BUILD"

[train.script]
command = "scripts/release.sh"
"#;

const PID: ProjectId = ProjectId(1);

fn fold(w: &mut World, at: u64, kind: EventKind) {
    reduce_in_place(
        w,
        &Event {
            at: Timestamp(at),
            kind,
        },
    )
    .unwrap();
}

fn world() -> World {
    let mut w = World::new();
    fold(
        &mut w,
        100,
        EventKind::ProjectRegistered {
            project: PID,
            name: "app".into(),
        },
    );
    w
}

fn create(w: &mut World, at: u64, version: &str, build: u64) {
    fold(
        w,
        at,
        EventKind::ReleaseBuildCreated {
            project: PID,
            train: "scratch".into(),
            build,
            version: version.into(),
            tag: format!("v{version}-{build}"),
            base_sha: "abc1234".into(),
            trigger: "owner".into(),
            previous_build: build.checked_sub(1).filter(|b| *b > 0),
            last_public: None,
            landed: 2,
            incoming: 1,
            log_path: String::new(),
        },
    );
}

fn step(w: &mut World, build: u64, name: &str, from: u64, to: Option<(u64, Option<&str>)>) {
    let (project, train, step) = (PID, "scratch".to_string(), name.to_string());
    fold(
        w,
        from,
        EventKind::ReleaseStepStarted {
            project,
            train: train.clone(),
            build,
            step: step.clone(),
        },
    );
    match to {
        Some((at, None)) => fold(
            w,
            at,
            EventKind::ReleaseStepDone {
                project,
                train,
                build,
                step,
            },
        ),
        Some((at, Some(reason))) => fold(
            w,
            at,
            EventKind::ReleaseStepFailed {
                project,
                train,
                build,
                step,
                reason: reason.into(),
            },
        ),
        None => {}
    }
}

fn outcome(w: &mut World, at: u64, build: u64, o: ReleaseOutcome, errors: &[&str]) {
    fold(
        w,
        at,
        EventKind::ReleaseOutcomeRecorded {
            project: PID,
            train: "scratch".into(),
            build,
            outcome: o,
            errors: errors.iter().map(|s| s.to_string()).collect(),
        },
    );
}

fn visible(w: &mut World, at: u64, build: u64, v: ReleaseVisibility) {
    fold(
        w,
        at,
        EventKind::ReleaseVisibilityChanged {
            project: PID,
            train: "scratch".into(),
            build,
            visibility: v,
            observed: String::new(),
        },
    );
}

/// Build 1: 1.0.0, ready and public.
fn first_public(w: &mut World) {
    create(w, 1000, "1.0.0", 1);
    outcome(w, 2000, 1, ReleaseOutcome::Ready, &[]);
    visible(w, 3000, 1, ReleaseVisibility::Public);
}

fn snapshot(w: &World, tags: &[&str], account: Account, build_tag: &str) -> ProjectSnap {
    let cfg = mason_releases::parse(TRAIN).unwrap();
    let train = cfg.train("scratch").unwrap();
    let tags: Vec<String> = tags.iter().map(|t| t.to_string()).collect();
    let facts = Facts {
        remote_tags: tags.clone(),
        local_tags: tags,
        records: w
            .releases
            .values()
            .map(|r| Record {
                tag: r.tag.clone(),
                version: r.version.clone(),
                build: r.build,
                public: matches!(
                    r.visibility,
                    ReleaseVisibility::Public | ReleaseVisibility::Superseded
                ),
            })
            .collect(),
        ..Default::default()
    };
    let p = plan(train, &facts);
    let mut trains = BTreeMap::new();
    trains.insert(
        "scratch".to_string(),
        Snap {
            public_tag: p.last_public.as_ref().map(|e| e.tag.clone()),
            build_tag: Some(build_tag.to_string()),
            account,
            plan: Some(p),
        },
    );
    ProjectSnap {
        trains,
        error: None,
        ..Default::default()
    }
}

fn landed(tasks: &[u64]) -> Landed {
    Landed {
        tasks: tasks.to_vec(),
        untasked: vec![],
    }
}

/// The five cases: the views of each, as the golden names them.
fn cases() -> Vec<(&'static str, Vec<View>)> {
    let wrap = |releases: mason_protocol::ReleasesView,
                release: Option<mason_protocol::ReleaseView>| {
        let mut v = vec![View {
            body: Some(Body::Releases(releases)),
        }];
        v.extend(release.map(|r| View {
            body: Some(Body::Release(r)),
        }));
        v
    };
    let mut out = vec![];

    // 1. A project with no release.toml.
    let w = world();
    out.push((
        "unconfigured",
        wrap(releases_view(&w, "app", Some(ProjectSnap::default())), None),
    ));

    // 2. An idle train: one public build and two drafts.
    let mut w = world();
    first_public(&mut w);
    create(&mut w, 10_000, "1.0.1", 2);
    outcome(&mut w, 11_000, 2, ReleaseOutcome::Ready, &[]);
    create(&mut w, 20_000, "1.0.2", 3);
    outcome(&mut w, 21_000, 3, ReleaseOutcome::Ready, &[]);
    let snap = snapshot(
        &w,
        &["v1.0.0-1", "v1.0.1-2", "v1.0.2-3"],
        Account {
            since_public: landed(&[91, 101]),
            since_build: landed(&[101]),
            in_flight: vec![7, 8],
            waiting: vec![Waiter {
                task: 9,
                group: Group::Decision,
                chain: vec![],
                placement: Placement::default(),
            }],
        },
        "v1.0.2-3",
    );
    out.push((
        "idle-train",
        wrap(
            releases_view(&w, "app", Some(snap)),
            Some(release_view(&w, 3, 50_000)),
        ),
    ));

    // 3. A running build.
    let mut w = world();
    first_public(&mut w);
    create(&mut w, 30_000, "1.1.0", 2);
    step(&mut w, 2, "releasable", 30_100, Some((30_900, None)));
    step(&mut w, 2, "gate", 31_000, Some((32_000, None)));
    step(&mut w, 2, "build", 40_000, None);
    fold(
        &mut w,
        40_500,
        EventKind::ReleaseProviderRunAttached {
            project: PID,
            train: "scratch".into(),
            build: 2,
            step: "build".into(),
            provider: "github".into(),
            run_id: "123".into(),
            url: "https://example.com/runs/123".into(),
        },
    );
    let snap = snapshot(
        &w,
        &["v1.0.0-1", "v1.1.0-2"],
        Account {
            since_public: landed(&[5, 6]),
            ..Default::default()
        },
        "v1.1.0-2",
    );
    out.push((
        "running",
        wrap(
            releases_view(&w, "app", Some(snap)),
            Some(release_view(&w, 2, 45_000)),
        ),
    ));

    // 4. A build that failed before anything was uploaded: its tag is gone.
    let mut w = world();
    first_public(&mut w);
    create(&mut w, 30_000, "1.1.0", 2);
    step(&mut w, 2, "releasable", 30_100, Some((30_900, None)));
    step(
        &mut w,
        2,
        "gate",
        31_000,
        Some((32_000, Some("the base is red"))),
    );
    outcome(
        &mut w,
        32_050,
        2,
        ReleaseOutcome::FailedBeforeUpload,
        &["gate: the base is red"],
    );
    visible(&mut w, 32_100, 2, ReleaseVisibility::Failed);
    let snap = snapshot(
        &w,
        &["v1.0.0-1"],
        Account {
            since_public: landed(&[5]),
            since_build: landed(&[5]),
            ..Default::default()
        },
        "v1.0.0-1",
    );
    out.push((
        "failed-before-upload",
        wrap(
            releases_view(&w, "app", Some(snap)),
            Some(release_view(&w, 2, 60_000)),
        ),
    ));

    // 5. A build that failed after an upload started: its tag and draft stay.
    let mut w = world();
    first_public(&mut w);
    create(&mut w, 30_000, "1.1.0", 2);
    step(&mut w, 2, "releasable", 30_100, Some((30_900, None)));
    step(&mut w, 2, "gate", 31_000, Some((32_000, None)));
    step(
        &mut w,
        2,
        "build",
        40_000,
        Some((50_000, Some("the ios job failed after its upload"))),
    );
    fold(
        &mut w,
        40_500,
        EventKind::ReleaseProviderRunAttached {
            project: PID,
            train: "scratch".into(),
            build: 2,
            step: "build".into(),
            provider: "github".into(),
            run_id: "123".into(),
            url: "https://example.com/runs/123".into(),
        },
    );
    fold(
        &mut w,
        49_000,
        EventKind::ReleaseArtifactRecorded {
            project: PID,
            train: "scratch".into(),
            build: 2,
            name: "app.ipa".into(),
            location: "testflight".into(),
        },
    );
    outcome(
        &mut w,
        50_050,
        2,
        ReleaseOutcome::FailedAfterUpload,
        &["build: the ios job failed after its upload"],
    );
    visible(&mut w, 50_100, 2, ReleaseVisibility::Failed);
    let snap = snapshot(
        &w,
        &["v1.0.0-1", "v1.1.0-2"],
        Account {
            since_public: landed(&[5]),
            since_build: landed(&[5]),
            ..Default::default()
        },
        "v1.0.0-1",
    );
    out.push((
        "failed-after-upload",
        wrap(
            releases_view(&w, "app", Some(snap)),
            Some(release_view(&w, 2, 60_000)),
        ),
    ));
    out
}

fn golden(name: &str) -> Value {
    let path = format!(
        "{}/../../schemas/golden/releases/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn json_of(views: &[View]) -> Value {
    let mut m = serde_json::Map::new();
    for v in views {
        let (key, val) = match &v.body {
            Some(Body::Releases(_)) => ("releases", serde_json::to_value(v).unwrap()),
            Some(Body::Release(_)) => ("release", serde_json::to_value(v).unwrap()),
            _ => unreachable!(),
        };
        m.insert(key.into(), val);
    }
    Value::Object(m)
}

#[test]
fn five_cases_match_goldens() {
    for (name, views) in cases() {
        assert_eq!(
            json_of(&views),
            golden(name),
            "the {name} views differ from schemas/golden/releases/{name}.json"
        );
    }
}

/// Task 3758: every build has a draft on GitHub, but only a ready one is offered for publishing.
#[test]
fn only_ready_builds_are_drafts() {
    use ReleaseOutcome::*;
    let mut w = world();
    create(&mut w, 1_000, "1.0.0", 1);
    outcome(&mut w, 1_100, 1, Ready, &[]);
    let not_ready = [
        Some(FailedBeforeUpload),
        Some(FailedAfterUpload),
        Some(Unconfirmed),
        Some(Cancelled),
        None,
    ];
    for (i, o) in not_ready.into_iter().enumerate() {
        let build = i as u64 + 2;
        create(&mut w, build * 1_000, "1.0.1", build);
        if let Some(o) = o {
            outcome(&mut w, build * 1_000 + 100, build, o, &[]);
        }
    }
    let drafts = |w: &World| {
        let tags = ["v1.0.0-1"];
        let snap = snapshot(w, &tags, Account::default(), "v1.0.0-1");
        let t = releases_view(w, "app", Some(snap)).trains.remove(0);
        let d = t.drafts.unwrap();
        (d.count, d.newest_build)
    };
    assert_eq!(drafts(&w), (1, 1));
    visible(&mut w, 9_000, 1, ReleaseVisibility::Discarded);
    assert_eq!(drafts(&w), (0, 0));
}

#[test]
fn goldens_round_trip() {
    for (name, _) in cases() {
        let g = golden(name);
        for (_, val) in g.as_object().unwrap() {
            let v: View = serde_json::from_value(val.clone()).unwrap();
            assert_eq!(&serde_json::to_value(&v).unwrap(), val, "{name}: json");
            let m = ServerMessage {
                body: Some(server_message::Body::View(ViewUpdate {
                    seq: 1,
                    view: Some(v.clone()),
                })),
            };
            let bytes = encode_server(&m, Encoding::Protobuf);
            assert_eq!(
                decode_server(&bytes, Encoding::Protobuf).unwrap(),
                m,
                "{name}: protobuf"
            );
        }
    }
}
