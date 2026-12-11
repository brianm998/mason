// SPDX-License-Identifier: GPL-3.0-or-later

//! Phone-initiated pairing: requests waiting for the owner to allow or deny. Values only: the
//! clock and the source address come in as arguments, and nothing is random here (the id is a
//! counter; the code is made by `access::Pairing` when the owner allows).

/// A request lives this long.
pub const REQUEST_TTL_MS: u64 = 120_000;
/// At most this many requests wait at once, from any sources.
pub const MAX_PENDING: usize = 5;
/// The longest device name kept.
pub const NAME_MAX: usize = 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Req {
    pub id: u64,
    pub source: String,
    pub name: String,
    pub since_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestError {
    /// This source already has a request waiting.
    AlreadyPending,
    /// Five requests are waiting.
    Full,
}

impl RequestError {
    pub fn message(self) -> &'static str {
        match self {
            RequestError::AlreadyPending => "this device already has a pairing request waiting",
            RequestError::Full => "too many pairing requests are waiting; try again soon",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PairRequests {
    pending: Vec<Req>,
    next_id: u64,
}

/// The name a phone gave, made safe to show: control characters removed, trimmed, cut to
/// [`NAME_MAX`] characters. Empty becomes "device".
pub fn clean_name(raw: &str) -> String {
    let s: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(NAME_MAX)
        .collect();
    let s = s.trim().to_string();
    if s.is_empty() {
        "device".into()
    } else {
        s
    }
}

impl PairRequests {
    fn live(r: &Req, now_ms: u64) -> bool {
        now_ms.saturating_sub(r.since_ms) < REQUEST_TTL_MS
    }

    pub fn expire(&mut self, now_ms: u64) {
        self.pending.retain(|r| Self::live(r, now_ms));
    }

    /// Record a request from `source`. Returns its id.
    pub fn request(&mut self, source: &str, name: &str, now_ms: u64) -> Result<u64, RequestError> {
        self.expire(now_ms);
        if self.pending.iter().any(|r| r.source == source) {
            return Err(RequestError::AlreadyPending);
        }
        if self.pending.len() >= MAX_PENDING {
            return Err(RequestError::Full);
        }
        self.next_id += 1;
        let id = self.next_id;
        self.pending.push(Req {
            id,
            source: source.to_string(),
            name: clean_name(name),
            since_ms: now_ms,
        });
        Ok(id)
    }

    /// Remove a live request (the owner decided it). A request that expired is gone.
    pub fn take(&mut self, id: u64, now_ms: u64) -> Option<Req> {
        self.expire(now_ms);
        let i = self.pending.iter().position(|r| r.id == id)?;
        Some(self.pending.remove(i))
    }

    /// Drop a request without deciding it (the phone gave up).
    pub fn cancel(&mut self, id: u64) {
        self.pending.retain(|r| r.id != id);
    }

    /// The live requests, oldest first.
    pub fn pending(&self, now_ms: u64) -> Vec<Req> {
        self.pending
            .iter()
            .filter(|r| Self::live(r, now_ms))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_taken_once() {
        let mut p = PairRequests::default();
        let id = p.request("10.0.0.2", "Phone", 1000).unwrap();
        assert_eq!(p.pending(1000).len(), 1);
        assert_eq!(p.take(id, 2000).unwrap().name, "Phone");
        assert!(p.take(id, 2000).is_none());
    }

    #[test]
    fn cancel_and_expiry_leave_nothing_to_take() {
        let mut p = PairRequests::default();
        let a = p.request("10.0.0.2", "A", 0).unwrap();
        let b = p.request("10.0.0.3", "B", 0).unwrap();
        p.cancel(a);
        assert!(p.take(a, 1).is_none());
        assert!(p.take(b, REQUEST_TTL_MS).is_none());
        assert!(p.pending(REQUEST_TTL_MS).is_empty());
    }

    #[test]
    fn one_request_per_source() {
        let mut p = PairRequests::default();
        p.request("10.0.0.2", "A", 0).unwrap();
        assert_eq!(
            p.request("10.0.0.2", "B", 1),
            Err(RequestError::AlreadyPending)
        );
        // After it expires the source may ask again.
        assert!(p.request("10.0.0.2", "B", REQUEST_TTL_MS).is_ok());
    }

    #[test]
    fn at_most_five_overall() {
        let mut p = PairRequests::default();
        for i in 0..MAX_PENDING {
            p.request(&format!("10.0.0.{i}"), "x", 0).unwrap();
        }
        assert_eq!(p.request("10.0.1.1", "x", 1), Err(RequestError::Full));
    }

    #[test]
    fn the_name_is_cut_and_cleaned() {
        assert_eq!(clean_name("  Ann\u{7}\n's phone "), "Ann's phone");
        assert_eq!(clean_name(&"x".repeat(100)).chars().count(), NAME_MAX);
        assert_eq!(clean_name("\u{1b}\n"), "device");
    }
}
