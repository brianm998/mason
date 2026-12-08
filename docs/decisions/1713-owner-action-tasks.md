# 1713: owner-action tasks live in the world, not in `Task`

## Cause

Some release steps only a person can do. They need to be tasks that no agent claims and that close
themselves when MASON can see the work done.

## Decision

The kind is a checklist per task id in `World` (`owner_actions`), filed by a new event
`OwnerActionFiled`; ticks are `OwnerActionTicked`. A new field on `Task` would have changed struct
literals in `attention.rs` and `selfguard.rs`, which are protected, for no gain: the kind is only
read by `derive_activity`. This change touches no task trust source. If the owner prefers `Task.kind`, those literals need
the owner's approval. (The new `scripts/exit/s1723.sh` is under the protected exit-test path.)

Names only: the adapter reads the `name` field of the four list endpoints and nothing else, and an
item that carries a `value` is refused at filing.

A tick is allowed only for an item the token cannot verify. Where the token can read the names, the
API is the truth and a tick would hide a missing secret.

## Verification

`cargo test -p mason-daemon --test it owner_actions`, `cargo test -p mason-engine --test
owner_action`, `cargo test -p mason-adapters --test github names_`, `bash scripts/exit/s1723.sh`.
