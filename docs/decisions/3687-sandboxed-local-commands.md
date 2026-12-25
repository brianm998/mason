# 3687: A project's sandbox also wraps the commands the daemon runs on its own machine

Status: accepted on the owner's approval of the change (stage s3934, task #3813; SR-02).

## Context

A project with `sandbox` on had its agent sessions confined, while code the agent wrote ran as
the owner, unconfined, in checks, suites and script steps. This closes item 4 of decision 3396.

## Decision

1. The sandbox setting covers the daemon's local commands: script and test steps, `run_check`,
   the landing re-test and the other users of the check runner, a suite's command and the base
   check. There is no separate switch. `sandbox = "none"` (the default) changes nothing.
2. The read boundary is the agent's (decision 2675): credential stores, MASON's data and
   configuration and other checkouts are denied, the step's own paths carved out. Cargo's
   `credentials.toml` is denied too.
3. Writable: the worktree, the main `.git`, the task's cache, the result and progress files,
   `CARGO_TARGET_DIR`, the project's `task_cache`, the Xcode store, DerivedData, SwiftPM's cache
   and, in the Cargo home, only `registry`, `git` and its lock and cache files. The agent CLIs'
   home directories are not writable.
4. The network follows the project's setting: open, or the allowlist proxy.
5. A command that cannot be confined (binary missing; an allowlist under bubblewrap) does not
   run. The step fails and says why.
6. **Nodes and GitHub runs are not wrapped.** A node is another daemon on another machine (or
   account) that does not get the project's setting; a GitHub runner is a throwaway VM. An owner
   who needs the boundary there must not send that project's runs there.
7. The project is found from MASON's worktree and landing directories first, then from git, so a
   command cannot shed the sandbox by rewriting its worktree's `.git`.

## Trade-offs

- **Writable caches.** A build writes into the Cargo registry, DerivedData and the SwiftPM
  cache, so confined code can poison a later build that runs unconfined. Per-project caches
  would close this at the cost of cold builds.
- **Writable main `.git`.** As for agent sessions: a hook or a config line written there runs
  when git is next run outside the sandbox. Narrowing it is separate work for both.
- **Other caches are not listed** (`~/.cache`, sccache, uv, npm, Gradle). A suite that writes
  there fails under the sandbox; point it at the worktree, the task cache or `CARGO_TARGET_DIR`.
- **The allowlist is strict.** It denies loopback servers a test binds, and its default hosts do
  not include package registries. Such a project needs `network_hosts`, or an open network.
- **Tools that need the owner's secrets or MASON's data fail**: signing with the Keychain, an
  SSH push, `mason run` (it reads the daemon's address from the data directory).

## Consequences

Turning the sandbox on can now turn a green suite red. Nothing changes for a project that leaves
it off.
