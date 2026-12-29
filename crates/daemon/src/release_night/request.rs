// SPDX-License-Identifier: GPL-3.0-or-later

//! What the owner asked of a train for tonight. Unknown until its own task fills it in.

use crate::daemon::Daemon;
use mason_core::release_night::Request;

pub(super) fn of(_d: &Daemon, _project: &str, _train: &str) -> Request {
    Request::None
}
