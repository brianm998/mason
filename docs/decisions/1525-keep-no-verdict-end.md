# 1525: keep how a recovery session ended

Decision: store the end variant, refusal count and tool calls in the `none` diagnosis row, fix the stall prompt instead of the contract, and alert after three no-verdict sessions in a row.

Why: the contract's `cause`/`evidence_lines` requirement is intended (#1395); the prompt contradicted it. Storing refusal texts would need an edit to a protected file, so it waits for the owner; the count and tool calls already separate "never called" from "called and refused".
