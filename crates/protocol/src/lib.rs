// SPDX-License-Identifier: GPL-3.0-or-later

//! The client protocol (Part 16). The messages are generated from
//! `schemas/mason.proto`; this crate adds the two encodings a peer speaks
//! (protobuf binary and the proto3 JSON mapping) and the protocol's constants.

#![allow(clippy::all)]

pub mod v1 {
    include!(concat!(env!("OUT_DIR"), "/mason.v1.rs"));
    include!(concat!(env!("OUT_DIR"), "/mason.v1.serde.rs"));
}

pub use v1::*;

pub mod client;

use prost::Message;

/// The protocol version this build speaks.
pub const PROTOCOL: u32 = 2;

/// The oldest client protocol this build still serves: current and previous, so
/// that a daemon and its monitors need not update at the same moment.
pub const MIN_PROTOCOL: u32 = if PROTOCOL > 1 { PROTOCOL - 1 } else { 1 };

/// May a client that speaks `v` connect?
pub fn accepts(v: u32) -> bool {
    (MIN_PROTOCOL..=PROTOCOL).contains(&v)
}

/// Frames are binary protobuf, or text in the proto3 JSON mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Protobuf,
    Json,
}

pub fn encode_server(m: &ServerMessage, e: Encoding) -> Vec<u8> {
    match e {
        Encoding::Protobuf => m.encode_to_vec(),
        Encoding::Json => serde_json::to_vec(m).expect("a message serializes"),
    }
}

pub fn decode_client(bytes: &[u8], e: Encoding) -> Result<ClientMessage, String> {
    match e {
        Encoding::Protobuf => ClientMessage::decode(bytes).map_err(|x| x.to_string()),
        Encoding::Json => serde_json::from_slice(bytes).map_err(|x| x.to_string()),
    }
}

pub fn encode_client(m: &ClientMessage, e: Encoding) -> Vec<u8> {
    match e {
        Encoding::Protobuf => m.encode_to_vec(),
        Encoding::Json => serde_json::to_vec(m).expect("a message serializes"),
    }
}

