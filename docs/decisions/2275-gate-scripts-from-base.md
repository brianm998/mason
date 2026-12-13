# 2275: gate scripts run from a read-only copy of the base commit

Decision: `[testing] gates` globs name the scripts suite commands run; `crates/daemon/src/gates.rs`
writes them from the base commit to `<data_dir>/gates/<project>/<sha>/` (files and directories
0555, a `.complete` marker written last, temp dir renamed into place, a day's idle prunes), and
every local suite spawn gets `MASON_GATES`. Remote runs carry the base's files under
`.mason-gates/` in the snapshot (`remote::snapshot_gated`); the node (`node_run::job_env`) and
`mason-run.yml` make the relative value absolute. A task's edit to a gate script is tested by the
old one. Alternative rejected: only recording the edit via PROTECTED, which does not stop the
self-grading. Not verified: run against a live masond, node or GitHub.
