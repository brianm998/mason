# Pilot: Star's known gaps and the owner's live setup run

Part of the releases series (design record #1682). Star releases from `release_github.sh`, which
pushes an annotated `release/X.Y.Z` tag; two workflows then build and fill a draft. This page is
the hand list of Star's gaps, the steps for the owner's live setup run, and how to compare the
session's gap list with the hand list. The in-repo rehearsal case is
`crates/daemon/tests/it/release_setup_star_like.rs` (exit script `scripts/exit/s2157.sh`). Its fixture
is synthesized; the Star repository was not read to write it.

## The hand list

| Id | Gap | Evidence the rehearsal fixture models |
|----|-----|----------------------------------------|
| H1 | No bump script: the version is edited by hand in one Swift source file | `AppVersion.swift`, the script's comment |
| H2 | Tags carry no build number, so two builds of one version cannot coexist | the `git tag -a "release/$v"` line |
| H3 | Two workflows can each create a draft | `draft: true` in both workflows |
| H4 | GitHub's generated notes are empty (direct-ci, no PRs), yet the app shows the published release's body | `generate_release_notes: true`; the update sheet |
| H5 | A manual dispatch uploads to TestFlight, so there is no safe dry run | `workflow_dispatch:` and `altool --upload-app` |
| H6 | A retry once moved a tag | `git tag -f`, `git push -f` |
| H7 | Local tags are stale against the remote | `git describe --tags` on a clone missing remote tags |
| H8 | The Xcode project's `MARKETING_VERSION` is rewritten only at build time | the build script's `sed` |

## The live run (the owner does this)

1. Open the Releases page for the Star project and press the gear to start the setup session.
2. Confirm the start. The session surveys the repository first (step `inventory`).
3. Answer the cards it asks (for example, one train or two). Take the recommended answer unless you know better.
4. Wait for the `inventory` and then the `plan` step to show as done. Do not steer the session
   toward the hand list: the point is to see what it finds unaided.
5. Copy the session's gap list and the tasks it filed.

## Comparing the session with the hand list

Make a table with one row per H1 to H8: found (yes/no), the `file:line` the session cited, and the
task it filed for it. Check each cited `file:line` against the repository.

Every gap the live run misses becomes a follow-up, filed as a task: a change to
`prompts/release-setup.md` (the instructions) or to `templates/release/` (the templates), naming the
gap id and what the session said instead. A gap found without evidence counts as missed. Any gap the
session finds that is not on the list is added to the list here.
