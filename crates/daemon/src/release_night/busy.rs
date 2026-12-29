// SPDX-License-Identifier: GPL-3.0-or-later

//! Why the pipeline is too busy for a release, or `None`. Unknown until its own task fills it
//! in.

use crate::daemon::Daemon;

pub(super) fn reason(_d: &Daemon) -> Option<String> {
    None
}
