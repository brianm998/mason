<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3705: What a banner row is, and when the rows do not animate (Compose)

## Decision

- A header banner's key is its kind, project, mode, session, action and target, never its text.
  Alike ones are told apart by order. So a new text (a countdown) changes a row in place, and a new
  target is a new row.
- Nothing animates on the first value, or when the header last received came for another project or
  over another connection (`MonitorModel.headerStamp`). The stamp changes when the daemon's header
  arrives, not when the project is picked, so the old rows do not move in between.
- The connection banner is the monitor's own state, not a view: it may animate away on reconnect
  before the first view arrives.
