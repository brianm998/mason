# MASON working on MASON

MASON can land its own changes. This page says what that means, what stops for you, and how to turn it on. **It is off until you register the repository as a project**: nothing in the repository does that.

## Turning it on

Copy `docs/examples/mason-self.project.toml` to `<config dir>/projects/mason.toml`, point `path` at your checkout, and start (or restart) `masond`. The `[self]` section is what makes the project MASON's own. The repository's `.mason/mason.toml` is its pipeline and `.mason/landing.toml` how it lands (a batch at a time, straight to `develop`, after each task's own test run and a build of the batch's union; see "What landing checks").

## What landing checks

A task's test step runs its suites on the task's own tree. Landing then merges up to `max_size` tasks into one integration branch, and that union is a tree no test step has seen. MASON's own `.mason/landing.toml` has no batch tier, so no suite runs over it. Three things stand between that union and `develop`:

- **Conflict markers are refused.** A branch whose diff against the base adds a line that starts with seven `<` or seven `>` is refused at `submit_change` (with the file and line), by `run_check` (even where the owner has skipped testing for the task) and, last, by the landing job, which sends the task back before it joins a batch. Lines the base already has do not count; a fixture or a document that has to quote a marker must not start it in column 1.
- **The build floor.** When a project has no batch tier and no CI checks the batch, landing runs the `build` of the test step's suites that the impact map selects for the batch's diff (for MASON, `cargo test --workspace --no-run` in the integration worktree, whose build directory stays warm). It compiles and links every test without running one. A suite with no `build` has nothing to run, and a tree that already has green evidence for a suite (a task's own test run leaves it) is not built again. A red build goes down the red ladder like any red; its rerun rung builds again rather than running the whole suite.
- **A red base is nobody's red.** When the floor is red, landing builds the base alone first. If the base does not build, nobody is blamed, nothing lands, the batch ends with a note saying so and the `redbase` alert is raised until a batch builds again. (Before this, a base that did not build made the ladder blame the first task of every batch in turn.)

A force (`mason task force`) lands past the floor, as it does past every verification; the marker check still applies to it. Skipping a task's testing (a debt) does not skip the floor: the floor is the batch's, not the task's. Its build takes a compile slot (one per batch), so a task whose tests were skipped still waits for a slot at landing.

## Secrets and banned words

The same three paths that refuse conflict markers also read what a change **adds** for secrets and for words that must never reach git, in every project. The secrets are a short built-in list: private-key headers, GitHub tokens (`ghp_`, `gho_`, `github_pat_`), `sk-ant-` keys, AWS `AKIA…` ids, Slack `xox…` tokens, and a `password`, `secret` or `token` assigned a quoted value of 16 or more characters that has a letter and a digit. A line that only looks like one ends with a `mason:allow-secret` comment; landing records each such line in the batch's `content-scan.log` (under `<data>/batches/<id>/`). The banned words are yours and live **outside the repository**, because committing the list would put into git exactly the words it keeps out: `~/.config/mason/banned-words.txt` (the daemon's config folder) for every project, and `~/.config/mason/banned-words/<project>.txt` for one, merged. One entry a line, matched without regard to case: a literal, or `re:` followed by a regular expression; `#` starts a comment line. The files are read at each scan, so an edit needs no restart. No comment allows a banned word. Replies and logs name the file and line and mask what matched, so neither the list nor a secret is echoed. A list that cannot be read, or has an unusable expression, fails the landing and says which line. Only added lines are read: not commit messages, file names, binary files, or text that a later commit removed again. To try it by hand: `masond contentscan --repo . --base origin/develop`.

## Importing issues

The example has **no tracker section**, so the poller never runs for the project: an issue filed on GitHub does not become a task, and nothing but a note says so. `mason doctor` prints `issues on <owner/repo> are not imported; see docs/self-hosting.md` for a project whose repository has a GitHub remote and no `[tracker]`; `mason task refresh N` says the same with the config path; the monitors' landing page has a tracker line per project (off, polling, or stopped with the reason).

To turn it on, uncomment the `[tracker]` block at the end of `docs/examples/mason-self.project.toml` in your project file (`<config dir>/projects/mason.toml`), set `repo`, and restart `masond`. The token is given as a **reference**, `env:NAME` or `file:/path`, never the token itself; a literal token is refused.

