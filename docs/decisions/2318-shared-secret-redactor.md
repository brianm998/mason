# 2318: one shared secret redactor, applied where text is stored or served

Status: accepted (task 2415).

## Decision

`mason_core::redact::secrets(&str) -> (String, usize)` is the only secret rule set. It is pure
(no I/O, no dependency), so core stays pure. Other redactors call it and keep what is theirs
(client names and paths in proposals, the path map in fixtures, the diff scan of the landing
gate). The replacement is the fixed marker `[secret]`.

Sinks: archived journals (redacted before the move), the logs page (at read), step and CI job
logs (rewritten after the writer closes), failed-check feedback, owner-chat messages (in the
store, so every caller is covered).

## Why these choices

- A live journal is followed by byte offset, so it is not rewritten while the host runs. The
  exposure is the grace period before archive on disk, and nothing on the HTTP side.
- Over-redaction is accepted, as `scrub.rs` already said. To keep logs readable the opaque-run
  rule needs a letter and a digit and excludes `_` (a long snake_case test name stays), and
  `*_tokens` names (usage counts) and source-looking values (`x::y`, `f(x)`) are not taken as
  secrets.
- A 40- or 64-digit lowercase hex run (a git object name) is kept: revert and failing-commit
  feedback names commits by it, and a test (ci_watch) found it redacted. A hex secret of exactly
  that length is therefore not caught by the opaque rule.
- A journal that cannot be redacted stays in `h/` and is retried, rather than archived raw.

## Not decided

Adding `crates/core/src/redact.rs` to PROTECTED edits `protect.rs`: it waits for the owner.
