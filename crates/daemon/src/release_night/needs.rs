// SPDX-License-Identifier: GPL-3.0-or-later

//! The runners a build of a train takes. Unknown until its own task fills it in.

use crate::daemon::Daemon;
use mason_core::release_night::Runners;

pub(super) fn of(_d: &Daemon, _project: &str, _train: &str) -> Option<Runners> {
    None
}
