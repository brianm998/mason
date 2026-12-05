# Releases

This is the reference for the releases series. Other tasks of the series build on
these words and shapes; keep them stable.

## Glossary

- `train`: one independently versioned stream of releases of a project.
- `build`: one run of a train, with a version and a build number.
- `build number`: an integer that only goes up for the train. Never reused, never
  reset when the version changes, may have gaps.
- `version`: a semantic version such as `3.0.4`. Several builds may share one version.
- `tag`: the git tag of a build, default `v{version}-{build}`.
- `draft`: the private GitHub release of a build, titled `{version} (build {build})`.
- `visibility`: whether a build is private or public (see below).
- `outcome`: how a build run ended (see below).
- `private destination`: a place MASON uploads to that the public cannot see.
- `public`: visible to everyone; set only by the owner, outside MASON.

## Release train

A train is one independently versioned stream of releases. Most projects have one.
ReelVault is the demanding case: from one repository it ships desktop builds (macOS,
Linux, Windows), a macOS app, an iOS app and an Android app. Today that is one `v*`
tag that fires three workflows. Later it may become one train per client.

## Build

A build has: a version, a build number, a tag (default `v{version}-{build}`), a draft
GitHub release titled `{version} (build {build})`, its base sha, the previous build,
the last public release, its trigger, landed changes (may be zero), incoming changes
(may be zero), artifacts, errors, notes and steps.

Build numbers are allocated at the `version` step. A failure spends a build number,
never a version: a retry is the same version with the next build number.

## Private and public

MASON automates only the private part. It builds, uploads to private destinations
(TestFlight testers, Firebase App Distribution, a Play internal or closed track) and
leaves a draft. Making a build public is the owner's step, done outside MASON:

- publishing the draft on GitHub;
- releasing the build in App Store Connect;
- promoting it on Play.

Several drafts of one version pile up on GitHub; that is expected. MASON never
publishes. It observes GitHub, notices when a draft has been published and records the
build's visibility.

## Visibility

- `draft`: private, waiting for the owner. Set by MASON when the draft is created.
- `public`: the owner published it. MASON records it after seeing it on GitHub.
- `superseded`: an older draft once a build with a higher build number of the same
  train is public. Derived by MASON.
- `discarded`: the owner deleted the draft. Recorded by MASON when it sees the draft gone.
- `failed`: the build run failed after upload; the draft is marked failed. Set by MASON.

An owner action wins over a derived value. Visibility is a separate axis from the
run outcome.

## Outcomes of a build run

- `ready`: every private destination is confirmed and the draft is complete. The tag
  and draft stay.
- `failed-before-upload`: nothing left the building. The tag and the draft are removed.
- `failed-after-upload`: a build may have reached a store. The tag and the draft stay,
  the draft marked failed, so the failed jobs can be re-run. Any attempted upload
  counts as having left the building.
- `unconfirmed`: MASON could not confirm the result. The tag and draft stay; resume by
  watching the tag.
- `cancelled`: stopped by the owner. Before any upload was attempted the tag and draft
  are removed; after one, they stay.

## Steps

A build run goes through eight steps, in order: `releasable`, `gate`, `version`,
`bump`, `push`, `build`, `destinations`, `draft`.

| Step | What it does | Failure | Outcome | Tag and draft |
|------|--------------|---------|---------|---------------|
| `releasable` | checks there is something to release and secrets exist | nothing to release, secret missing | `failed-before-upload` | none exist yet |
| `gate` | requires green CI on the base sha | CI red or unknown | `failed-before-upload` | none exist yet |
| `version` | decides the version, allocates the build number | rule cannot decide | `failed-before-upload` | none exist yet; number spent |
| `bump` | edits version and build files | edit fails | `failed-before-upload` | removed (if created) |
| `push` | pushes the bump commit and the tag | push rejected | `failed-before-upload` | removed |
| `build` | CI builds artifacts from the tag | a job fails before any upload | `failed-before-upload` | removed |
| `build` | same | a job fails after an upload started | `failed-after-upload` | stay, draft failed |
| `destinations` | uploads to private destinations | upload fails or is attempted | `failed-after-upload` | stay, draft failed |
| `destinations` | same | result not seen in time | `unconfirmed` | stay |
| `draft` | creates the draft and notes | draft cannot be completed | `failed-after-upload` | stay, draft failed |

Any step: the owner cancels, giving `cancelled`.

## Release contract

A train must meet these items. The setup session's gap analysis walks this list.

- **C1** Tag scheme: the tag includes the build, default `v{version}-{build}`.
- **C2** Version and build source: where the current version and build number are read from and written to.
- **C3** Version and build rule: how the next version is chosen; the build number only goes up.
- **C4** Change scope: which changes belong to a build (landed and incoming, since the last build).
- **C5** Start: how a build is started (trigger, schedule or webhook).
- **C6** Progress: how MASON follows the run, step by step.
- **C7** Outcome: how the run's result is read back and mapped to one of the five outcomes.
- **C8** Resume: how an interrupted or unconfirmed run is picked up again by watching the tag.
- **C9** Artifacts: what the build produces and where each is kept.
- **C10** Draft per build: each build has its own draft titled `{version} (build {build})`.
- **C11** Notes since the last public release: the draft's notes cover everything since then.
- **C12** Secrets checked first: required secrets are verified at `releasable`, before anything is built.
- **C13** CI gate: the build starts only on a green base sha.
- **C14** Private destinations: where uploads go, all private, and how each is confirmed.
- **C15** Nothing public: the train never publishes, submits for review or promotes.

## Where configuration lives

- How a train releases lives in the repository: `.mason/release.toml`, a protected
  path, edited through the Pipeline editor.
- When it releases (triggers, webhook URLs, token refs) lives in the machine-local
  registration, as `[schedule.*]` does today (`crates/daemon/src/ci_schedule.rs`).

## Names

The pure crate is `crates/releases`; the daemon module is `crates/daemon/src/releases/`.
`crates/daemon/src/release.rs` stays the update channel (the daemon updating itself).
`docs/RELEASING.md`, MASON's own release procedure, is unchanged.

## Out of scope

Anything public: store review submission, Play production, publishing packages, update
feeds. Release branches with backports.
