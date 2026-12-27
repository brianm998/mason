# 3485: Stage notes and decision records only where they are of use

Status: accepted (task #3787; the owner approved the exemption on 2026-12-22).

## Decision
- A change exempt from new tests (only text or wording, a colour, font, spacing or size, an image
  or icon, docs or comments) needs no stage note and no decision record. Its commit message says
  what changed.
- Any other change needs a stage note. It needs a decision record only when it makes a decision
  someone may later need to look up: a rule, a default, a format, a trade-off.
- The reviewer does not ask for the files on an exempt change, and does not object to them.
- MASON still reserves both numbers for every task. An unused number is not an error.

## Why
Every task wrote both files, about 4,000 in all and 829 between 2026-12-15 and 2026-12-22,
including for renamed labels.
