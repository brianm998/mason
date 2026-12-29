// SPDX-License-Identifier: GPL-3.0-or-later

//! Did the train fail repeatedly, so that it goes after the others? Unknown until its own task fills it in.

use crate::daemon::Daemon;

pub(super) fn of(_d: &Daemon, _project: &str, _train: &str) -> bool {
    false
}