- **Token scope:** read access to the repository's **issues** is all that polling needs (a fine-grained token with *Issues: read*; a classic token with `public_repo`, or `repo` for a private repository). Add **write** (*Issues: read and write*) only if you want MASON to mirror comments and closes back to the issue when the task lands or fails; without it, mirroring fails quietly and the work is not held up.
- **Say who you are on the tracker.** In `[tracker]`, `owner_logins = ["your-login"]` lists your logins there; the token's own account counts too. Local user names do not. With neither, every author is an outsider (`mason doctor` notes an empty list).
- **Outside issues need the label.** An issue by one of those logins is imported as it is. Anyone else's is ignored until someone with triage rights puts the project's `label` (default `mason`) on it, and it is then filed with outside trust. Pull requests are never imported.
- **A tracker shared with another pipeline: `require_label = true`.** In `[tracker]`, `require_label` (default `false`, which is the rule above) makes the label decide for everyone: an issue is imported only if it carries `label`, whoever filed it, so the owner's unlabelled issues are left to the other pipeline. Trust does not change: the owner's labelled issue is filed with owner trust, anyone else's with outside trust. An open issue that was imported, whose task was canceled, and that does not carry the label is not listed as waiting (it is not MASON's). If the label is put on an issue that was imported without it and whose task was canceled, the next look files it as a new task; an issue that had the label when it was imported and was then canceled is not filed again (use `mason task relink`). Non-boolean values are refused. `mason doctor` prints which rule is in force.
- **First poll:** every open owner issue is imported in one batch. Items over a `[self]` limit (`max_open`, `per_week`) stay unimported and are tried again at each poll; that is intended. `mason doctor`, the landing page and an alert say how many issues wait for a slot and which.
- **Order:** turn it on only when task dependencies are honoured (they are, since Stage 42): `Depends on #N` lines and GitHub's blocked-by links make issues meant to run in a chain run in order.
- **When it stops:** a permanent error (a 401 or 404: a wrong token or repository) stops the poll and raises an alert with the reason. Fix it, then `mason task refresh N` on any task of the project asks once more.

## What stops for you

Before a self-change may join the landing queue, the **running** daemon looks at its diff. It stops, and waits for you, if the change

- touches a **gate** (`.mason/`, `scripts/exit/`, `scripts/check-*.sh`, `scripts/gen-*.sh` (run by the daemon when changes land), CI workflows, `deny.toml`, `clients/features.toml`, the golden logs), **verdict logic** (`crates/testing/`, how suites run, the self-test), a **guard** (the network guard, the step contract, webhook verification, how work is merged, batched and promoted, updates and rollback), a **budget** (resources, the scheduler, leases), **trust** (outside-text fencing, who may answer, trust sources, configuration layers, definition validation), or the **self-change rules** themselves (`protect.rs`, `selfguard.rs`); or
- **weakens a check anywhere**, even in files nobody listed: a removed assertion or test, a deleted test file, an ignored test, a raised limit (a number that went up under a name like `max`, `limit`, `timeout`, `budget`, `retries`), a lowered floor (`min_*`), or a broadened skip (`|| true`, `exit 0` in a script, `continue-on-error: true`, `skip = true`).

The scan reads only what the task adds on top of the freshest base (a base merged into the task does not count). A *new* file under `scripts/exit/` is not held by its path, and `|| true` after `kill`, `rm`, `wait`, `trap` or a probe is not a broadened skip, and nothing in a Markdown file is one, since prose runs nothing (decision 0122); the hold text is one short line with file and line of each finding (decision 0019).

**The list was widened (task 2373).** Also protected: the **gate scripts** the suites run from the task's own worktree (`scripts/build-suite.sh`, `clippy-suite.sh`, `run-changed-exit-scripts.sh`, `select-exit-scripts.sh`, `cargo-only.sh`, `record-exit-weights.sh`, `rustdoc-bootstrap.sh`, `lib-target-dir.sh`, `daemon-shard.sh`, `scripts/*.py`, `scripts/lib/**`); **release trust** (`scripts/package/**`, `scripts/install.sh`, `scripts/release-version.sh`, `.github/actions/**`, which run with signing secrets); the **store migrations** (`crates/store/src/migrations.rs`, `crates/store/migrations.lock`); **build inputs** (`Cargo.toml`, `crates/*/Cargo.toml`, `build.rs`, `rust-toolchain.toml`, `.cargo/**`, `.gitattributes`); **agent settings** (`.claude/**`, `CLAUDE.md`); the **test-selection code** (`crates/daemon/src/affected.rs`, `covmap.rs`, `covtext.rs`, `scope.rs`, `exitcov.rs`, `exitcov_job.rs`, `definition_selection.rs`, by exact path; decision 2814); and the submodules of `suites.rs` and `protect.rs`. A *new* file under any of these is held like an edit; only `scripts/exit/**` is exempt. **By default (`holds = "owner"`) a change to this list stops for your approval.** Only an explicit `holds = "review"` makes it record and not stop: a protected-only change then lands once tests and review are green, and it is listed in `mason self`. Later tasks that edit `CLAUDE.md`, `Cargo.toml` or a crate manifest are held for you by default.

`crates/store/migrations.lock` is also **append-only against the base**: `append_only` in `.mason/landing.toml` names files whose base lines (comments and blank lines aside) must stay first and unchanged. A task that edits, removes or reorders one is sent back with the first differing line, and the assembled batch is checked again before promotion.

Everything else lands freely.

