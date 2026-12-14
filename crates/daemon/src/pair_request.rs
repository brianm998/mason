// SPDX-License-Identifier: GPL-3.0-or-later

//! Phone-initiated pairing. A phone that sees the daemon asks with `POST /pair/request {name}`
//! on the LAN listener (open, because the phone has no token yet) and the connection is held.
//! The request shows as a banner on the owner's monitors. Only the owner's allow (`POST
//! /pair/requests/<id>/allow`, behind the token guard or on loopback) answers it, and the answer
//! is a doorbell: `{"allowed": true, "scan": true}`. The request grants and returns nothing: no
//! code is made, so none goes over a connection nothing has verified (the phone trusts only the
//! fingerprint from mDNS, which anyone on the LAN can publish). The monitor where the owner
//! clicked Allow issues a code itself (`POST /pair/codes`) and shows the "Pair a device" QR
//! sheet; the phone scans that and pins the fingerprint from the QR. Deny, expiry and the phone
//! hanging up leave no code. `POST /pair/requests/mute` pauses all requests (owner only).

use crate::daemon::{now_ms, Daemon};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use mason_core::access::Role;
use mason_core::pair_request::{PairRequests, Req, REQUEST_TTL_MS};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;

type Res = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn fail(code: u16, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (
        StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
        Json(json!({"error": msg.into()})),
    )
}

/// The source address of the connection a request arrived on, set by the LAN listener.
#[derive(Clone, Debug)]
pub struct Source(pub String);

/// How a held request ended.
#[derive(Debug)]
pub enum Outcome {
    Allowed { role: Role },
    Denied,
}

#[derive(Default)]
pub struct Requests {
    state: Mutex<PairRequests>,
    waiters: Mutex<HashMap<u64, oneshot::Sender<Outcome>>>,
}

impl Requests {
    /// The live requests, oldest first.
    pub fn pending(&self) -> Vec<Req> {
        self.state
            .lock()
            .map(|s| s.pending(now_ms()))
            .unwrap_or_default()
    }
}

/// Removes a request when its connection ends, however it ends, and tells the monitors.
struct Held {
    d: Arc<Daemon>,
    id: u64,
}

impl Drop for Held {
    fn drop(&mut self) {
        let r = &self.d.lan.requests;
        if let Ok(mut s) = r.state.lock() {
            s.cancel(self.id);
        }
        if let Ok(mut w) = r.waiters.lock() {
            w.remove(&self.id);
        }
        self.d.poke();
    }
}

/// `POST /pair/request {name}`: open. Held until the owner decides, 120 s at most.
pub async fn request(
    State(d): State<Arc<Daemon>>,
    source: Option<Extension<Source>>,
    Json(b): Json<Value>,
) -> Res {
    let source = source.map(|s| s.0 .0).unwrap_or_else(|| "unknown".into());
    let name = b["name"].as_str().unwrap_or_default().to_string();
    let r = &d.lan.requests;
    let (tx, rx) = oneshot::channel();
    let id = {
        let mut s = r.state.lock().map_err(|_| fail(500, "internal error"))?;
        let id = s
            .request(&source, &name, now_ms())
            .map_err(|e| fail(e.status(), e.message()))?;
        // Under the same lock, so a decision never finds a request without its waiter.
        r.waiters
            .lock()
            .map_err(|_| fail(500, "internal error"))?
            .insert(id, tx);
        id
    };
    let _held = Held { d: d.clone(), id };
    d.poke();
    // The name is the phone's own word: the id is logged, never the code.
    tracing::info!(request = id, "pairing requested by a device");
    match tokio::time::timeout(Duration::from_millis(REQUEST_TTL_MS), rx).await {
        Ok(Ok(Outcome::Allowed { role })) => Ok(Json(
            json!({"allowed": true, "scan": true, "role": role.as_str()}),
        )),
        Ok(Ok(Outcome::Denied)) => Err(fail(403, "the owner declined the pairing request")),
        _ => Err(fail(410, "the pairing request expired; ask again")),
    }
}

fn waiter(
    d: &Daemon,
    id: u64,
) -> Result<(Req, oneshot::Sender<Outcome>), (StatusCode, Json<Value>)> {
    let r = &d.lan.requests;
    let gone = || fail(404, format!("no waiting pairing request #{id}"));
    let req = r
        .state
        .lock()
        .map_err(|_| fail(500, "internal error"))?
        .take(id, now_ms())
        .ok_or_else(gone)?;
    let tx = r
        .waiters
        .lock()
        .map_err(|_| fail(500, "internal error"))?
        .remove(&id)
        .ok_or_else(gone)?;
    // The phone hung up while the owner was deciding.
    if tx.is_closed() {
        return Err(gone());
    }
    Ok((req, tx))
}

/// `POST /pair/requests/<id>/allow {role}`: owner only. Tells the held connection to scan the QR
/// code the owner's monitor now shows; issues no code. `role` is `owner` or `viewer`; it
/// defaults to `viewer`.
pub async fn allow(
    State(d): State<Arc<Daemon>>,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    let role = body
        .and_then(|b| b.0["role"].as_str().map(String::from))
        .unwrap_or_else(|| "viewer".into());
    let role = Role::parse(&role).ok_or_else(|| fail(400, "role is `owner` or `viewer`"))?;
    let (_, tx) = waiter(&d, id)?;
    let _ = tx.send(Outcome::Allowed { role });
    d.poke();
    tracing::info!(
        request = id,
        role = role.as_str(),
        "pairing request allowed"
    );
    Ok(Json(json!({"allowed": id, "role": role.as_str()})))
}

/// `POST /pair/requests/<id>/deny`: owner only.
pub async fn deny(State(d): State<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let (req, tx) = waiter(&d, id)?;
    if let Ok(mut s) = d.lan.requests.state.lock() {
        s.decline(&req.source, now_ms());
    }
    let _ = tx.send(Outcome::Denied);
    d.poke();
    tracing::info!(request = id, "pairing request denied");
    Ok(Json(json!({"denied": id})))
}

/// The longest mute: a day.
const MUTE_MAX_MINUTES: u64 = 24 * 60;

/// `POST /pair/requests/mute {minutes}`: owner only. Refuses every new request for that long;
/// 0 lifts the mute.
pub async fn mute(State(d): State<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let minutes = b["minutes"]
        .as_u64()
        .ok_or_else(|| fail(400, "minutes is a whole number"))?
        .min(MUTE_MAX_MINUTES);
    let until = if minutes == 0 {
        0
    } else {
        now_ms().saturating_add(minutes * 60_000)
    };
    d.lan
        .requests
        .state
        .lock()
        .map_err(|_| fail(500, "internal error"))?
        .mute(until);
    d.poke();
    tracing::info!(minutes, "pairing requests muted");
    Ok(Json(json!({"muted_minutes": minutes})))
}

/// The banner text for the monitors; the name is cut and cleaned already. The name is the
/// requester's own word, so the address it came from goes beside it.
pub fn banner_text(name: &str, source: &str) -> String {
    format!("Allow '{name}' (from {source}) to pair a phone?")
}

#[cfg(test)]
mod tests {
    use super::banner_text;

    #[test]
    fn the_banner_text_names_the_source() {
        let t = banner_text("Ann's phone", "192.168.1.7");
        assert_eq!(t, "Allow 'Ann's phone' (from 192.168.1.7) to pair a phone?");
    }
}
