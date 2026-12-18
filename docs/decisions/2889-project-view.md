# 2889: the Project view (PROJECTS)

Decision: a page `mason://projects` with one card per registered project, served by a new
`ViewKind::PROJECTS` / `ProjectsView` that is computed for every project whatever the
subscription's project filter says. The page's colour logic and health rules are pure and tested
(`mason_core::project_health`, `ProjectCardTone` in Swift MonitorCore and Compose core).

## Health rules (`crates/core/src/project_health.rs`), worst first

The first rule that holds names the line and opens its address. The level is that rule's level.

| # | level | condition | line | opens |
|---|-------|-----------|------|-------|
| 1 | error | a develop freeze from post-land (source other than `ci`) | "Develop is frozen: <reason>" | landing |
| 2 | error | a freeze from the base-branch CI watch (source `ci`) | "The base branch is red" | landing |
| 3 | error | a landing batch in phase `red` that is running | "N landing batches are red" | landing |
| 4 | error | tasks in `failed` | "N tasks failed" | section/failed |
| 5 | error | tasks in `needs_attention` (stuck) | "N tasks are stuck" | section/needs_attention |
| 6 | error | the latest finished release build failed (train phase `failed`) | "The latest release build failed" | releases |
| 7 | warn | `ProjectLanding.holds` not empty | "Landing is held: <first hold>" | landing |
| 8 | warn | masond update drain hold | "Landing is held for the masond update" | landing |
| 9 | warn | a testing pause is active | "A testing pause is on" | landing |
| 10 | warn | known-red debt above zero | "N tests are known red" | landing |
| 11 | warn | in-flight tasks with the `slow` flag | "N tasks are waiting longer than usual" | home |
| 12 | warn | a release waits on the owner | "A release waits for you" | releases |
| - | ok | none of the above | empty | empty |

`active` is false when a pause (project or global) is in force, or when no task is in a step
state and no release build is open.

## Colour

Not active: plain surface, controls band `projectInactive`. Active: whole card `projectOk`,
`projectWarn` or `projectError` by health. Tokens added to `clients/tokens.toml`.

## Alternatives not taken

Rules 11 and 12 reuse the daemon's flags rather than new measurements. The controls send the
existing commands; no new command or event kind was added.
