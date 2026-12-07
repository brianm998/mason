# 1657: a measured coverage map of every exit script

Status: proposed (owner-requested change, made outside the pipeline). It touches protected paths: `scripts/exit/**` (s1667), `.mason/mason.toml` (comments only).

Decision: the daemon keeps a map, `exitcov/exitcov.kv` in its data directory beside the test map, from each runnable exit script to what it was measured to do: the functions it executed (`path::fn`), the files holding them, the repository files it opened, the hash of its own text without comments, and the commit. A background pass (`exitcov_job.rs`) makes it on GitHub runners or a node, never on this machine: it plans which scripts need measuring, splits them by weight over up to 12 runners (four at a time), and each runner (`masond exitcov-job`) builds the workspace with `-C instrument-coverage` in its own `target/`, runs each of its scripts with its own `LLVM_PROFILE_FILE` directory (so every binary the script starts, `cargo test` filters included, writes profiles attributed to it) and, on Linux, under `strace -f -e trace=openat,open,execve`. Entries are carried over from the last map for scripts whose text and everything they ran or opened is unchanged, so a refresh measures only what a change touched (by the same rules as a selection, decision 1658).

Why: the selector matched words. A change to `daemon.rs` picked 144 of 906 scripts, six of which run it; task #1641 ran 186 scripts, about 175 runner-minutes, and exit scripts are the long pole of the test step. The owner's rule is that narrowing comes from what the files changed and what tests measurably cover, never from names.

Details that matter:

- Scripts that exit red or run over 900 s under measurement are left out of the map; selection then runs them in every task. What they covered is not what they cover when they work.
- Files opened by the toolchain (`cargo`, `rustc`, linkers, found by following `execve` per pid) and build inputs (`Cargo.toml`, `Cargo.lock`, `build.rs`, `.cargo/**`, `rust-toolchain*`) are not recorded as reads: every script that runs `cargo` opens every manifest, and a change to one is answered by the crate rule of decision 1658.
- A map made without `strace` (macOS) records `traced = 0`. It cannot say what a script opened, so a changed file that is not Rust source selects every script. On Linux the job refuses to run without a working `strace`.
- A map older than seven days is not used. After three failed runs in a row the daemon raises an alert (`exitcov`), backing off an hour, doubling, up to a day.
- The first map after a deploy: it is started by the pass within about five minutes of the daemon starting, or at once by `masond exitcov-request` (writes `exitcov/request`; the pass looks every 30 s). Until it exists every task runs every script and says so ("exit-scripts: no coverage map yet; running all N").
- `masond exitcov-select [--map FILE | --data-dir D] BASE HEAD` prints what a change selects and why, in any repository, without changing anything.

Not decided here: how often a full map is rebuilt beyond the daily refresh; whether the `exit-scripts` suite should also be bound to `crates/**` in the impact map now that its selection is narrow (today only a change to `scripts/**` or `scripts/exit/**` names it for a task; the landing `exit` tier runs it over every batch).

See 1709: a develop-step check (an agent's `run_check`) no longer runs this selection, only the task's own exit scripts and the ones that were red for it; the test step and the landing batch still did. See 1762: from then the test step runs the same short list, and only the landing batch (and base runs) use this selection.
