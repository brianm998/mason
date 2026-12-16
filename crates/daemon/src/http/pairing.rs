// SPDX-License-Identifier: GPL-3.0-or-later

use crate::daemon::Daemon;
use axum::routing::{get, post};
use axum::Router;
use std::sync::Arc;

pub(super) fn routes() -> Router<Arc<Daemon>> {
    Router::new()
        .route("/lan", get(crate::lan::status))
        .route("/lan/doctor", get(crate::lan_doctor::doctor))
        .route("/pair/codes", post(crate::lan::issue_code))
        .route(
            "/pair/requests/{id}/allow",
            post(crate::pair_request::allow),
        )
        .route("/pair/requests/{id}/deny", post(crate::pair_request::deny))
        .route("/pair/requests/mute", post(crate::pair_request::mute))
        .route("/devices", get(crate::lan::devices))
        .route("/devices/{id}/revoke", post(crate::lan::revoke))
        .route(
            "/devices/self/push",
            post(crate::lan::set_push).delete(crate::lan::clear_push),
        )
}
