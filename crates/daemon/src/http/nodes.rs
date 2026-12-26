// SPDX-License-Identifier: GPL-3.0-or-later

use crate::daemon::Daemon;
use axum::routing::{get, post};
use axum::Router;
use std::sync::Arc;

pub(super) fn routes() -> Router<Arc<Daemon>> {
    Router::new()
        .route("/node/status", get(crate::node_serve::local_status))
        .route("/node/pair-code", post(crate::node_serve::issue_code))
        .route("/node/accept", post(crate::node_serve::accept))
        .route("/node/coordinators", get(crate::node_serve::coordinators))
        .route(
            "/node/coordinators/remove",
            post(crate::node_serve::coordinator_remove),
        )
        .route("/node/stop-jobs", post(crate::node_serve::stop_jobs))
        .route("/node/jobs", get(crate::node_serve::jobs))
        .route("/node/doctor", post(crate::node_serve::doctor))
        .route("/nodes", get(crate::nodes::list))
        .route("/nodes/load", get(crate::node_load::load))
        .route("/nodes/add", post(crate::nodes::add))
        .route("/nodes/update", post(crate::nodes::update))
        .route("/nodes/remove", post(crate::nodes::remove))
        .route("/nodes/use", post(crate::nodes::use_nodes))
        .route("/nodes/settings", post(crate::nodes::settings))
        .route("/nodes/sync", post(crate::nodes::sync))
        .route("/nodes/show", post(crate::nodes::show))
}
