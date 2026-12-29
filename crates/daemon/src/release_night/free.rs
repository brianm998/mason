// SPDX-License-Identifier: GPL-3.0-or-later

//! The free runners by platform; a platform that is absent is unknown. Unknown until its own
//! task fills it in.

use crate::daemon::Daemon;
use mason_core::release_night::Runners;

pub(super) fn now(_d: &Daemon) -> Runners {
    Runners::new()
}