The list is compiled into the daemon. A change to the rules cannot take effect without passing the rules that are running, and the files that hold them are on the list. A change that adds a file claiming nothing is protected is held anyway, because the running rules do not read the candidate. You can **add** globs under `[self] protect = [...]` in your project file; no change can remove one.

**Opting out: nothing waits for a person (an explicit `[self] holds = "review"`).** Since task 2381 the default is `holds = "owner"`, and an unreadable change waits for you under either setting. With `review`, whether a change is valid is decided at test and review, where the context is, not by someone reconstructing it at the end. A change that the weakening scan (advisory) finds weakening a check (a removed assertion or test, a raised limit, a skipped test, an `|| true` on a gate, a deleted exit script or a removed `grep -q` check line in one) goes back to development with the file, the line and what was found, like any red test, and fails after the step's rounds if it is not fixed. A change that only touches a protected file lands once its tests and review are green; `mason self` lists it as approved by `review`, with what it touched. The scan is a hint, not a control: it reads the diff only, so an early `return;`, arithmetic in a limit, a renamed constant or any change of logic gets past it. Review and the tests are the control. Without that key (or with `holds = "owner"`) you get the Stage 17 behavior described below, where either waits for you.

The task shows why it waits (`mason task show N`), the alert says so, and `mason self` lists what is held. Approve with `mason task approve N`, from your own identity: anyone else is refused and the attempt is recorded. **An approval is for that exact diff at that exact commit**: the landing job resolves the branch's head once, the gate, the hold (`mason self` and the task show its short SHA) and the landing pin all use it, and `mason task approve` refuses with "the branch moved since you looked: re-check" if the branch has moved. A different diff, or the same diff at a different head, is held again. A branch that moves after approval ends its landing step red ("the branch moved after the self-guard approved <sha>") and is gated again. **Approve in advance (`holds = "owner"` only).** `mason task approve-protected N` (or the monitor's "Approve protected file changes" toggle in the task detail, `--off` to clear it) lets that task's protected-only change go on without waiting while you are away; the hold is recorded as approved by you in advance, with the files touched, and turning it on releases a task already waiting. It never covers a weakening finding (that keeps `mason task waive-weakening` or the exact-diff approval) or a change that could not be read. It is stored per task, off by default, and under an explicit `holds = "review"` it has no effect and says so.

## Every project: `.mason/**` and `.github/workflows/**` wait for you

In a project with no `[self]` section, a task whose change touches `.mason/**` (the pipeline
definition and landing rules) or `.github/workflows/**` (CI) waits for you before it lands, with
the files named in the hold. Nothing else in such a project waits, there is no weakening scan, and
no limits apply. Release it with `mason task approve N`, in advance with
`mason task approve-protected N`, or for a window with `mason approve-protected-always`.
A registration key `protect_minimal = false` turns this off for a project (the old behaviour).
Once the daemon updates, expect these alerts in projects that edit those paths.

## Runners: GitHub-hosted only

A test (`crates/daemon/tests/it/sr05_runner_labels.rs`) refuses a workflow or a `runs_on` in `.mason/mason.toml` that names anything but the hosted labels it lists: a custom label, a runner group, or a reusable workflow from another repository. A new hosted label is added to that list in the same change.

Four workflows are dispatch-only (`workflow_dispatch` and no other trigger): `mason-run.yml`, `release.yml`, `ios-testflight.yml` and `ios-crashes.yml`. A fork cannot dispatch them. `mason-run.yml` alone takes its runner from an input, so anyone with write access can dispatch it with any label.

The test cannot stop an outside pull request: GitHub runs the pull request's own copy of its workflows, and the same pull request can edit the test. Only repository settings do, and the owner sets them on GitHub (MASON does not read or change them):

1. Settings > Actions > Runners: register no self-hosted runner for this repository. This is the setting that enforces it: with no runner, no label or group has anything to run on. In an organization, also set every runner group (organization Settings > Actions > Runner groups) to not allow public repositories, or to leave this repository out.
2. Settings > Actions > General, fork pull request approval: require approval for all external contributors, and read a pull request's `.github/**` changes before approving its run.
3. Settings > Actions > General, "Workflow permissions": read repository contents only.
4. In a private repository, under "Fork pull request workflows": send neither write tokens nor secrets to fork pull requests.

## Limits

Open self-tasks, tasks filed per week, and agent steps per period (the cap on spend: token cost is not recorded yet, so steps are what is counted) each have a limit in `[self]`. Filing past a limit is refused with the number and the limit, by the command line, the API and the tracker import (an issue left unimported is looked at again later). `mason self` shows where each stands. The urgent fix task the landing freeze files is not counted: restoring the base comes first.

**`max_open` counts only tasks doing or about to do work.** Running, queued-and-claimable, paused and waiting-on-owner tasks count. A task held behind unlanded blockers, and a proposed task, spend nothing and are not counted; a held task joins the count when its blockers land and is never refused then. `mason self` reads "2/3 open (4 held behind others, not counted)" (see `docs/decisions/0032-self-open-readings.md`).

