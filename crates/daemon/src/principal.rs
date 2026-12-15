// SPDX-License-Identifier: GPL-3.0-or-later

//! Who is calling (#2378). The daemon derives the caller's principal from what the caller
//! proves, never from a name the caller writes:
//!
//! - a valid run token (`MASON_RUN_TOKEN`, put in a step's environment at launch) of a live
//!   run gives `Agent`;
//! - otherwise the owner secret gives `OwnerLocal`;
//! - a request that carries both is `Agent`, the lesser of the two;
//! - on the LAN listener a device token gives `Device` (see `lan::guard`).
//!
//! The principal goes into the request's extensions, and the guard rewrites `x-mason-as` to the
//! identity derived from it, so every `who_of` / `is_owner` check downstream is correct. What the
//! caller wrote in `x-mason-as` / `x-mason-client` is kept only as `x-mason-display`, for the
//! record of interventions.
//!
//! Not covered here: a process of the owner's own user can still read `owner.secret`, or another
//! step's `MASON_RUN_TOKEN` from its environment, until the sandbox denies those reads.

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use mason_core::access::{Principal, Role};
use mason_engine::World;
use ring::hmac;

pub use crate::loopback::Refusal;

/// The request header that carries a run token.
pub const TOKEN_HEADER: &str = "x-mason-run-token";
/// The step environment variable that holds it.
pub const TOKEN_ENV: &str = "MASON_RUN_TOKEN";

const LABEL: &[u8] = b"mason-run";

fn mac_key(secret: &str) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes())
}

