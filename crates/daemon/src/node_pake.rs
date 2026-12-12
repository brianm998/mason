// SPDX-License-Identifier: GPL-3.0-or-later
//! The key exchange that pairs a coordinator with a node (task 2377).
//!
//! The 8-digit pairing code never crosses the wire. Both sides run SPAKE2 with the code as the
//! password and the two TLS certificate fingerprints as the identities (A: the coordinator's,
//! B: the node's). A relay that sits between them shows its own certificate on each leg, so the
//! identities differ, the two keys differ and both confirmations fail. Each side then proves it
//! holds the key with an HMAC over both identities.
//!
//! Everything here is a pure function over byte strings; the routes live in `node_serve.rs` and
//! the client in `nodes.rs`.

use ring::hmac;
use spake2::{Ed25519Group, Identity, Password, Spake2};

const LABEL_A: &[u8] = b"mason-node-pair A";
const LABEL_B: &[u8] = b"mason-node-pair B";

/// One side's exchange, between sending its message and receiving the other's.
pub struct Exchange {
    state: Spake2<Ed25519Group>,
    id_a: String,
    id_b: String,
}

/// The coordinator's side: the code, its own certificate's fingerprint and the node's.
pub fn start_a(code: &str, id_a: &str, id_b: &str) -> (Exchange, Vec<u8>) {
    let (state, msg) = Spake2::<Ed25519Group>::start_a(
        &Password::new(code.as_bytes()),
        &Identity::new(id_a.as_bytes()),
        &Identity::new(id_b.as_bytes()),
    );
    (Exchange::new(state, id_a, id_b), msg)
}

/// The node's side, with the same identities.
pub fn start_b(code: &str, id_a: &str, id_b: &str) -> (Exchange, Vec<u8>) {
    let (state, msg) = Spake2::<Ed25519Group>::start_b(
        &Password::new(code.as_bytes()),
        &Identity::new(id_a.as_bytes()),
        &Identity::new(id_b.as_bytes()),
    );
    (Exchange::new(state, id_a, id_b), msg)
}

impl Exchange {
    fn new(state: Spake2<Ed25519Group>, id_a: &str, id_b: &str) -> Self {
        Exchange {
            state,
            id_a: id_a.to_string(),
            id_b: id_b.to_string(),
        }
    }

    /// Finish with the other side's message. A malformed message is an error; a wrong code or
    /// other identities give a key that the confirmations then reject.
    pub fn finish(self, their_msg: &[u8]) -> Result<Keyed, String> {
        let key = self
            .state
            .finish(their_msg)
            .map_err(|e| format!("pairing message rejected: {e}"))?;
        Ok(Keyed {
            key,
            id_a: self.id_a,
            id_b: self.id_b,
        })
    }
}

/// A shared key and the identities it was made for.
pub struct Keyed {
    key: Vec<u8>,
    id_a: String,
    id_b: String,
}

impl Keyed {
    fn tag(&self, label: &[u8]) -> Vec<u8> {
        let k = hmac::Key::new(hmac::HMAC_SHA256, &self.key);
        hmac::sign(&k, &self.data(label)).as_ref().to_vec()
    }

    fn data(&self, label: &[u8]) -> Vec<u8> {
        let mut d = label.to_vec();
        d.extend_from_slice(self.id_a.as_bytes());
        d.extend_from_slice(self.id_b.as_bytes());
        d
    }

    fn check(&self, label: &[u8], tag: &[u8]) -> bool {
        let k = hmac::Key::new(hmac::HMAC_SHA256, &self.key);
        hmac::verify(&k, &self.data(label), tag).is_ok()
    }

    /// What the coordinator sends to prove it has the key.
    pub fn confirm_a(&self) -> Vec<u8> {
        self.tag(LABEL_A)
    }

    /// What the node sends back.
    pub fn confirm_b(&self) -> Vec<u8> {
        self.tag(LABEL_B)
    }

    pub fn check_a(&self, tag: &[u8]) -> bool {
        self.check(LABEL_A, tag)
    }

    pub fn check_b(&self, tag: &[u8]) -> bool {
        self.check(LABEL_B, tag)
    }
}

/// A started exchange on the node, waiting for the coordinator's confirmation.
pub struct Session {
    pub id: String,
    pub peer: String,
    pub keyed: Keyed,
    pub name: String,
    pub team: Option<String>,
    pub started_ms: u64,
}

/// The sessions a node has open, keyed by `(peer fingerprint, session id)`. A session is used
/// once: `take` removes it whether or not the confirmation then matches.
#[derive(Default)]
pub struct Sessions {
    list: Vec<Session>,
}

