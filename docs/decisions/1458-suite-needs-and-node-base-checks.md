# 1458: a suite says what it needs, and a node's red is checked on that node

Status: proposed (touches verdict logic; waits for the owner's approval).

## Context
Placement inferred a suite's tools from its name (`remote::toolchains`): `swift*` needs Xcode, `compose*` Java, everything else Rust. Suites needing an Android SDK, `xcodegen`, `uv` or `claude` went to any node with cargo. The last-round base check ran on the coordinator, which had the tool, so a node's missing tool read as "passes at base; your change breaks it".

## Decision
1. `[suite.*] needs`: command names and `env:NAME`. Anything else fails validation.
2. The coordinator asks each node about the needs of its projects' current definitions, in the query of the status request (an older node ignores the query; a new settings key would have been refused). A node is sent a suite only if it reports all of them true, so an older node takes none.
3. A node run that fails within 30 s of its phase's start with exit 127, or with a line starting with a `*-MISSING` marker, is environmental: the node is held back from that suite (or command) for 30 minutes. The same run finding the same on the same node again is judged.
4. The last-round and repeat base checks of a red noted on a node run on that node only.

## Why
- The once-per-run limit in 3: without it, a change that itself makes a command exit 127 would wait for ever in a project that only runs on nodes.
- The 30 s limit: a command that ran longer did work before failing, and that is a result.
- In 4, "the same placement" is not enough: another node may have what the first lacks.

## Consequences
- A red that is the node's alone (a held port, a missing tool no suite declares) is now red at the base there too. It goes into the known-red ledger with a fix task that names the node, and the step goes on. Before, it failed the task. The ledger is not per host, so the test is excused on every host until a run proves it green.
- A base check on a node holds the one base-run lock while it waits, up to 10 minutes for room.
- A quick red whose output starts a line with `*-MISSING` on a node is run again elsewhere. It is still judged there.
- `needs` is not checked on the coordinator or on GitHub.
- Only the checks in `exhausted.rs` follow the red to its node. The suites' baseline comparison and the command path's `basecheck::excuse` still run on the coordinator.
- The held-back list is in memory.
