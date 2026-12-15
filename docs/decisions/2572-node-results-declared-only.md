<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2572: Node results only for the declared file; the session route is a POST

Status: accepted

A node's returned files are written only if they fall under the job's declared results globs (or a directory one names) or are a marker file whose printed path the coordinator saw in its own copy of the log. Everything else, and anything behind a symlinked parent, is refused with one warning. WebSocket calls are decided on the parsed path without query or fragment. `POST /tasks/{id}/session` restores the worktree and records `open_session`; `GET` stays as a pure read.

Not verified: marker destinations are not confined to a separate results directory.