**The weekly cap counts only work MASON starts for itself.** `per_week` counts tasks whose trust is not the owner's: agent proposals and outside issues you labeled. Tasks you file (the command line or API as the owner, the monitor, a tracker issue by an owner name) are not counted, and neither is a task cancelled before any agent step started. `mason self` reads "N of 10 this week (M of yours not counted)", and the refusal says how many of the counted are agent or outside tasks. **Limits are for resources and for work MASON starts for itself, not for how many tasks you file.** `max_open` and `max_steps` count and refuse only tasks that are not yours, like `per_week` (decision 0026). `mason self` shows how many of yours are open ("N of yours open, not limited"). The cooldown after a rollback still stops every filing, yours included, and the holds on protected files stay. **An owner identity can therefore file any number of tasks.** What bounds your own work is the machine: at most `llm:claude` agent sessions run at once (default 10; set `[llm] claude` in `resources.toml` or `mason resources limit llm:claude N`, which survives a restart), and while a local compile runs, a further one starts only while CPU use is below `compile_cpu_max` (default 50%, `[cpu] compile_cpu_max` in `resources.toml`); the first always starts, because CPU use is the whole machine's and another pipeline's builds must not hold every MASON compile back; the rest wait in the queue and `mason resources` says why ("compile waiting: CPU 71% > 50%"). See `docs/decisions/0022-self-cap-readings.md` and `0026-limits-readings.md`. **Red fixes' reports pass the weekly limit** (decision 4452): a proposal filed by a step of the fix task of an incident or of a known-red entry is not held by `per_week` and does not count towards it, up to 20 a week for each project, and neither does the strong session of a stuck incident. `max_open`, `max_steps`, the cooldown, the duplicate check and `[proposals]` still apply.