pub fn decode_server(bytes: &[u8], e: Encoding) -> Result<ServerMessage, String> {
    match e {
        Encoding::Protobuf => ServerMessage::decode(bytes).map_err(|x| x.to_string()),
        Encoding::Json => serde_json::from_slice(bytes).map_err(|x| x.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_and_previous_are_served_and_older_or_newer_are_not() {
        assert!(accepts(PROTOCOL));
        assert!(!accepts(0));
        assert!(!accepts(PROTOCOL + 1));
        assert!(MIN_PROTOCOL <= PROTOCOL && PROTOCOL - MIN_PROTOCOL <= 1);
    }

    #[test]
    fn a_hello_round_trips_in_both_encodings() {
        let m = ClientMessage {
            body: Some(client_message::Body::Hello(Hello {
                protocol: PROTOCOL,
                last_seq: 41,
                client: "test".into(),
                token: String::new(),
                commands_only: false,
                client_version: "abc123".into(),
                actor: "brian".into(),
            })),
        };
        for e in [Encoding::Protobuf, Encoding::Json] {
            let bytes = encode_client(&m, e);
            assert_eq!(decode_client(&bytes, e).unwrap(), m, "{e:?}");
        }
    }

    #[test]
    fn json_uses_the_protobuf_mapping() {
        let m = ServerMessage {
            body: Some(server_message::Body::Welcome(Welcome {
                protocol: 1,
                seq: 7,
                resume: ResumeKind::Events as i32,
                daemon: "masond".into(),
                demo: false,
                version: "dev".into(),
                min_protocol: MIN_PROTOCOL,
                owner: true,
                now_ms: 5,
                role: String::new(),
            })),
        };
        let text = String::from_utf8(encode_server(&m, Encoding::Json)).unwrap();
        // proto3 JSON: camelCase names, enums by name, 64-bit integers as strings.
        assert!(text.contains("\"welcome\""), "{text}");
        assert!(text.contains("\"resume\":\"EVENTS\""), "{text}");
        assert!(text.contains("\"seq\":\"7\""), "{text}");
    }

    /// #2657: the landing steps on a batch line, a batch page and a landing task survive both
    /// encodings, and a line without them reads as one with none.
    #[test]
    fn the_landing_step_fields_round_trip() {
        use prost::Message;
        let step = |id: &str, state: &str, round: u32| BatchStep {
            id: id.into(),
            name: id.into(),
            state: state.into(),
            entered_ms: 5,
            left_ms: 9,
            round,
            outcome: "interrupted".into(),
        };
        let line = BatchLine {
            id: 4,
            current_step: Some(BatchCurrentStep {
                id: "suites".into(),
                name: "suites".into(),
                index: 4,
                total: 6,
                round: 2,
                entered_ms: 77,
                waiting: "a node".into(),
                progress: Some(BatchProgress {
                    done: 2,
                    total: 5,
                    unit: "suites".into(),
                    approximate: true,
                }),
                detail: "suite 3 of 5".into(),
                typical_ms: 90_000,
            }),
            stuck_step: "suites".into(),
            verify_round: 2,
            round_limit: 9,
            steps: vec![step("forming", "done", 1), step("lint", "skipped", 0)],
            ..Default::default()
        };
        let detail = BatchDetail {
            batch: Some(line.clone()),
            steps: vec![step("merging", "done", 1), step("merging", "current", 2)],
            ..Default::default()
        };
        let task = TaskLanding {
            task: 3,
            step_id: "queued".into(),
            step_name: "queued".into(),
            ..Default::default()
        };
        assert_eq!(
            BatchLine::decode(line.encode_to_vec().as_slice()).unwrap(),
            line
        );
        assert_eq!(
            BatchDetail::decode(detail.encode_to_vec().as_slice()).unwrap(),
            detail
        );
        assert_eq!(
            TaskLanding::decode(task.encode_to_vec().as_slice()).unwrap(),
            task
        );
        let json = serde_json::to_string(&detail).unwrap();
        assert!(json.contains("\"currentStep\""), "{json}");
        assert_eq!(serde_json::from_str::<BatchDetail>(&json).unwrap(), detail);
        let json = serde_json::to_string(&task).unwrap();
        assert!(json.contains("\"stepId\":\"queued\""), "{json}");
        assert_eq!(serde_json::from_str::<TaskLanding>(&json).unwrap(), task);
        // An older daemon's line has neither.
        let old = BatchLine::decode(
            BatchLine {
                id: 1,
                ..Default::default()
            }
            .encode_to_vec()
            .as_slice(),
        )
        .unwrap();
        assert!(old.current_step.is_none() && old.steps.is_empty());
    }

    #[test]
    fn a_peer_ignores_fields_it_does_not_know() {
        // A newer server adds field 99 to Pong: an older client still reads it.
        let mut bytes = Pong { nonce: 5 }.encode_to_vec();
        bytes.extend([0xF8, 0x06, 0x01]); // field 111, varint 1
        assert_eq!(Pong::decode(bytes.as_slice()).unwrap().nonce, 5);
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        assert!(decode_client(&[0xFF, 0xFF, 0xFF], Encoding::Protobuf).is_err());
        assert!(decode_client(b"not json", Encoding::Json).is_err());
    }

    #[test]
    fn a_compile_row_carries_its_command_and_an_old_payload_lacks_it() {
        let w = CompileWaiter {
            label: "python3 - <<'EOF' …".into(),
            command: "python3 - <<'EOF'\nprint(1)\nEOF".into(),
            ..Default::default()
        };
        let h = CompileHolder {
            command: "cargo build".into(),
            ..Default::default()
        };
        for e in [Encoding::Protobuf, Encoding::Json] {
            let (bw, bh) = match e {
                Encoding::Protobuf => (w.encode_to_vec(), h.encode_to_vec()),
                Encoding::Json => (
                    serde_json::to_vec(&w).unwrap(),
                    serde_json::to_vec(&h).unwrap(),
                ),
            };
            let (dw, dh): (CompileWaiter, CompileHolder) = match e {
                Encoding::Protobuf => (
                    CompileWaiter::decode(&*bw).unwrap(),
                    CompileHolder::decode(&*bh).unwrap(),
                ),
                Encoding::Json => (
                    serde_json::from_slice(&bw).unwrap(),
                    serde_json::from_slice(&bh).unwrap(),
                ),
            };
            assert_eq!((dw, dh), (w.clone(), h.clone()), "{e:?}");
        }
        // A payload from a daemon before the field existed.
        let old: CompileWaiter = serde_json::from_str(r##"{"label":"#5","position":1}"##).unwrap();
        assert_eq!(old.command, "");
        let old: CompileHolder = serde_json::from_str(r##"{"label":"#5"}"##).unwrap();
        assert_eq!(old.command, "");
    }

    /// A home view and a task page as a client built before #1155 knew them (some fields).
    #[derive(Clone, PartialEq, prost::Message)]
    struct Before {
        #[prost(string, tag = "1")]
        status: String,
    }

    #[test]
    fn task_row_priority_round_trips() {
        use prost::Message;
        let row = TaskRow {
            id: 9,
            priority: "urgent".into(),
            ..Default::default()
        };
        let back = TaskRow::decode(row.encode_to_vec().as_slice()).unwrap();
        assert_eq!(back.priority, "urgent");
        assert_eq!(back, row);
    }

    #[test]
    fn hosts_round_trip_and_an_older_client_skips_them() {
        let run = HostRun {
            task: Some(TaskRow {
                id: 5,
                state: "developing".into(),
                ..Default::default()
            }),
            kind: "check".into(),
            name: "unit".into(),
            host: "node:marmot".into(),
            since_ms: 7,
            url: String::new(),
        };
        let home = HomeView {
            status: "ok".into(),
            hosts: vec![HostView {
                kind: "node".into(),
                name: "marmot".into(),
                status: "accepting".into(),
                runs: vec![run.clone()],
            }],
            ..Default::default()
        };
        let bytes = prost::Message::encode_to_vec(&home);
        assert_eq!(
            <HomeView as prost::Message>::decode(&bytes[..]).unwrap(),
            home
        );
        let json = serde_json::to_vec(&home).unwrap();
        assert_eq!(serde_json::from_slice::<HomeView>(&json).unwrap(), home);
        let old = <Before as prost::Message>::decode(&bytes[..]).unwrap();
        assert_eq!(old.status, "ok");
        let detail = TaskDetailView {
            running_on: vec![run],
            ..Default::default()
        };
        let bytes = prost::Message::encode_to_vec(&detail);
        assert_eq!(
            <TaskDetailView as prost::Message>::decode(&bytes[..]).unwrap(),
            detail
        );
        // The new fields have numbers of their own: 16 on the home view, 25 on the task page.
        assert_eq!(
            &prost::Message::encode_to_vec(&HomeView {
                hosts: vec![HostView::default()],
                ..Default::default()
            })[..],
            [0x82, 0x01, 0x00]
        );
        assert_eq!(
            &prost::Message::encode_to_vec(&TaskDetailView {
                running_on: vec![HostRun::default()],
                ..Default::default()
            })[..],
            [0xca, 0x01, 0x00]
        );
    }

    /// An owner-action checklist (#2249) is field 31 of the task page and round-trips through
    /// both encodings.
    #[test]
    fn owner_action_items_are_field_31_of_the_task_page() {
        let detail = TaskDetailView {
            owner_action: vec![OwnerActionItem {
                name: "KEY".into(),
                scope: "manual".into(),
                status: "cant_verify".into(),
                tick_command: "mason task tick 3 KEY".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let bytes = prost::Message::encode_to_vec(&detail);
        assert_eq!(
            <TaskDetailView as prost::Message>::decode(&bytes[..]).unwrap(),
            detail
        );
        let json = serde_json::to_vec(&detail).unwrap();
        assert_eq!(
            serde_json::from_slice::<TaskDetailView>(&json).unwrap(),
            detail
        );
        assert_eq!(
            &prost::Message::encode_to_vec(&TaskDetailView {
                owner_action: vec![OwnerActionItem::default()],
                ..Default::default()
            })[..],
            [0xfa, 0x01, 0x00]
        );
    }

    /// Owner-action blocks (#2327) are field 10 of an item and the summary is field 32 of the
    /// task page.
    #[test]
    fn owner_action_blocks_and_summary_round_trip() {
        let detail = TaskDetailView {
            owner_action_summary: "why".into(),
            owner_action: vec![OwnerActionItem {
                blocks: vec![OwnerActionBlock {
                    kind: "edit".into(),
                    file: "~/f".into(),
                    text: "x".into(),
                    action: "add".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let bytes = prost::Message::encode_to_vec(&detail);
        assert_eq!(
            <TaskDetailView as prost::Message>::decode(&bytes[..]).unwrap(),
            detail
        );
        let json = serde_json::to_vec(&detail).unwrap();
        assert_eq!(
            serde_json::from_slice::<TaskDetailView>(&json).unwrap(),
            detail
        );
    }

    /// The task health badge (#2206) round-trips through both encodings on a row and a graph
    /// node, and a client that never heard of it skips it.
    #[test]
    fn task_badge_round_trips_on_a_row_and_a_node() {
        let badge = TaskBadge {
            kind: "quiet".into(),
            level: "warn".into(),
            text: "No output for 14 min".into(),
            detail: "Usually quiet for at most 5 min (from 8 past runs).".into(),
            since_ms: 1234,
            also: vec!["slow".into()],
        };
        let node = GraphNode {
            id: 7,
            row: Some(TaskRow {
                id: 7,
                badge: Some(badge.clone()),
                ..Default::default()
            }),
            badge: Some(badge.clone()),
            ..Default::default()
        };
        let bytes = node.encode_to_vec();
        assert_eq!(GraphNode::decode(bytes.as_slice()).unwrap(), node);
        let json = serde_json::to_vec(&node).unwrap();
        assert_eq!(serde_json::from_slice::<GraphNode>(&json).unwrap(), node);
        // Without it the messages are what they were.
        let plain = GraphNode {
            id: 7,
            ..Default::default()
        };
        assert_eq!(
            GraphNode::decode(plain.encode_to_vec().as_slice())
                .unwrap()
                .badge,
            None
        );
    }
}
