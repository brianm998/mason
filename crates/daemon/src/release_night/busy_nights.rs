// SPDX-License-Identifier: GPL-3.0-or-later

//! How many nights the train was skipped because the pipeline was busy. Unknown until its own task fills it in.

use crate::daemon::Daemon;

pub(super) fn of(_d: &Daemon, _project: &str, _train: &str) -> u32 {
    0
}