fn data(run: u64) -> Vec<u8> {
    let mut d = LABEL.to_vec();
    d.extend_from_slice(&run.to_be_bytes());
    d
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// `r<run>.` and the hex HMAC-SHA256 of `"mason-run" || run` under the owner secret. It needs no
/// storage and survives a restart.
pub fn make_token(secret: &str, run: u64) -> String {
    let tag = hmac::sign(&mac_key(secret), &data(run));
    format!("r{run}.{}", hex(tag.as_ref()))
}

/// The run a token names, if its HMAC is right (checked in constant time). Whether that run is
/// still live is a separate question (`live_task`).
pub fn verify_token(secret: &str, token: &str) -> Option<u64> {
    let (run, tag) = token.trim().strip_prefix('r')?.split_once('.')?;
    let run: u64 = run.parse().ok()?;
    let tag = unhex(tag)?;
    hmac::verify(&mac_key(secret), &data(run), &tag).ok()?;
    Some(run)
}

const SESSION_LABEL: &[u8] = b"mason-session";

/// The token of a session that is not a step run (refine, health, chat, release setup and the
/// rest): `s<id>.` and the hex HMAC-SHA256 of `"mason-session" || id` under the owner secret. A
/// different domain string from the run token's, so neither is good for the other.
pub fn make_session_token(secret: &str, id: &str) -> String {
    let mut d = SESSION_LABEL.to_vec();
    d.extend_from_slice(id.as_bytes());
    let tag = hmac::sign(&mac_key(secret), &d);
    format!("s{id}.{}", hex(tag.as_ref()))
}

/// The task a run belongs to, while the run is open in the world.
pub fn live_task(w: &World, run: u64) -> Option<u64> {
    w.step_runs
        .get(&mason_core::StepRunId(run))
        .filter(|r| r.outcome.is_none())
        .map(|r| r.task.0)
}

/// A step's token, made from the daemon's owner secret.
pub fn token_for(d: &crate::daemon::Daemon, run: u64) -> Option<String> {
    let secret = crate::loopback::load_or_create(&d.cfg.data_dir).ok()?;
    Some(make_token(&secret, run))
}

/// Put `MASON_RUN_TOKEN` in a step's environment (replacing any value already there).
pub fn put_token(env: &mut Vec<(String, String)>, d: &crate::daemon::Daemon, run: u64) {
    env.retain(|(k, _)| k != TOKEN_ENV);
    if let Some(t) = token_for(d, run) {
        env.push((TOKEN_ENV.to_string(), t));
    }
}

/// The one `local_only` guard: only the owner's own process on this Mac, holding the owner
/// secret, may do `what`. A device (even an owner's phone) or an agent may not.
pub fn require_local(p: &Principal, what: &str) -> Result<(), Refusal> {
    match p {
        Principal::OwnerLocal => Ok(()),
        _ => Err(Refusal(
            axum::http::StatusCode::FORBIDDEN,
            format!("only the owner on the Mac running masond can {what}"),
        )),
    }
}

/// The name the principal acts as: what `x-mason-as` is rewritten to.
pub fn identity(d: &crate::daemon::Daemon, p: &Principal) -> String {
    match p {
        Principal::OwnerLocal => crate::lan::owner_identity(d),
        Principal::Agent { task, .. } => format!("agent:{task}"),
        Principal::Device {
            role: Role::Owner, ..
        } => crate::lan::owner_identity(d),
        Principal::Device { id, .. } => format!("viewer:{id}"),
    }
}

/// Drop what the caller wrote about who it is and write what the daemon derived. The caller's
/// own words stay as `x-mason-display`, for the intervention record only.
pub fn rewrite_identity(headers: &mut HeaderMap, d: &crate::daemon::Daemon, p: &Principal) {
    let said = headers
        .get("x-mason-as")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    for h in [
        "x-mason-as",
        "x-mason-client",
        "x-mason-paired",
        "x-mason-display",
    ] {
        headers.remove(h);
    }
    if !said.is_empty() {
        if let Ok(v) = HeaderValue::from_str(&said) {
            headers.insert(HeaderName::from_static("x-mason-display"), v);
        }
    }
    if let Ok(v) = HeaderValue::from_str(&identity(d, p)) {
        headers.insert(HeaderName::from_static("x-mason-as"), v);
    }
    let client = match p {
        Principal::Agent { task, .. } => format!("agent:{task}"),
        Principal::OwnerLocal => "cli".to_string(),
        Principal::Device { .. } => "device".to_string(),
    };
    if let Ok(v) = HeaderValue::from_str(&client) {
        headers.insert(HeaderName::from_static("x-mason-client"), v);
    }
    if p.is_device() {
        headers.insert(
            HeaderName::from_static("x-mason-paired"),
            HeaderValue::from_static("1"),
        );
    }
}

/// The caller's principal, as a handler's argument. The guards on every entry point put it in
/// the request's extensions. A request that reached the router with none came in-process (a
/// test, or the daemon itself) and carries no guard: it is read from the headers as the guards
/// would have written them.
pub struct Caller(pub Principal);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Caller {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _: &S,
    ) -> Result<Self, Self::Rejection> {
        if let Some(p) = parts.extensions.get::<Principal>() {
            return Ok(Caller(*p));
        }
        let h = &parts.headers;
        let client = h
            .get("x-mason-client")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        Ok(Caller(if let Some(t) = client.strip_prefix("agent:") {
            Principal::Agent {
                run: 0,
                task: t.parse().unwrap_or(0),
            }
        } else if h.contains_key("x-mason-paired") {
            Principal::Device {
                id: 0,
                role: Role::Owner,
            }
        } else {
            Principal::OwnerLocal
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_core::{StepOutcome, StepRun, StepRunId, TaskId};

    const S: &str = "ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

    #[test]
    fn a_token_names_its_run_and_only_its_run() {
        let t = make_token(S, 7);
        assert!(t.starts_with("r7."));
        assert_eq!(verify_token(S, &t), Some(7));
        // Another run's tag under this run's name.
        let other = make_token(S, 8);
        let forged = format!("r7.{}", other.split_once('.').unwrap().1);
        assert_eq!(verify_token(S, &forged), None);
        // A tampered tag, a short one, junk, and a token made under another secret.
        let mut bad = t.clone();
        bad.pop();
        bad.push(if t.ends_with('0') { '1' } else { '0' });
        assert_eq!(verify_token(S, &bad), None);
        assert_eq!(verify_token(S, "r7."), None);
        assert_eq!(verify_token(S, "r7.zz"), None);
        assert_eq!(verify_token(S, "nonsense"), None);
        assert_eq!(verify_token("00".repeat(32).as_str(), &t), None);
    }

    #[test]
    fn a_finished_run_is_not_live() {
        let mut w = World::new();
        let mut r = StepRun {
            id: StepRunId(3),
            task: TaskId(9),
            step: mason_core::State::Developing,
            name: "develop".into(),
            attempt: 1,
            started_at: mason_core::Timestamp(0),
            outcome: None,
        };
        w.step_runs.insert(r.id, r.clone());
        assert_eq!(live_task(&w, 3), Some(9));
        assert_eq!(live_task(&w, 4), None);
        r.outcome = Some(StepOutcome::Succeeded);
        w.step_runs.insert(r.id, r);
        assert_eq!(live_task(&w, 3), None);
    }

    #[test]
    fn only_the_owner_on_this_mac_passes_require_local() {
        assert!(require_local(&Principal::OwnerLocal, "x").is_ok());
        assert!(require_local(&Principal::Agent { run: 1, task: 2 }, "x").is_err());
        for role in [Role::Owner, Role::Viewer] {
            assert!(require_local(&Principal::Device { id: 1, role }, "x").is_err());
        }
    }
}
