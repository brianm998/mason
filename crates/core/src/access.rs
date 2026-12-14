// SPDX-License-Identifier: GPL-3.0-or-later

//! Who may do what over the network (Part 16), as decisions over values. A device that
//! paired holds a token with one of two roles; a pairing code turns into a token once. Nothing
//! here reads a clock or makes a random number: time and the code itself come in as arguments.

/// A pairing code lives this long.
pub const CODE_TTL_MS: u64 = 120_000;
/// Misses from one source before it is held off.
pub const FREE_MISSES: u32 = 3;
/// The first hold-off, doubled for each further miss.
pub const BACKOFF_BASE_MS: u64 = 2_000;
/// The longest hold-off.
pub const BACKOFF_MAX_MS: u64 = 15 * 60_000;
/// Sources remembered at once; the one least recently heard from is dropped first.
pub const MAX_SOURCES: usize = 1024;
/// Misses from all sources since the newest code was issued before the codes are voided: one
/// guess in 10^6 against an eight-digit code.
pub const MAX_MISSES_PER_CODE: u32 = 100;
/// A code is this many digits.
pub const CODE_DIGITS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Acts as the owner: answers, cancels, lands.
    Owner,
    /// Reads and subscribes; changes nothing.
    Viewer,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Viewer => "viewer",
        }
    }
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "owner" => Some(Role::Owner),
            "viewer" => Some(Role::Viewer),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    Allow,
    Refuse(u16, String),
}

/// The one change a viewer may make: set or clear the push token of its own device. The route
/// names no device; the daemon applies it to the caller's own row (the LAN guard's peer), so a
/// viewer cannot touch anyone else's.
pub fn is_self_push(method: &str, path: &str) -> bool {
    path == "/devices/self/push" && matches!(method, "POST" | "DELETE")
}

/// May a device with this role make this request? Anything that is not a plain read is a
/// change. Managing devices and pairing codes is the owner's alone.
pub fn decide(role: Role, method: &str, path: &str) -> Access {
    if is_self_push(method, path) {
        return Access::Allow;
    }
    let read = matches!(method, "GET" | "HEAD");
    let admin = path == "/devices"
        || path.starts_with("/devices/")
        || path == "/pair/codes"
        || path.starts_with("/pair/requests")
        || path.starts_with("/lan");
    match role {
        Role::Owner => Access::Allow,
        Role::Viewer if admin => Access::Refuse(403, "a viewer cannot manage devices".into()),
        Role::Viewer if read => Access::Allow,
        Role::Viewer => Access::Refuse(403, "a viewer can look but not change anything".into()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairError {
    /// Not eight digits.
    Malformed,
    /// No such code (or one already used).
    Wrong,
    Expired,
    /// This source missed too often; it may try again after the wait.
    Backoff {
        retry_in_ms: u64,
    },
}

impl PairError {
    pub fn message(self) -> &'static str {
        match self {
            PairError::Malformed => "a pairing code is eight digits",
            PairError::Wrong => "that code is not right",
            PairError::Expired => "that code has expired; ask for a new one",
            PairError::Backoff { .. } => {
                "too many wrong codes from this address; wait and try again"
            }
        }
    }
}

#[derive(Clone, Debug)]
struct Pending {
    code: String,
    role: Role,
    issued_ms: u64,
}

#[derive(Clone, Debug, Default)]
struct Misses {
    key: String,
    count: u32,
    /// Misses since the newest code was issued.
    since_issue: u32,
    until_ms: u64,
    last_ms: u64,
}

/// The codes waiting to be used, and the misses each source has made. A miss from one source
/// holds that source off and never touches a code, so a stranger cannot void the owner's code;
/// only a flood past `MAX_MISSES_PER_CODE` in all does.
#[derive(Clone, Debug, Default)]
pub struct Pairing {
    pending: Vec<Pending>,
    sources: Vec<Misses>,
    since_issue: u32,
    flood: Option<Vec<(String, u32)>>,
}

/// The key misses are counted under: an IPv4 address as written, an IPv6 address by its /64
/// (one host owns a whole /64), an IPv4-mapped IPv6 address as the IPv4 it carries.
pub fn source_key(source: &str) -> String {
    match source.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(a)) => a.to_string(),
        Ok(std::net::IpAddr::V6(a)) => match a.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let s = a.segments();
                format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
            }
        },
        Err(_) => source.to_string(),
    }
}

pub fn well_formed(code: &str) -> bool {
    code.len() == CODE_DIGITS && code.bytes().all(|b| b.is_ascii_digit())
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |x, (p, q)| x | (p ^ q)) == 0
}

