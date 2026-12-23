# 3496: What the security review publishes

Status: accepted (stage s3743, task #3700)

## Context

The repository is public. A review of the threat table finds things that are not fixed yet.

## Decision

1. A new finding that can be exploited and is not fixed appears in
   `docs/security-review.md` as a number, a severity and the word "withheld". The owner gets
   the details outside the repository.
2. A limit the project already publishes (in `DESIGN.md`, a decision record or a source
   comment) is listed openly: withholding it would hide nothing.
3. The review is described as internal, by an agent, never as an audit.

## Consequences

The table does not show which rows the withheld findings touch. When one is fixed, its entry
can be written out and the row checked again.
