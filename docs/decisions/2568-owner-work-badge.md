<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2568: Owner work on a decision card

Status: accepted

An option with `who` = `owner` or `both` gets a red YOU DO THIS badge, a card preface line, and always opens the Instructions dialog; it never sends an answer. `OwnerStepsRules.ownerActs` is true only for those two values, so an empty `who` (an older daemon) is not owner work; `opensDialog` is `ownerActs || !steps.isEmpty`.

An owner option without steps shows no step list, has Get help (opens the steps chat) from the start, and its Done sends the plain answer with no `steps_run` (the daemon refuses `steps_run` for an option without steps).

An opened, unsent dialog is kept in `instructionTicks` at once. `waitingOnOwner` returns its label while the kept card hash equals the task's current card; a successful answer clears it. The line shows on the sidebar row and on the Needs-you questions (shared by Home and the Needs-you page).

The "then MASON continues: <action>" line is not drawn: `CardOption` carries no action field, so the view passes nil. The helper `continuesLine` is ready for when the card serves one.

Number keys: no number-key handler exists in MonitorUI; click and Return go through `sendOption`, which is the one path.

Not verified: the Swift build and tests ran only through `run_check`; the card was not seen on a real screen; Compose is recorded as todo.