**CPU use alone does not protect the machine.** A test run spends most of its time on disk and process launches, and work blocked on a stalled disk reads as idle, so the CPU gate admits more compiles exactly when the disk can take no more. Two more limits cover that. At most `compile_jobs` compiles and test runs go at once (default 3, `[cpu] compile_jobs` in `resources.toml`, 0 for no count), until you set a count live: `mason resources limit compile N` or the stepper in the Compilation section of the monitor's home page, which replaces `compile_jobs`, survives a restart and still leaves the CPU and disk gates in place. That section lists what is compiling, what waits, and why each one waits. **A landing is not held by the CPU.** A batch's verification unblocks every task in it, so it goes ahead of all other pipeline work and starts whatever CPU use reads and however recently another compile started; it still needs a free slot, enough disk and memory, and a build disk that answers. **One order for every queue (#1273).** Tracker priority first (urgent, high, normal, low), then the time the task was first admitted (earliest first), then the task number; a landing goes ahead of priority and a debt payment last. How far along a task is does not count, and nothing ages: `[order] priority_first` and `max_wait_s` are still read and ignored. A person's command and a landing keep their places. **A hung command loses its slot.** Every 30 seconds the daemon reads the CPU time of each compile holder's processes. One that used under 1% of a core since it was last seen busy shows "no CPU for N min" on the home page, and a task's command that stays that way for `[cpu] compile_idle_kill_s` (default 1800, 0 never) is stopped, which frees its slot and says so on the home page. A person's own `mason run` is only shown, never stopped. No further one starts while the build disk is slow to create a file (`[disk] stall_ms`, default 2000, 0 for off): the daemon tries it every two seconds on the data directory and each `task_cache`, a slow answer counts for 60 seconds, and the wait reads "compile waiting: the build disk took 21.0 s to answer (limit 2.0 s)". A stall holds nothing back while no compile is running, so one that is not MASON's cannot stop the queue. **Nor while macOS's syspolicyd is swamped.** It scans every new executable the first time it runs, signed or not, and a workspace build makes about 180 large ones; on 2026-11-16 that kept it at 7 cores until the owner's session was killed. So no further compile starts while it uses `[cpu] syspolicyd_max_pct` CPU or more (default 300, that is three cores; 0 for off), read every 5 s and held for 30 s; the wait reads "compile waiting: syspolicyd is at 640% CPU checking new programs (limit 300%)". Like a stall, it never holds the first compile (decision 0495). **A syspolicyd that is down or stuck holds every new start.** While it is missing, or while the daemon's `ps` or a tiny new script (started only while syspolicyd stays over the limit) has had no answer for a minute, new step hosts and every other new non-Apple process wait, no takeover happens, and an alert says so; running work is left alone. A `ps` or script still running after ten minutes is killed and asked again, so the hold lifts by itself once `syspolicyd` answers. Restarting the Mac is the only fix tried for a stuck one.

**A step that takes too much memory is stopped.** Each step's host reads the real memory of the step's processes once a second (on macOS the physical footprint, which includes what was compressed; on Linux resident plus swapped memory). A program's own limits do not replace this: a JVM with `-Xmx512m` passed 100 GB of native memory and took a 256 GB Mac down twice on 2026-12-28.

- **One process.** The limit is an eighth of the machine's memory, at least 16 GB and at most half: 32 GB on a 256 GB machine, 16 GB on 128, 64 or 32 GB, 8 GB on 16 GB. The largest honest processes measured were a benchmark at 9 GB, `rustc` at 7 GB, a JVM at 5 GB and `llvm-cov` at 2 GB. Set it for a machine with `[memory] step_limit_mb` in its `resources.toml` (read at the start), and for one suite with `memory_limit_mb` in `[suite.<name>]`, which wins on every machine and is held to three quarters of its memory. 0 means no limit.
- **What happens.** The process is killed and its step ended. The result is no result: not a red round, not a red base. The task fails with the cause `memory_limit` and the program, its memory and the last test in the output, and is not retried by itself. A landing batch ends with the same reason, and its tasks are tried again at most three times. In an agent's session only the process is ended.
- **The whole machine.** `masond` reads it every second. Under a sixteenth free, or more than half of the memory's size compressed with under a quarter free, no further step starts while others run. Under a 32nd free, or more than three quarters compressed with under a quarter free, twice in a row, the largest process of any step is ended; that step has no result and is retried. The kernel's own pressure level is not used for this: it read normal through both crashes.

Each stop is listed for an hour among the things that need you, and stays in `memory.kv` in the host's directory.

**A test run need not hold a build slot.** A workspace test run compiles for a minute and then runs tests for many more, mostly launching processes, so CPU stays low while it keeps a `compile` slot that a waiting build could use. Give the test step a build and the two are queued apart (the starry pipeline's separate test slot). Put `build` next to `test` in the project's overlay (`~/.config/mason/projects/<id>.toml`), or `build = "..."` on the test step in `.mason/mason.toml`:

```toml
test  = "cargo test --workspace"
build = "cargo test --workspace --no-run"
```

The step then runs `build` first, holding one `compile` slot, and gives the slot back. Then it runs `test`, holding the step's `uses` without `compile`. Name a class there to cap test runs, like `uses = { compile = 1, test-suite = 1 }` with `[resource.test-suite] count = 1`; with nothing left in `uses`, test runs are not counted at all. A build that fails is red with its output as the feedback, and the tests do not run. `run_check` and landing's re-test after a moved base run the same two phases. `MASON_HELD` names what each phase holds (`compile` while building), and the build's log is the step's `build-r<run>.log`. Without `build` nothing changes: the test command holds all of `uses`. `mason config set step.test.build '...' --for 2h --project <id>` overrides it for a while.

## A cache directory for each task

Every step of a task gets `MASON_TASK_CACHE`, a directory MASON owns under the data directory (`c/<task>`) and creates before the step starts. MASON removes it when the task lands or is canceled, and the reconcile sweep removes any whose task is landed or canceled (or failed more than `task_cache_keep_days` ago) and has no running job. A running task's directory is never touched.

To give each task its own cargo target without the cleanup being your job, set `CARGO_TARGET_DIR=$MASON_TASK_CACHE` in the project's `test` and `build` commands. Parallel tasks still cannot see each other's generated code, and nothing is left behind. The cost is that each task's first build compiles every crate (80 to 215 seconds measured for this repository).

For Xcode projects, `xcode_cache = "$HOME/.cache/mason/xcode-cas"` in the project file (off by default; Xcode 26 or later) gives every task one shared compilation cache: each command of a step or `run_check` on this machine gets `XCODE_XCCONFIG_FILE` naming a settings file that turns the cache on and maps the task's paths to fixed names. The log of a run that used it ends with `xcode cache: H hits, M misses`, and the store is pruned when its disk is under `[disk] floor_gb` (`docs/stages/s1416.md`).

To keep dependencies warm across tasks, add a shared compiler cache: install `sccache` and set `RUSTC_WRAPPER=sccache` in the same commands. Compiled dependencies are then reused from sccache's own store, while workspace crates still build per task. This is optional, and the daemon does not depend on sccache. The project file is yours to change; MASON only provides the directory and its cleanup.

## Pushing outside landing: `mason push`

A session or a person that has to push to the base uses `mason push [--project P]` from its worktree, never `git push`. The daemon fetches, puts the worktree's commits onto the tip (a conflict is refused), and checks that commit with landing's own functions: the `lint` tier, the build of each product the changed files touch, and the selected tests with the regression set, holding slots as `mason run` does. Green, that commit is pushed as a fast-forward. If the base moved meanwhile it is folded in, and lint and the build run again only when the move can change the result. Red prints the failing check and its output and pushes nothing. Uncommitted changes are not pushed.

`mason push --override "REASON"` skips the tests, never lint or the build. It is recorded as a `push-override` intervention and the new tip is tested at once.

`mason push --install-hook` writes a `pre-push` hook (`crates/daemon/hooks/pre-push`) into the registered clone, prints it, and never replaces a hook that is already there. It refuses a plain push to the base; MASON's own git runs no hooks, so landing is not stopped. The hook is local and `git push --no-verify` passes it: the outside-push watch still tests whatever arrives.

## Gate scripts run from the base

`[testing] gates = ["scripts/*.sh", ...]` in `.mason/mason.toml` lists the files the suite commands run (the build and clippy runners, the exit-script runner, the test sharder). MASON writes those files from the base commit, read-only, to `<data dir>/gates/<project>/<sha>/` and gives every suite run `MASON_GATES` pointing there; the commands say `${MASON_GATES:-.}/scripts/...`. A run on GitHub or a node gets the same files under `.mason-gates/` in its snapshot. So a change to a gate script is tested by the base's copy and takes effect only after it has landed. To test a new runner, land it first or run it by hand. Exit scripts (`scripts/exit/**`) and `scripts/tests/**` are the tests under test and still come from the task's tree. The protection starts when the daemon with this code runs (`mason update`) and the definition declares `gates`: until then `MASON_GATES` is unset and `${MASON_GATES:-.}` is the worktree, as before.

## The pipeline's worktrees

The reconcile sweep clears up what finished and idle tasks leave under the data directory. It never deletes a branch, never touches a worktree a running step, step host, landing batch or owner session is using, and never removes a dirty one (uncommitted changes, or HEAD off the task's branch). The keys go in the project file; the defaults are shown.

```toml
worktree_keep_canceled_h = 24  # a canceled task with its branch kept; at once if the branch is already in the base
worktree_keep_failed_h   = 72  # a failed task
target_idle_h            = 12  # build output of a worktree with no step this long
landing_scratch_keep_h   = 48  # a landing worktree (l/<project>-b<N>) unused this long
landing_scratch_max      = 2   # and no more than this many of them
build_outputs            = []  # more build output, e.g. ["DerivedData", "app/out"]
```

`mason task revive` and `mason task retry` add a removed worktree again from the branch; `mason task open`, an owner session and a diagnosis do too. Build output means a directory git ignores that is named `target`, `build` or `.build`, or listed in `build_outputs`; sources and uncommitted files stay. While the data directory's disk has less than twice `disk.floor_gb` free, the sweep removes build output from every worktree with nothing running, oldest first, without waiting for `target_idle_h`. After anything is removed, the definition's worktree setup commands run again before the task's next step. A removal moves the directory into `<data dir>/trash` and deletes it in the background, one at a time.

`mason disk` lists what the worktrees take, by kind and task state, what the next sweep would free and what is left alone and why; `mason disk clean --dry-run` lists only that; `mason disk clean` (owner only) runs the sweep now. The monitors' Disk section shows the totals. A repository's own session worktrees (`.claude/worktrees` and the like) are not MASON's and are not counted or touched.

## Another pipeline on the same machine

A second pipeline (star's starpipe, say) can queue with masond instead of keeping its own lock queue, so the two share one arbiter. Nothing changes until it sends the new fields.

- `mason run --pipeline NAME [--priority urgent|high|normal|low] [--progress N] --needs ... -- CMD` (and `pipeline`, `priority`, `progress` on `POST /leases`) queues the command as that pipeline's work. `--priority` defaults to normal; `--progress` is how near landing the work is, 0 to 6 (default 0), and counts as `6 - progress` steps remaining.
- `mason hold --needs R[,R...] [--exclusive] --pipeline NAME --label L [--pid P]` queues the same way, prints one line, `granted`, when the lease is granted, and then holds it until its stdin closes, `--pid` exits or it is signalled. That is how a long-lived process holds an `llm:claude` slot for one session. It takes the kernel locks as `mason run` does, so a killed holder frees them at once and the daemon drops its lease.
- **The ranking rule.** Outside work is ranked as pipeline work, interleaved with MASON's own tasks by the same order: priority (urgent 0 to low 3), then when the request arrived (outside work has no task start), then arrival number. So outside urgent goes before any MASON high or normal task, and outside normal waits behind every MASON normal task that started before it and passes a MASON low one. `--progress` is accepted and does not order anything. **A person's `mason run` (no `--pipeline`) always goes ahead of outside work**, and outside work never ranks as a person's whatever it sends; a `task` field sent with `pipeline` is ignored.
- **One count.** An outside `llm:claude` hold counts against the same `[llm] claude` limit as MASON's agent steps; there is no separate pool. With the limit at 2, one MASON agent step plus one outside hold leaves the next agent step waiting.
- **Visible.** `mason resources` and `mason status` list outside holders and waiters with the pipeline name and label ("starpipe #483 develop: waiting for llm:claude (2 ahead)"); the JSON holders and waiting entries carry `pipeline`. The two monitors do not list them yet.

## Tracker imports start proposed

An issue the tracker imports becomes a **proposed** task, with the issue number, title, body and link on it, and waits for you: `mason task approve N` or the monitors' Approve button. Nothing an outside signal creates starts without it; that is why. Set `import_as = "queued"` under `[tracker]` in the project file in your machine config to have every imported issue start at once, as before; an issue's own text cannot set it. Dependencies still import in order, and a proposed task whose blockers have not landed shows as proposed and held behind them.

Proposed tasks spend nothing, so `max_open`, `per_week` and `max_steps` never refuse them (only the rollback cooldown does); the limits apply when you approve and the task starts. When a limit does keep a queued import out, the alert reads "5 issues not imported (#...): 10 self-tasks are open and the limit is 10", `mason task list --pending-issues` and both monitors list the issues with the reason, and it clears when they import.

A task titled `... (GitHub #N)` that no issue is linked to is adopted by issue #N instead of being imported a second time. If an open issue is linked to a cancelled task, the alert says so; link a live task with `mason task relink <id> --issue N` (owner only).

## Intake

Issues filed by people other than the owner reach you through an **Intake** page on the monitors (and `mason intake`), for every project with a tracker. Each open issue is in one stage:

- **imported**: the owner's issue, or a labelled one; it became a proposed task (see above).
- **candidate**: an outside issue MASON did not take. It is listed with why, and nothing starts from it.
- **filtered**: it matches `ignore_labels` or comes from a bot. It is counted, never listed.
- **dismissed**: you hid it; it comes back when the issue is edited, or with `undismiss`.
- **refined**: with `refine = "auto"` a read-only LLM session reads a proposed issue and says what it needs (at most `refine_max` runs per issue, at least `refine_quiet_s` apart).

Commands: `mason intake list [--project P] [--all]`, `mason intake take <project> <issue#> [--as proposed|queued] [--priority P]`, `mason intake dismiss <project> <issue#> [--reason R] [--comment]`, `mason intake undismiss <project> <issue#>`. Take, dismiss and undismiss are owner only.

Config keys under `[tracker]`: `owner_logins` (your logins on the tracker), `require_label` (import only labelled issues, for a tracker shared with another pipeline), `ignore_labels` (globs for issues to filter), `refine` (`auto` or `off`), `refine_max`, `refine_quiet_s`. `mason doctor` prints the counts and refine mode per project and warns when `require_label = true` has no `ignore_labels`; `mason init` and the Add Project wizard ask whether a GitHub tracker is shared and offer both keys.

Trust: taking an issue is the owner's act. An issue's text, labels or comments cannot take it, set `import_as`, or lift a dismissal. What a reporter writes is data to the refine session.

A plugin tracker supports intake by implementing `tracker.list` as a full open listing, with `created_ms` and `url` on each item, and, optionally, `tracker.add_label` (the owner took an issue) and `comments`. See `docs/plugin-protocol.md`.

## The port

`masond` listens on **127.0.0.1:7423** unless told otherwise, so a monitor that is open when the daemon restarts (an update, a changed limit, a crash and relaunch) finds it in the same place. It listens on loopback only; nothing beyond this machine can reach it. `daemon.json` in the data directory (`pid`, `port`, `started_ms`) is still written after the bind and is what the command line and the monitors read, so a different port works too.

Change it, in order of precedence:
- `masond --port N` (`--port 0` asks the OS for a free port every start, as the tests and `--demo` do);
- `[daemon] port = N` in `daemon.toml` in the config directory (`~/.config/mason/daemon.toml`):
  ```toml
  [daemon]
  port = 7500
  ```
  An invalid `daemon.toml` stops the daemon from starting and names the file.

**When the port is taken** by another program, `masond` exits with status 1 and says which port, who holds it (the pid and program, when `lsof` can tell) and how to change it. It never picks another port by itself. Stop the other program, or set a different port as above. A second `masond` on the same data directory is refused before this (`a daemon is already running here (pid N)`). `mason update`'s self-test binds no port, so it never meets the live daemon's.

The monitors (SwiftUI and Compose) and the command line read `daemon.json` again when a connection fails. A monitor shows "Daemon restarting, reconnecting…" and retries after 1, 2, 4 and 8 seconds, then every 10, and resumes from the last event it saw; it also notices a changed `pid` or `started_ms` while connected, and no message or reply for 15 seconds counts as a stall. The command line reads the file once more after a refused connection. See `docs/decisions/0029-fixed-port-readings.md`.

## The watchdog

An open monitor is the only thing inside MASON that can say the daemon is down, and nothing inside the daemon can say it when it is dead or wedged (launchd restarts a dead `masond`, not a hung one). `scripts/mason-watchdog.sh` runs outside it, once a minute, using only `/bin/bash`, `/usr/bin/curl` and `/usr/bin/say`, so it still runs while `syspolicyd` is down.

Each run reads the port from `daemon.json` and asks `GET /status` with a 20-second limit (`/status` goes through the worker pool and the store's writer, so a wedged daemon does not answer). Two failures in a row is **down**: it speaks with `say` and sends through `[ntfy]` in `notify.toml` if there is one, repeats every 30 minutes while down, and says once when the daemon is back. A changed `pid`, or `uptime_s` under 60, on three runs in a row is **crash-looping**, said the same way. Where `say` is absent (Linux) the speech is skipped. State is kept in `mason-watchdog.state` beside the data directory.

To install on macOS (edit the script path first):

```
cp docs/examples/com.example.mason-watchdog.plist ~/Library/LaunchAgents/
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.example.mason-watchdog.plist
```

To remove: `launchctl bootout gui/$(id -u)/com.example.mason-watchdog`. `mason doctor` notes when no agent running the watchdog is installed. The script reads `MASON_DATA_DIR`, `MASON_CONFIG_DIR` and a few `MASON_WATCHDOG_*` variables (listed at the top of the script) for a non-default setup.

## A rollback

If a new build crashes three times in five minutes, the daemon rolls back (Stage 16). That also starts a **cooldown** (`cooldown_h`, default 24) during which no self-task may be filed, and files **one proposal**, waiting for you, with what is known about the failure.

## Privacy

**A filing inherits the lowest trust in its ancestry.** A proposal from an agent whose task, or any task above it through who filed it, has outside trust becomes an outside task: always proposed (even with `blocks_task` or a `[proposals]` policy that queues outside work), counted against the outside limits, and shown with source `outside`. The owner approves it to let it run (decision 2600).

Self-proposals stay in the local tracker. Nothing about a self-task, and nothing from another project, is published anywhere by this. Without write access (`[self] access = "fork"`), `mason proposal publish N --preview` shows the redacted text and `--confirm` sends it upstream; client code is never attached (decision 0042).

## The update channel: `green:<branch>`

`update.toml` takes `channel = "green:develop"`. The candidate is then not the tip of `develop` but the newest commit of it whose post-land run or full test (the `cargo-workspace` suite, which covers the daemon, the CLI and the landing crates) is green. A run red only in tests the known-red ledger holds counts as green. An urgent range (as `.mason/update-priority.toml` classifies it) may go before the full run, once the suites its own range selects (`cargo-workspace`, `cargo-unit`, `lint`) are green on that commit. `mason update --sha <commit>` and Update now keep working as before: they are the owner's override. The status and `mason update --check` say which commit is the newest green candidate and why each newer one is not (no run yet, red). The owner switches `update.toml`; the example is `channel = "green:develop"` in place of `channel = "branch:develop"` (decision 3136).

## Restarting masond, and config edits

A stop by SIGTERM or SIGINT (`launchctl kickstart -k`, `launchctl stop`, ctrl-C) logs `masond stopping: SIGTERM` (or `SIGINT`) at INFO, writes `stopped` for the running sha to `<data>/runtimes/boots.log` and exits 0. A stop is not a crash: `stopped` ends a start in the three-crashes-in-five-minutes count, so restarts do not roll back a good build. Step hosts keep running. A restart with no such line was not a stop by masond: look for a crash.

To apply an edit to a registration file (`~/.config/mason/projects/<P>.toml`) do not restart: run `mason project reload [--project P]`. It makes the file the current registration: every step run reads it when it starts, so the next step run of every task uses it (admitted before the reload or not), and a step already running keeps what it started with. It says which top-level keys changed. (A pipeline definition differs: a task keeps the one it was admitted under.) `path`, `base`, `remote` and `[self]` cannot change live: the command refuses, names them, and a restart is then needed. A new registration file also needs a restart. A successful reload is not followed by a restart: a restart only happens for those cases (a changed fixed key, a new registration file, a new build), and each one re-queues the in-flight test steps, so batch them.

## Debug info in dev and test builds

The workspace `[profile.dev]` uses `debug = "line-tables-only"`, and dependencies get no debug info. Panics and backtraces still show file and line. To get full debug info back for a local debugging session, set `CARGO_PROFILE_DEV_DEBUG=2`. The `release` profile used by self-update is unchanged.

## Code tiers

`.mason/tiers.toml` says how critical each piece of code is, by what goes wrong if it breaks and nobody notices for a day. **C0 integrity**: durable state is lost or unverified code lands (the store, landing, verdicts, test selection, trust, self-update). **C1 flow**: work stalls or is misrouted, visibly (scheduler, placement, remote runs, providers). **C2 features**: owner-facing features that no verdict reads; a path no rule matches is C2. **C3 presentation**: views and text. Rules are `[[rule]]` tables with `tier`, `paths` (globs as in `protect.rs`, or `path::fn` for one function of a mixed file, `fn` may use `*`) and `reason`; the first matching rule wins and `path::fn` entries are checked first. Every protected path is C0. Only the owner edits the file (it is under `.mason/**`). Nothing reads it for a verdict, a selection or a placement yet: `mason tiers why <path[::fn]>` explains one decision, and a narrowed suite's report in `mason landing` adds a line "picked tests by tier: C0 12, C1 40, ..." (decision 2695).