impl Pairing {
    /// How many codes wait to be used.
    pub fn waiting(&self) -> usize {
        self.pending.len()
    }

    /// Record a new code (made by the caller). Issuing starts the per-code miss total again.
    pub fn issue(&mut self, code: String, role: Role, now_ms: u64) {
        self.pending
            .retain(|p| now_ms.saturating_sub(p.issued_ms) < CODE_TTL_MS);
        self.pending.push(Pending {
            code,
            role,
            issued_ms: now_ms,
        });
        self.since_issue = 0;
        self.flood = None;
        for m in &mut self.sources {
            m.since_issue = 0;
        }
    }

    /// Record a new code as the only one waiting: any earlier code is dropped. A node pairs
    /// through one code at a time, so a session knows which code it is using.
    pub fn issue_only(&mut self, code: String, role: Role, now_ms: u64) {
        self.pending.clear();
        self.issue(code, role, now_ms);
    }

    /// The busiest sources of a flood that voided the codes, until the next code is issued.
    /// The caller shows an alert for it.
    pub fn flood(&self) -> Option<&[(String, u32)]> {
        self.flood.as_deref()
    }

    /// How long `source` must wait, if it is being held off.
    pub fn backoff(&self, source: &str, now_ms: u64) -> Option<u64> {
        let key = source_key(source);
        let m = self.sources.iter().find(|m| m.key == key)?;
        (now_ms < m.until_ms).then(|| m.until_ms - now_ms)
    }

    /// Take the newest waiting code out for a key exchange that proves it without sending it.
    /// The code is spent whether or not the exchange then succeeds: one guess per code. With no
    /// code waiting, or one past its time, the attempt counts as a miss for `source`.
    pub fn take(&mut self, source: &str, now_ms: u64) -> Result<(String, Role), PairError> {
        if let Some(retry_in_ms) = self.backoff(source, now_ms) {
            return Err(PairError::Backoff { retry_in_ms });
        }
        let Some(p) = self.pending.pop() else {
            return Err(self.miss(source, now_ms, PairError::Wrong).unwrap_err());
        };
        if now_ms.saturating_sub(p.issued_ms) >= CODE_TTL_MS {
            return Err(self.miss(source, now_ms, PairError::Expired).unwrap_err());
        }
        Ok((p.code, p.role))
    }

    /// Count a failed confirmation as a miss of `source`.
    pub fn note_miss(&mut self, source: &str, now_ms: u64) {
        let _ = self.miss(source, now_ms, PairError::Wrong);
    }

    /// A key exchange that was never finished counts toward the per-code total only: its
    /// source was not kept.
    pub fn note_stale(&mut self) {
        self.total_miss();
    }

    /// A source got its exchange right: forget its misses.
    pub fn note_success(&mut self, source: &str) {
        let key = source_key(source);
        self.sources.retain(|m| m.key != key);
    }

    /// Try a code from `source`. A right one is used up and clears that source's misses.
    pub fn attempt(&mut self, code: &str, source: &str, now_ms: u64) -> Result<Role, PairError> {
        if let Some(retry_in_ms) = self.backoff(source, now_ms) {
            return Err(PairError::Backoff { retry_in_ms });
        }
        if !well_formed(code) {
            return self.miss(source, now_ms, PairError::Malformed);
        }
        let at = self.pending.iter().position(|p| same(&p.code, code));
        let Some(i) = at else {
            return self.miss(source, now_ms, PairError::Wrong);
        };
        let p = self.pending.remove(i);
        if now_ms.saturating_sub(p.issued_ms) >= CODE_TTL_MS {
            return self.miss(source, now_ms, PairError::Expired);
        }
        self.note_success(source);
        Ok(p.role)
    }

    fn total_miss(&mut self) {
        self.since_issue += 1;
        if self.since_issue == MAX_MISSES_PER_CODE {
            self.pending.clear();
            let mut busiest: Vec<(String, u32)> = self
                .sources
                .iter()
                .filter(|m| m.since_issue > 0)
                .map(|m| (m.key.clone(), m.since_issue))
                .collect();
            busiest.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            busiest.truncate(3);
            self.flood = Some(busiest);
        }
    }

