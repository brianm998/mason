# 1331: Review prompt packs get the severity and quote rules

## Context

A project's `.mason/prompts/review.md` replaces the whole review prompt, so tasks 1132 and 1133 (severity, quoted evidence) never reached such a project's reviewer.

## Decision

- The severity rules and the quote paragraph are one constant, `prompts::REVIEW_RULES`, used by the built-in review prompt (text unchanged) and by packs.
- A review pack gets it appended after the pack text, or at `{review_rules}` if the pack places it; then it is not appended again. Other kinds of prompt substitute nothing.
- Review packs always get these rules; there is no way to opt out.

## Consequences

`prompts.rs` is a trust file (fencing of outside text); it is touched because packs skipped rules the built-in prompt has. Not verified: a real project pack run end to end.
