<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2539: owner-facing times are local

Status: accepted

Times shown to a person use the local zone, computed from the offset at the instant being shown; " UTC" appears only when that offset is 0. Core formatting is pure (`mason_core::local_time`), and the daemon asks the system for the offset (`localtime.rs`). Text an agent or a parser reads (finding bodies, `utc_minute`) stays UTC. The slowdown title is not parsed or matched anywhere (the filer dedupes on rule and subject), so it can be local.
