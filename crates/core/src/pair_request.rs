// SPDX-License-Identifier: GPL-3.0-or-later

//! Phone-initiated pairing: requests waiting for the owner to allow or deny. Values only: the
//! clock and the source address come in as arguments, and nothing is random here (the id is a
//! counter). A request is a doorbell: it grants nothing and no code is made for it. Also the
//! limits on how much a LAN peer can bother the owner: a declined source waits, the daemon takes
//! few new requests a minute, and the owner can mute all of them.

/// A request lives this long.
pub const REQUEST_TTL_MS: u64 = 120_000;
/// At most this many requests wait at once, from any sources.
pub const MAX_PENDING: usize = 5;
/// After the owner denies a source, its requests are refused this long.
pub const DENY_COOLDOWN_MS: u64 = 600_000;
/// The window the daemon-wide rate is counted over.
pub const RATE_WINDOW_MS: u64 = 60_000;
/// At most this many new requests are taken per [`RATE_WINDOW_MS`].
pub const RATE_MAX: usize = 3;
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
    /// The owner declined this source a short while ago.
    Declined,
    /// Too many new requests in the last minute.
    RateLimited,
    /// The owner paused all requests.
    Muted,
}

impl RequestError {
    /// The HTTP status a refusal answers with.
    pub fn status(self) -> u16 {
        429
    }
}

impl RequestError {
    pub fn message(self) -> &'static str {
        match self {
            RequestError::AlreadyPending => "this device already has a pairing request waiting",
            RequestError::Full => "too many pairing requests are waiting; try again soon",
            RequestError::Declined => "the owner declined; try again later",
            RequestError::RateLimited => "too many pairing requests; try again in a minute",
            RequestError::Muted => "pairing requests are paused on this Mac",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PairRequests {
    pending: Vec<Req>,
    next_id: u64,
    /// Sources the owner denied, with the time their cooldown ends.
    declined: Vec<(String, u64)>,
    /// When recent requests were taken.
    recent: Vec<u64>,
    muted_until_ms: u64,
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
        self.declined.retain(|(_, until)| *until > now_ms);
        self.recent
            .retain(|t| now_ms.saturating_sub(*t) < RATE_WINDOW_MS);
        if now_ms < self.muted_until_ms {
            return Err(RequestError::Muted);
        }
        if self.declined.iter().any(|(s, _)| s == source) {
            return Err(RequestError::Declined);
        }
        if self.recent.len() >= RATE_MAX {
            return Err(RequestError::RateLimited);
        }
        if self.pending.iter().any(|r| r.source == source) {
            return Err(RequestError::AlreadyPending);
        }
        if self.pending.len() >= MAX_PENDING {
            return Err(RequestError::Full);
        }
        self.recent.push(now_ms);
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

    /// The owner denied `source`: refuse it for [`DENY_COOLDOWN_MS`].
    pub fn decline(&mut self, source: &str, now_ms: u64) {
        self.declined.retain(|(s, _)| s != source);
        self.declined
            .push((source.to_string(), now_ms.saturating_add(DENY_COOLDOWN_MS)));
    }

    /// Refuse every request until `until_ms`; a time in the past lifts the mute.
    pub fn mute(&mut self, until_ms: u64) {
        self.muted_until_ms = until_ms;
    }

    /// Whether requests are muted now.
    pub fn muted(&self, now_ms: u64) -> bool {
        now_ms < self.muted_until_ms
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
        // Spaced so the daemon-wide rate never refuses first.
        for i in 0..MAX_PENDING {
            p.request(&format!("10.0.0.{i}"), "x", i as u64 * 20_000)
                .unwrap();
        }
        assert_eq!(p.request("10.0.1.1", "x", 100_000), Err(RequestError::Full));
    }

    #[test]
    fn a_denied_source_waits_ten_minutes() {
        let mut p = PairRequests::default();
        let id = p.request("10.0.0.2", "A", 0).unwrap();
        let r = p.take(id, 1).unwrap();
        p.decline(&r.source, 1);
        assert_eq!(p.request("10.0.0.2", "A", 2), Err(RequestError::Declined));
        assert_eq!(
            p.request("10.0.0.2", "A", DENY_COOLDOWN_MS),
            Err(RequestError::Declined)
        );
        assert!(p.request("10.0.0.2", "A", DENY_COOLDOWN_MS + 1).is_ok());
        // Another source was never affected.
        assert!(p.request("10.0.0.9", "B", 3).is_ok());
    }

    #[test]
    fn three_new_requests_a_minute() {
        let mut p = PairRequests::default();
        for i in 0..RATE_MAX {
            p.request(&format!("10.0.0.{i}"), "x", i as u64).unwrap();
        }
        assert_eq!(
            p.request("10.0.1.1", "x", 10),
            Err(RequestError::RateLimited)
        );
        assert!(p.request("10.0.1.1", "x", RATE_WINDOW_MS + 10).is_ok());
    }

    #[test]
    fn mute_refuses_everyone_until_the_time() {
        let mut p = PairRequests::default();
        p.mute(5000);
        assert!(p.muted(4999));
        assert_eq!(p.request("10.0.0.2", "A", 4999), Err(RequestError::Muted));
        assert!(!p.muted(5000));
        assert!(p.request("10.0.0.2", "A", 5000).is_ok());
    }

    #[test]
    fn a_refusal_leaves_no_pending_entry() {
        let mut p = PairRequests::default();
        p.mute(100);
        assert!(p.request("10.0.0.2", "A", 1).is_err());
        assert!(p.pending(1).is_empty());
        p.decline("10.0.0.3", 1);
        assert!(p.request("10.0.0.3", "A", 2).is_err());
        assert!(p.pending(2).is_empty());
    }

    #[test]
    fn the_name_is_cut_and_cleaned() {
        assert_eq!(clean_name("  Ann\u{7}\n's phone "), "Ann's phone");
        assert_eq!(clean_name(&"x".repeat(100)).chars().count(), NAME_MAX);
        assert_eq!(clean_name("\u{1b}\n"), "device");
    }
}
