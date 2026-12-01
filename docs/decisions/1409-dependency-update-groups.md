# 1409: Dependency updates are a `deps` schedule fed by the project's own command

**Context.** MASON pins its own GitHub Actions with Dependabot (#1129), but the Cargo, SwiftPM, Gradle and npm dependencies of the projects it runs are updated by hand. Renovate is the model: a minimum release age, grouping, automerge rules, and conflicted update branches regenerated instead of merge-resolved.

**Decision.**

- A recurring job `kind = "deps"` in the project's local overlay. Its `command` runs on a clean checkout of the base and prints one release per line, tab separated: ecosystem, name, from, to, published (Unix seconds), notes URL. The daemon asks no registry itself, so ecosystem knowledge stays with the project.

  ```toml
  [schedule.deps]
  kind = "deps"
  every = "weekly"
  command = "sh scripts/outdated.sh"
  min_age = "7d"          # the default
  queue = ["patch"]       # default: nothing; every group waits for the owner
  ```

- The list fails as a whole, naming the line, when any line is malformed, when the command exits non-zero, or when it prints more than 1 MiB. Nothing is filed. A command whose tool exits non-zero for "something is outdated" has to turn that into exit 0.
- Registry text ends up in a task body, so every field is restricted to a small character set and the notes must be empty or an http(s) link. Release notes are linked, never copied.
- The rules are pure (`crates/core/src/deps.rs`): releases younger than `min_age` and majors are dropped; patch is "major and minor equal", minor is "major equal"; versions that are not dotted numbers (pre-releases, build metadata) are dropped. Of several eligible releases of one dependency at one level the newest stays, so a young release does not hide an older settled one.
- One task per (ecosystem, level), titled `Dependency updates: <ecosystem>, <level>`, at Normal priority, starting by exploring, with trust `OwnerAgent`. It is proposed unless `queue` names the level. While a task with that title is open, the group files nothing.
- An open group task whose branch conflicts with the base (`git merge-tree`, exit 1 only; any other git failure is reported and nothing is deleted) is canceled with its branch and filed again. The new task follows `queue`, so one the owner had approved waits for approval again: its content may differ.

**Consequences and limits.**

- Conflicts are looked for only when the schedule runs. Between runs, the test step or landing may meet the conflict first and send the task back to resolve it as usual.
- A conflicted task whose group has no eligible release any more (the base already has them) is left open.
- A rejected or canceled group task is filed again at the next run while the releases are still listed. There is no per-version "ignore".
- A running group task's text is not updated when newer releases become eligible.
- As with Cargo's own rules not applied here, `0.1` to `0.2` counts as minor although it may break; it is proposed unless `queue` includes `minor`.
- No command is shipped for any ecosystem, and no project's overlay is changed.

No protected file changes: `crates/definition/src/filing.rs` and `protect.rs` are untouched, and no gate, limit or budget changes.
