<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4328: the owner can grant a workflow run on a card, and a card says when its branch moved

Amends decision 4071.

## The grant

- When an agent's card has an owner step `gh workflow run <file> -R <this repository>` that
  `run_workflow` would refuse only as unlisted, unapproved protected files or used up, MASON adds
  the option "Let MASON start `<file>` on this branch, up to N runs" (N: the larger of 3 and the
  listed count). The default branch must hold the file with `workflow_dispatch`.
- Picking it records the workflow, N more dispatched runs and the branch's protected content.
  It covers this task and this workflow only; not the landing hold. A change to the protected
  files ends it. An unlisted workflow gets no inputs; a listed one keeps the project's (dropping
  them could turn a dry run into a real one). The agent still chooses no ref and no input, and
  the result is a diagnostic.
- If the protected files changed between the question and the pick, the pick is refused: the
  option names files the owner consented to.
- MASON knows its option by its own record (card hash and index), never by the label.
- Only the owner can pick it. Triage and the expiry clock are refused, and an outside task is
  never offered it.

## The moved card

- The branch head is stored with each agent question (task override, no migration).
- While it waits, the served card (not the stored one, so hash and option numbers stay) starts
  `why` with what moved and ends its options with "Look again", which only the owner can pick.
  "Look again" answers nothing: the same key is asked again, not acknowledged.
- Any other answer tells the agent both heads. MASON resumes nothing by itself, and the clock
  leaves a moved card alone.
- Pipeline cards (budget, review cap, explorer's close) and failure cards are not covered.
