<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4024: waiting for a workflow approval is not an outage

A test step whose suite waits for the owner's approval of a workflow edit waits with no time
limit. It uses no red round and holds no slot, lease or runner unit. `env_wait` applies to real
outages only.

Approving on the card (`mason task approve`) approves the committed workflow files and nothing
else. `mason task approve-protected` also approves them, and protected files as before. The card
has no Reject: cancel or retry the task.
