# 3021: hold a check without runner units as a wait

Status: accepted

## Context

4010ecbd88 refuses to push a GitHub run that holds no runner units. It returned a plain error,
so a lint check at the end of its placements failed the batch instead of holding it.

## Decision

`collect_placed` sends such a check to `wait_after_pickup`, which asks for the lease itself.
The refusal that is left in `remote.rs` is `Fail::Environmental`, which landing reruns and
then holds. Nothing is pushed without units.
