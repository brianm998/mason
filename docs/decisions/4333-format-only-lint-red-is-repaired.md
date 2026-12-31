# 4333: a formatting-only lint red is repaired before anyone is parked

## Context

#3007 (decision order: blame before fix) parks the sole author of a lint red at once, because the
`lint-fix` repair also runs `cargo clippy --fix` over the workspace. A red that is only `cargo fmt`
sent tasks back to development for a change the formatter makes in seconds (#4329, #4439, #4345).

## Decision

For a formatting-only red, and only for it, landing runs a second, clippy-free repair
(`<suite>-format-fix`) before the #3007 park. The repair passes the same gate as any other, and the
whole round must verify green over the repaired tree. Otherwise (no change, refused, any red) the
author is parked as before. It is tried once per round. A definition without the suite behaves as
before.

## Trade-off

A failed repair costs one more verification before the same park. No check is weakened: lint,
including fmt, must be green over what lands. `#3007` still holds for every other lint red.
