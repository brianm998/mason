# 1702: a build waiting for compile notices a finished one, and may run on a node

Decision: a self-update build, a node-runtime build and (in place) the monitor build look for a
finished result on every poll of their `compile` lease and stop without building when it appears.
When the local slot would be waited for (or `build_on_nodes = "always"`), the build runs on a
paired node with a free job slot and the needed toolchain; the coordinator checks the returned
binaries are Mach-O of the right architecture, **signs them itself** and installs them as a local
build does. `never` turns it off. A node that fails, or is refused, falls back to the local build.

Why: the 2026-12-06 update sat 30 minutes on a held slot while the build was made by hand
elsewhere and the update never noticed, so masond had to be restarted. The signing rule does not
change: the Developer ID key stays in the coordinator's keychain and a node signs nothing.

Protected paths touched, and why (needs the owner's approval): `crates/daemon/src/update.rs`
(`with_compile_lease` gains the `done` check and returns `Option`; `build_leased` uses it, tries a
node first, and records where the build ran; `UpdateCfg` reads `build_on_nodes`). The scheduler
(`sched.rs`) is untouched; the "would the lease wait" probe opens and closes an ordinary lease.
The binaries come back gzipped so a runtime fits in a job's 64 MiB result; no limit is changed.