/// The most sessions held at once; each one cost a pairing code, so this is a backstop.
const MAX_SESSIONS: usize = 16;

impl Sessions {
    /// Drop sessions older than `ttl_ms`; the count is how many never finished.
    pub fn expire(&mut self, now_ms: u64, ttl_ms: u64) -> usize {
        let before = self.list.len();
        self.list
            .retain(|s| now_ms.saturating_sub(s.started_ms) < ttl_ms);
        before - self.list.len()
    }

    pub fn insert(&mut self, s: Session) {
        if self.list.len() >= MAX_SESSIONS {
            self.list.remove(0);
        }
        self.list.push(s);
    }

    pub fn take(&mut self, peer: &str, id: &str) -> Option<Session> {
        let i = self
            .list
            .iter()
            .position(|s| s.peer == peer && s.id == id)?;
        Some(self.list.remove(i))
    }
}

/// A random session id.
pub fn new_session_id() -> Result<String, String> {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 16];
    ring::rand::SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| "no randomness available".to_string())?;
    Ok(to_hex(&b))
}

pub fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run both sides; the coordinator thinks the node is `b_seen`, the node thinks the
    /// coordinator is `a_seen`.
    fn run(code_a: &str, code_b: &str, a_ids: (&str, &str), b_ids: (&str, &str)) -> (Keyed, Keyed) {
        let (xa, ma) = start_a(code_a, a_ids.0, a_ids.1);
        let (xb, mb) = start_b(code_b, b_ids.0, b_ids.1);
        (xa.finish(&mb).unwrap(), xb.finish(&ma).unwrap())
    }

    #[test]
    fn matching_code_and_identities_confirm_both_ways() {
        let (a, b) = run("12345678", "12345678", ("fpA", "fpB"), ("fpA", "fpB"));
        assert!(b.check_a(&a.confirm_a()));
        assert!(a.check_b(&b.confirm_b()));
    }

    #[test]
    fn another_identity_fails_both_confirmations_with_the_right_code() {
        // A relay: the coordinator pinned the node, but the node saw the relay's certificate.
        let (a, b) = run("12345678", "12345678", ("fpA", "fpB"), ("fpRelay", "fpB"));
        assert!(!b.check_a(&a.confirm_a()));
        assert!(!a.check_b(&b.confirm_b()));
        let (a, b) = run("12345678", "12345678", ("fpA", "fpRelay"), ("fpA", "fpB"));
        assert!(!b.check_a(&a.confirm_a()));
        assert!(!a.check_b(&b.confirm_b()));
    }

    #[test]
    fn a_wrong_code_fails() {
        let (a, b) = run("12345678", "87654321", ("fpA", "fpB"), ("fpA", "fpB"));
        assert!(!b.check_a(&a.confirm_a()));
        assert!(!a.check_b(&b.confirm_b()));
    }

    #[test]
    fn a_confirmation_is_not_valid_in_the_other_direction() {
        let (a, b) = run("12345678", "12345678", ("fpA", "fpB"), ("fpA", "fpB"));
        assert!(!b.check_b(&a.confirm_a()));
        assert!(!a.check_a(&b.confirm_b()));
    }

    #[test]
    fn a_session_is_used_once_and_only_by_its_peer() {
        let keyed = |code: &str| {
            let (xa, _) = start_a(code, "a", "b");
            let (_, mb) = start_b(code, "a", "b");
            xa.finish(&mb).unwrap()
        };
        let mut s = Sessions::default();
        s.insert(Session {
            id: "s1".into(),
            peer: "fpA".into(),
            keyed: keyed("12345678"),
            name: "n".into(),
            team: None,
            started_ms: 10,
        });
        assert!(s.take("fpOther", "s1").is_none());
        assert!(s.take("fpA", "s1").is_some());
        assert!(s.take("fpA", "s1").is_none());
        s.insert(Session {
            id: "s2".into(),
            peer: "fpA".into(),
            keyed: keyed("12345678"),
            name: "n".into(),
            team: None,
            started_ms: 10,
        });
        assert_eq!(s.expire(11, 100), 0);
        assert_eq!(s.expire(110, 100), 1);
    }

    #[test]
    fn hex_round_trips_and_rejects_junk() {
        assert_eq!(
            from_hex(&to_hex(&[0, 1, 254, 255])).unwrap(),
            [0, 1, 254, 255]
        );
        assert!(from_hex("abc").is_none());
        assert!(from_hex("zz").is_none());
    }
}
