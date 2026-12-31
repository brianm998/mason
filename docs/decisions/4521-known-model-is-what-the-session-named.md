<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4521: a commit's model is known only when the session named it

Refines decision 4413 (task 4793).

The bare CLI name (`Codex`, `Claude Code`) is refused only when the session being checked
reported its model. A model that was asked for, or one an earlier session or another attempt
reported, does not count: the adapter may have dropped the name and told this session the bare
one, and a session must never be refused for the line it was told.
