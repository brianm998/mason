# 1830: placement by measured run time

Status: accepted (task 2029).

A node with a free unit was always chosen, however slow it was for a suite (cargo-build 28 min on the node against 3 on GitHub). Placement now compares the node's median run time of the suite's last runs (at most 10, none older than 48 h) with GitHub's median plus its median wait for a runner, and leaves the node out when it is slower than `[nodes] slower_max` times that (default 1.5; 0 turns it off).

- With no history for the node or for GitHub, or for a suite that may not run on GitHub or a project with no `[remote_runs]`, nothing changes: a new node or suite is tried.
- The filter sits where the nodes with room are listed (`nodes::rooms_with_notes`), so a new run, a check waiting for GitHub (`node_room_for`, `best_room`) and a suite request (`hop_room`) all follow it. The reason is put in the GitHub placement's `why`.
- Runs are kept in a new store table `placement_times` (a migration step), keyed by project, suite key (`refusal_key`) and host (node id, or `github`). A run cut off counts as its limit.
- Two runs in a row of one suite key cut off at the limit on a node keep that key off the node for 30 minutes through the `refuse` table (with its own reason); then one run tries again.
- `node_room_for` and `best_room` honour `prefer = "github"` as `hop_room` does, but only where the project has a `[remote_runs]` (else nothing could wait for GitHub). A project's `[remote_runs] prefer` overrides `[nodes] prefer`.

Consequences and limits:
- A node excluded for being slow gets no new runs, so its history ages out only after 48 h; there is no probe run.
- A landing check with no suite (`best_room(.., None)`) has no key and is placed as before.
- Runs a split check sends to a node in shards (`node_split`) are not recorded.
- The refusal after limit hits is in memory: a daemon restart forgets it (the history stays).

Not verified: a real node and GitHub (the exit script `s2055.sh` and the unit tests use data and a fake GitHub); the exit script was not run here; `mason hosts` text was not looked at beyond the placement `why`.
