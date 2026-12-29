// SPDX-License-Identifier: GPL-3.0-or-later

//! When a ticket of the project is expected to land. Unknown until its own task fills it in.

use crate::daemon::Daemon;

pub(super) fn of(_d: &Daemon, _project: &str, _train: &str) -> Option<u64> {
    None
}
