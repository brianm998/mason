<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2558. Keep the filed plan in the design session's brief, not a new table

The plan (per task its id, key, title and milestone) is stored under `_plan` in the design
session's brief, which the store already keeps durably and which the agent cannot write. It is read
by project by finding the New Project session of that project. This avoids a migration of the
protected store files; a table can replace it later if plans need queries across sessions.

The planning session works in the new project's own path with an access that the adapter does not
confine, because MASON's tools must work in it (as in a release-setup chat); its step kind has no
editing tool and its instructions say it changes nothing.