    fn miss(&mut self, source: &str, now_ms: u64, e: PairError) -> Result<Role, PairError> {
        let key = source_key(source);
        let i = match self.sources.iter().position(|m| m.key == key) {
            Some(i) => i,
            None => {
                if self.sources.len() >= MAX_SOURCES {
                    let oldest = (0..self.sources.len())
                        .min_by_key(|&i| self.sources[i].last_ms)
                        .unwrap_or(0);
                    self.sources.swap_remove(oldest);
                }
                self.sources.push(Misses {
                    key,
                    ..Default::default()
                });
                self.sources.len() - 1
            }
        };
        let m = &mut self.sources[i];
        m.count = m.count.saturating_add(1);
        m.since_issue += 1;
        m.last_ms = now_ms;
        if m.count >= FREE_MISSES {
            let doubles = (m.count - FREE_MISSES).min(20);
            let wait = BACKOFF_BASE_MS
                .saturating_mul(1 << doubles)
                .min(BACKOFF_MAX_MS);
            m.until_ms = now_ms.saturating_add(wait);
        }
        self.total_miss();
        Err(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_spends_the_code_and_issue_only_replaces() {
        let mut p = Pairing::default();
        p.issue_only("11111111".into(), Role::Owner, 0);
        p.issue_only("22222222".into(), Role::Owner, 1);
        let (code, _) = p.take("a", 2).unwrap();
        assert_eq!(code, "22222222");
        // Spent: the old code is gone too, and the next take is a miss.
        assert_eq!(p.take("a", 3).unwrap_err(), PairError::Wrong);
        assert_eq!(p.attempt("11111111", "a", 3).unwrap_err(), PairError::Wrong);
    }

    #[test]
    fn take_refuses_an_expired_code() {
        let mut p = Pairing::default();
        p.issue_only("11111111".into(), Role::Owner, 0);
        assert_eq!(p.take("a", CODE_TTL_MS).unwrap_err(), PairError::Expired);
    }

    #[test]
    fn viewer_reads_but_changes_nothing() {
        assert_eq!(decide(Role::Viewer, "GET", "/views/home"), Access::Allow);
        assert!(matches!(
            decide(Role::Viewer, "POST", "/tasks/3/cancel"),
            Access::Refuse(403, _)
        ));
        assert!(matches!(
            decide(Role::Viewer, "GET", "/devices"),
            Access::Refuse(403, _)
        ));
        assert_eq!(
            decide(Role::Owner, "POST", "/tasks/3/cancel"),
            Access::Allow
        );
    }

    #[test]
    fn only_an_owner_decides_a_pair_request() {
        for m in ["GET", "POST"] {
            assert!(matches!(
                decide(Role::Viewer, m, "/pair/requests/3/allow"),
                Access::Refuse(403, _)
            ));
        }
        assert_eq!(
            decide(Role::Owner, "POST", "/pair/requests/3/allow"),
            Access::Allow
        );
    }

    #[test]
    fn a_device_may_set_and_clear_its_own_push_token_whatever_its_role() {
        for role in [Role::Owner, Role::Viewer] {
            assert_eq!(decide(role, "POST", "/devices/self/push"), Access::Allow);
            assert_eq!(decide(role, "DELETE", "/devices/self/push"), Access::Allow);
        }
        // Only that exact route, and only those methods.
        for (m, p) in [
            ("GET", "/devices/self/push"),
            ("PUT", "/devices/self/push"),
            ("POST", "/devices/3/push"),
            ("POST", "/devices/self/push/x"),
            ("POST", "/devices/3/revoke"),
        ] {
            assert!(
                matches!(decide(Role::Viewer, m, p), Access::Refuse(403, _)),
                "{m} {p}"
            );
        }
    }

    #[test]
    fn a_code_works_once() {
        let mut p = Pairing::default();
        p.issue("12345678".into(), Role::Viewer, 0);
        assert_eq!(p.attempt("12345678", "a", 10), Ok(Role::Viewer));
        assert_eq!(p.attempt("12345678", "a", 20), Err(PairError::Wrong));
    }

    #[test]
    fn a_code_expires() {
        let mut p = Pairing::default();
        p.issue("12345678".into(), Role::Owner, 0);
        assert_eq!(
            p.attempt("12345678", "a", CODE_TTL_MS),
            Err(PairError::Expired)
        );
        p.issue("22345678".into(), Role::Owner, 1000);
        assert_eq!(
            p.attempt("22345678", "a", 1000 + CODE_TTL_MS - 1),
            Ok(Role::Owner)
        );
    }

    fn wrong(p: &mut Pairing, src: &str, now: u64) -> Result<Role, PairError> {
        p.attempt("00000000", src, now)
    }

    #[test]
    fn misses_from_one_source_leave_the_code_for_another() {
        let mut p = Pairing::default();
        p.issue("12345678".into(), Role::Owner, 0);
        for i in 0..20 {
            let _ = wrong(&mut p, "10.0.0.1", i * 1_000_000);
        }
        assert_eq!(p.attempt("12345678", "10.0.0.2", 5), Ok(Role::Owner));
    }

    #[test]
    fn a_source_is_backed_off_after_three_misses_and_the_wait_doubles() {
        let mut p = Pairing::default();
        let a = "10.0.0.1";
        for _ in 0..2 {
            assert_eq!(wrong(&mut p, a, 0), Err(PairError::Wrong));
        }
        assert_eq!(wrong(&mut p, a, 0), Err(PairError::Wrong));
        assert_eq!(
            wrong(&mut p, a, 1),
            Err(PairError::Backoff { retry_in_ms: 1_999 })
        );
        // A refused try is not a miss: after the wait the next miss doubles it.
        assert_eq!(wrong(&mut p, a, 2_000), Err(PairError::Wrong));
        assert_eq!(
            wrong(&mut p, a, 2_000),
            Err(PairError::Backoff { retry_in_ms: 4_000 })
        );
        assert_eq!(wrong(&mut p, a, 6_000), Err(PairError::Wrong));
        assert_eq!(p.backoff(a, 6_000), Some(8_000));
        // The wait is capped.
        let mut now = 6_000;
        for _ in 0..30 {
            now += BACKOFF_MAX_MS;
            let _ = wrong(&mut p, a, now);
        }
        assert_eq!(p.backoff(a, now), Some(BACKOFF_MAX_MS));
    }

    #[test]
    fn a_success_clears_the_source() {
        let mut p = Pairing::default();
        p.issue("12345678".into(), Role::Owner, 0);
        let a = "10.0.0.1";
        let _ = wrong(&mut p, a, 0);
        let _ = wrong(&mut p, a, 0);
        assert_eq!(p.attempt("12345678", a, 1), Ok(Role::Owner));
        for _ in 0..2 {
            let _ = wrong(&mut p, a, 2);
        }
        assert_eq!(p.backoff(a, 2), None);
    }

    #[test]
    fn a_flood_past_the_ceiling_voids_the_codes_once() {
        let mut p = Pairing::default();
        p.issue("12345678".into(), Role::Owner, 0);
        for i in 0..MAX_MISSES_PER_CODE - 1 {
            let _ = wrong(&mut p, &format!("10.0.{}.1", i % 50), 0);
        }
        assert!(p.flood().is_none());
        let _ = wrong(&mut p, "10.0.0.1", 0);
        let busiest = p.flood().unwrap().to_vec();
        assert_eq!(busiest[0].0, "10.0.0.1");
        assert!(busiest.len() <= 3);
        assert_eq!(
            p.attempt("12345678", "192.168.9.9", 1),
            Err(PairError::Wrong)
        );
        // A new code starts the total again.
        p.issue("87654321".into(), Role::Owner, 2);
        assert!(p.flood().is_none());
        assert_eq!(p.attempt("87654321", "192.168.9.9", 3), Ok(Role::Owner));
    }

    #[test]
    fn the_source_map_stays_bounded() {
        let mut p = Pairing::default();
        for i in 0..(MAX_SOURCES as u64 + 300) {
            let src = format!("10.{}.{}.1", i / 256, i % 256);
            p.note_miss(&src, i);
        }
        assert_eq!(p.sources.len(), MAX_SOURCES);
        // The oldest were dropped, the newest kept.
        assert!(p
            .sources
            .iter()
            .any(|m| m.last_ms == MAX_SOURCES as u64 + 299));
        assert!(!p.sources.iter().any(|m| m.last_ms == 0));
    }

    #[test]
    fn an_ipv6_64_is_one_source() {
        let mut p = Pairing::default();
        let _ = wrong(&mut p, "fe80::1", 0);
        let _ = wrong(&mut p, "fe80::2:3", 0);
        let _ = wrong(&mut p, "fe80:0:0:0:ffff::9", 0);
        assert!(p.backoff("fe80::dead:beef", 1).is_some());
        assert!(p.backoff("fe80:0:0:1::1", 1).is_none());
        assert_eq!(source_key("::ffff:10.0.0.1"), "10.0.0.1");
    }

    #[test]
    fn malformed_codes_count_as_wrong() {
        let mut p = Pairing::default();
        assert_eq!(p.attempt("12", "a", 0), Err(PairError::Malformed));
        assert_eq!(p.attempt("1234567a", "a", 0), Err(PairError::Malformed));
        assert!(!well_formed("123456789"));
    }
}
