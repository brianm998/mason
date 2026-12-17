# 2799: a newer update request replaces the waiting one

Status: accepted (needs the owner's approval: `crates/daemon/src/update.rs` is protected).

A request while a built update waits for landing replaces it instead of being refused; during fetching, building, testing or taking over it is still refused. The replacement is guarded like any request, against the waiting target as well as the running one, before it is stored. The wait's deadline is not restarted. A failed replacement is reported and the waiting update goes ahead. Update now never waits for a build.

Alternative rejected: a cancel endpoint for the waiting update. It would still take two takeovers to get both changes.
