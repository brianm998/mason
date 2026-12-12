# 2266: an unknown `it` module runs its module

Decision: when the coverage map has no record of an existing `tests/it/<x>.rs`, select
`-- x::` rather than the whole binary. Why: follow-up tasks editing modules that landed after the
last map rebuild ran the whole daemon `it` binary. Risk: tests of that module that depend on
another module's helper are not picked; `main.rs` changes still run whole. Incremental refresh
and the age display are left for a follow-up; not verified against a replay.
