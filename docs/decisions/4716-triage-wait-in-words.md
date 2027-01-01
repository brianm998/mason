<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Decision 4716: triage may not say "wait" in words either

Only the owner's answer starts a wait for another task (task 4302). Picking such an option was
already refused to triage, but the same decision in words was delivered as an ordinary answer: the
task restarted, no wait began, and it asked again.

So an answer in words is refused when the card has an option with `wait_for` and the text names that
option ("option 1"), or says hold or wait and names one of its tasks. The owner then gets the card
with triage's reasoning. Rejected: letting triage start the wait, which 4302 decided against.

The matching is broad: "do not wait for #N" is refused too, at the cost of one question. Failure
cards are unchanged.
