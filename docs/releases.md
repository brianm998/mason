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
| `releasable` | checks the train names no public destination, every secret it lists exists (see "Listed secrets"), and (GitHub Actions) the names of `[release.steps]` are in the workflows of the base commit | public destination, secret missing, no name mapped to `draft` or to one destination in the workflows | `failed-before-upload` | none exist yet; number spent |
| `gate` | requires the base not red, the local base equal to the remote's, no build of the train running, and green CI on the sha (an owner override is logged with its reason) | any of them | `failed-before-upload` | none exist yet; number spent |
| `version` | decides the version, allocates the build number | rule cannot decide | `failed-before-upload` | none exist yet; number spent |
| `bump` | edits version and build files and lands the commit on the base (skipped on `tag-only`); a build whose files already hold its values makes no commit and the tag goes on the base | edit fails, the base moved first | `failed-before-upload` | removed (if created) |
| `push` | creates the draft (MASON creates it; workflows only upload), then pushes the tag | draft not created, push rejected | `failed-before-upload` | removed |
| `build` | CI builds artifacts from the tag | a job fails before any upload | `failed-before-upload` | removed |
| `build` | same | a job fails after an upload started | `failed-after-upload` | stay, draft failed |
| `destinations` | uploads to private destinations | upload fails or is attempted | `failed-after-upload` | stay, draft failed |
| `destinations` | same | result not seen in time | `unconfirmed` | stay |
| `draft` | confirms the draft MASON created at `push` is there and complete; when no job or step mapped to `draft` was seen at all, the reason names the mapping and the jobs that ran | draft gone or incomplete | `failed-after-upload` | stay, draft failed |

Any step: the owner cancels, giving `cancelled`.

### Listed secrets

`releasable` judges the train's own `secrets` list, each in its scope, by the same lookup as
`mason release secrets` (task 4332). A name the `[services.secrets]` token reads as missing
refuses the build, ticked or not, and the reason names every such secret and the owner-action
task that asks for it. A name that cannot be verified (no token, token denied, lookup failed)
refuses only while an open checklist names it and it is not ticked.

MASON files one owner-action task for the missing names no open checklist holds: every
`recheck_s` seconds for the trains of the base's `release.toml`, and when a real build is
refused. A dry run only reports them. A name in a canceled checklist is not filed again; the
build is still refused and names it.

The name check of `releasable` (task 3857) reads job ids, job `name:` and step `name:` values of
the train's workflows. The refusal names the missing names, the registration file and the
workflow's job names; `mason project reload` applies the correction. A missing name of any other
step, or a second name for a step that has one, is a line in the build's notes. Nothing is refused
on a doubt: `${{ }}` in a name stands for any text, a matrix job may carry its values, a mapped
`<caller> / <job>` is accepted for a job that calls a reusable workflow, and a workflow that
cannot be read or understood (or calls a reusable workflow of another repository) is logged and
not judged. After a `draft` failure for an unseen name, correct the mapping and run
`mason release retry <id>`: it looks at the draft again without rebuilding.

### The runner

`crates/daemon/src/releases/runner.rs` drives the steps; the pure rules (gates, cleanup per
outcome, retry choice, resume point, lock key) are `crates/releases/src/release_run.rs`.

- The build number is recorded (`ReleaseBuildCreated`) before any step runs, so a refused gate
  also spends one. Every step writes its events; after a restart `Runner::resume` replays them
  and goes on at the first step not done. It never starts a build.
- One build per train at a time; trains whose bump commits go to the same branch share a lock.
- `push` calls the provider's `create_draft` (tag `{tag}`, title `{version} (build {build})`,
  never latest, idempotent by tag) before it pushes the tag. A rate limit on it is waited out,
  up to `[train.ci_wait] max_minutes`.
- The gate waits, up to `[train.ci_wait] max_minutes`, while CI is running, being rerun or not
  yet started, and while a rate limit or an outage keeps it from being read. An owner cancel ends
  it (and the wait for the draft) within seconds: the build is `cancelled`, and a cancel seen
  before the tag is pushed stops it with nothing bumped or tagged, a landed bump reverted.
- Cleanup: `failed-before-upload` deletes the tag and the draft and reverts the bump;
  `failed-after-upload` keeps all three and marks the draft failed. Nothing is decided while a
  run may still be going: a pushed tag whose run is not known to have ended is `unconfirmed`.
- Retry: after `failed-after-upload`, the failed jobs run again into the same tag and draft
  when the provider can; otherwise, and always after `failed-before-upload`, a new build of
  the same version with the next build number. A pushed tag is never moved. "Cannot" means the
  provider answers that it never will (an invalid request, or the run is gone); the new build's
  trigger then reads `retry: <why>`. A rate limit, an outage or a refused credential changes
  nothing: the retry is refused with the reason (and the wait, when known) and can be asked
  again. The provider is asked before the reply, whose mode is `rerun`, `recheck` (no job had
  failed, so only the run and the draft are looked at again) or `new-build`. When one workflow's
  rerun is accepted and a later one refused, the accepted run is followed and the reply names
  the other.
- Jobs that never got a GitHub runner (task 3734): when a run ends and every job that did not
  succeed or skip was never taken by a runner (no steps, and GitHub's annotation says it was
  not acquired), MASON runs the failed jobs again. The job `[release.steps]` maps to `draft` (by
  job name) may have failed beside them, since it lacks their assets: it is rerun with them
  (task 3806), unless a destination upload ran in the same run. Any other job that ran a step
  is not rerun by itself, nor is a build the owner cancelled.
- Beside a job that failed on its own (task 4333, decision 4055), only the jobs no runner took
  are run again, each alone, one per GitHub run at a time and at most twice per job, without
  pauses; the window below does not apply, and `max_minutes = 0` still asks for none. A job that
  ran a step is never asked for, though GitHub runs the dependants of a rerun job again, so
  nothing is asked when a destination upload ran in the same GitHub run, nor when a job was
  cancelled for another reason or the owner cancelled. When the dropped jobs have passed, the
  build's reason is the real failure, and `mason release retry` reruns only that job.
- It keeps asking for `[train.runner_wait] max_minutes` from the first such end (task 3822;
  default 720, range 0 to 1440, 0 asks for no rerun): at once, then after pauses of 5, 10, 20
  and then 30 minutes each. No rerun is asked for when its pause would end after the window; an
  attempt asked for inside it is followed to its end. An owner retry starts a new window, a
  daemon restart does not, and an owner cancel takes effect during a pause. While it waits the
  build is running, and its note, its `build` step and `mason release show` read
  `Waiting for a GitHub runner: iOS App (attempt 4, until 14:10)`. It holds its release lock, so
  another build of the train (or of a train bumping the same branch) is refused with "build in
  progress"; landings are not held. When the window closes the reason reads
  `iOS App never got a runner in 12 h, 9 attempts`, and no release-fix task is filed. A rerun
  GitHub refuses ends the build with that reason.

### A dropped job is built on this Mac (task 4335)

GitHub sometimes has no Mac for a job ("never got a runner"). That is not a failure of the
release: a recipe in the **machine's registration file** (`~/.config/mason/projects/<P>.toml`,
never the repository: these commands run with signing credentials) lets MASON build the job
here. `mason release show` and an alert then read `GitHub had no Mac; building <job> on this Mac`.

#### Recipe format

```toml
[release.local]
env_file = "/Users/you/.config/mason/release/star.env"

[release.local.jobs."OpenCV"]           # the job's name, as `[release.steps]` maps it
command = "./scripts/build-opencv.sh"   # run in a clone at the tag's sha
files = ["out/opencv.tar.gz"]           # paths in the clone that it makes
artifact = "opencv-macos"               # the workflow artifact these files stand in for

[release.local.jobs."Signed release"]
needs = ["OpenCV", "ffmpeg"]            # jobs whose files it uses
command = """
tar -xzf "$MASON_INPUTS/opencv-macos/opencv.tar.gz"
tar -xzf "$MASON_INPUTS/ffmpeg-macos/ffmpeg.tar.gz"
./release_darwin.sh
"""
files = ["dist/Star-{version}.dmg"]
time_limit = "90m"                      # default 60m

[release.local.jobs."TestFlight"]
needs = ["OpenCV", "ffmpeg"]
command = "./scripts/testflight.sh"
uploads = true                          # the command uploads to a store
marks_upload = true                     # it creates "$MASON_UPLOAD_MARK" before it uploads
```

| key | meaning |
|---|---|
| `command` | Run by the shell in the clone, with `VERSION`, `BUILD_NUMBER`, `MASON_INPUTS`, `MASON_UPLOAD_MARK` and the `env_file` values. |
| `files` | Files it makes, relative to the clone; `{version}` and `{build}` are filled in. |
| `needs` | Names of the run's jobs whose files the command uses. Default none. |
| `artifact` | The name of the workflow artifact the job uploads on GitHub. Default: the job's name. |
| `time_limit` | A duration. Default `60m`. |
| `uploads` | The command uploads to a store, though the job's name is not mapped to `destinations:*`. |
| `marks_upload` | The command creates the file `$MASON_UPLOAD_MARK` before it uploads anything. |

**Inputs.** `$MASON_INPUTS` is a directory with one folder per artifact of the run's passed GitHub
jobs, named as the artifact, holding the artifact's files (as `actions/download-artifact` without
a `name` lays them out). A needed job that was built here puts its `files`, by file name, in the
folder named by its `artifact`, else by the job. So set `artifact` on the producing recipe to the
workflow's artifact name and a command reads the same path wherever the job was built. The
directory is empty for a recipe without `needs`.

A project without recipes behaves as before.

- **When.** A job with a recipe that never got a runner is built here at once, on any attempt of
  the run, when no attempt of it ever ran a step of an upload (a job that uploads: no step at
  all). If MASON cannot read the earlier attempts, only the first attempt counts. It is not built
  while another job of the run failed of its own: fix or rerun that (`mason release retry`), and a
  job dropped then is built here.
- **Jobs that depend on a dropped one.** GitHub skips them. A skipped job whose recipe `needs` a
  job that was dropped or built here is built here too, after what it needs. `needs` is how MASON
  knows the dependency, so list every job whose output the command uses. A dropped or skipped job
  that has no recipe still needs GitHub, and the build says which. Only jobs `[release.steps]`
  maps (not to `draft`) are waited for.
- **Trying again.** A local failure before any upload is not final: GitHub's reruns go on, and the
  job is tried here once more when GitHub drops it again, or when GitHub cannot go on (its window
  closed, or a rerun refused). Two local tries per job (an owner retry gives two more). The build
  fails only when neither can go on, and the reason names both.
- **Room.** A local job takes a `compile` lease in the release work class, which ranks ahead of
  landing, test and develop work (`[order] classes`), so it is next when a unit frees; nothing
  running is stopped. With no room in 30 minutes GitHub is asked again. When GitHub cannot go on,
  MASON keeps waiting.
- **One at a time.** A job is never on GitHub and here at the same time. One local release job
  runs at a time on the machine. Jobs that upload go last, and only when nothing else is left that
  GitHub would have to run; after an upload from here GitHub is not asked again for that build.
- **How.** In a dedicated clone, `<data>/releases/<project>/local/clone`, at the tag's sha. MASON
  refuses when the tag on the remote is not at that sha, or the sha is not on the project's base
  or `release/<train>` branch. The `env_file` values are set for that process only and the log
  (`local/<tag>/<job>.log`) is redacted of them. MASON records `security list-keychains` before
  the job and restores it after, also after a kill, a time limit or a daemon restart. Nothing may
  open a dialog or appear on the screen; a job that waits for one ends at its time limit.
- **Uploads happen once.** A job whose name is mapped to `destinations:*`, or whose recipe says
  `uploads = true`, is never run again once its command started: if it fails, is interrupted or
  its end is unclear, the build is `unconfirmed`, and you look at the store. With
  `marks_upload = true`, one that ended before it created `$MASON_UPLOAD_MARK` uploaded nothing
  and may be run again. Any job that created the file, or printed
  `::release-step destinations:<name> start`, is taken to have uploaded. Set `uploads = true` when
  the upload is a *step* of the job in the workflow, because a job GitHub never ran shows no steps.
- **The draft.** When nothing is left, MASON takes the run's artifacts and the recipes' `files`,
  uploads those that match `[train.assets] patterns` (and their `.minisig`) into the same draft,
  replacing a file of the same name. A release that is not a draft is refused. The `draft` step
  then checks as usual.
- **Shown as.** `mason release show` and the build page read `built on this Mac (Xcode X)` on the
  `job:<name>` step. GitHub's Xcode may differ (djukebox pins 27.2; this Mac has 27.3).
- **Restart.** A daemon restart (a self-update too) kills a local job's command and restores the
  keychain list. It is then started again here from the beginning, without counting as a try,
  unless it may have uploaded (above): then the build is `unconfirmed`.
- **Retry.** After an upload from this Mac, `mason release retry` starts a new build instead of
  rerunning the old run, which could upload again.

#### Owner: the credentials file

GitHub does not give secrets back, so make the file from the original certificates and keys.

1. Export each signing certificate with its private key from Keychain Access as a `.p12`, and
   find the App Store Connect API key (`AuthKey_<id>.p8`) and the notarization credentials.
2. Write `KEY=VALUE` lines with the names the release scripts read, the same names as the
   repository's GitHub secrets (`mason release secrets <project>` lists them). Base64 a binary
   file with `base64 -i cert.p12`. A quoted value may span lines.
3. `chmod 600` the file. MASON refuses one that another user can read or that you do not own;
   `mason doctor` reports a missing or refused one.

#### Owner: the djukebox recipe

Add to djukebox's registration file, then `mason project reload --project djukebox`. Check each
command and file name against the release scripts in the repository first: they were not run.

```toml
[release.local]
env_file = "/Users/you/.config/mason/release/djukebox.env"

[release.local.jobs."Server"]
needs = ["Resolve version"]
command = 'PATH="$PATH:/usr/local/bin" ./release_darwin.sh --server'
files = ["dist/djukebox-server-macos-{version}.tar.gz", "dist/DJukebox-Server-{version}.dmg"]
artifact = "server"
time_limit = "90m"

[release.local.jobs."macOS App"]
needs = ["Resolve version"]
command = 'PATH="$PATH:/usr/local/bin" ./release_darwin.sh --mac'
files = ["dist/DJukebox-{version}.dmg"]
artifact = "macos-app"

[release.local.jobs."iOS App"]
needs = ["Resolve version"]
command = 'PATH="$PATH:/usr/local/bin" ./release_darwin.sh --ios --upload'
files = []
uploads = true
marks_upload = true

[release.local.jobs."macOS App Store"]
needs = ["Resolve version"]
command = 'PATH="$PATH:/usr/local/bin" ./release_darwin.sh --mac-appstore --upload'
files = []
uploads = true
marks_upload = true
```

### Assets, the visibility watcher and cleanup (task 1696)

- **Workflows only upload.** MASON writes the draft and its notes (`create_draft`, #1695). A
  workflow uploads its files to the draft that exists for the tag; it never creates a draft or
  writes a body. A repo whose workflows each run `action-gh-release` (star has two) must point
  them at the existing draft (`draft: true` with the tag), or they make a second one.
- **Expected assets.** In the `draft` step the runner lists the draft's assets
  (`ReleaseProvider::draft_assets`) and checks each `[train.assets] patterns` entry, with
  `{version}`, `{build}` and `{train}` filled in (`*` and `?` are wildcards): a pattern no asset
  matches fails the step and names it, and the build ends `failed-after-upload`. With
  `require_signed`, every matched asset needs a `<name>.minisig` next to it, else the step fails
  and names the asset. Each asset is recorded (`ReleaseAssetRecorded`): name, size, sha256, url.
  A provider that cannot list assets (script, plugin) passes only a train that expects none.
- **Never publish.** No code path publishes a release, edits `draft`, or marks one latest.
- **Visibility watcher.** The `release-visibility` loop (every 300 s, `MASON_RELEASE_VISIBILITY_POLL_S`
  overrides) asks the provider about every `draft` or `superseded` build of a configured train that
  ended `ready` or `unconfirmed`. Published: the build is `public`, and every older `draft` build of
  the train is `superseded`. Gone: `discarded`. A draft newer than the public build stays `draft`.
  `public`, `failed` and `discarded` builds are never asked about.
- **Cleanup.** `mason release cleanup <project> [--train T] [--yes]` (owner only; also
  `POST /releases/cleanup` `{project, train?, confirm?}`, which a protocol `raw` command reaches)
  lists the superseded drafts and, after confirmation, deletes each with `delete_draft`, asking the
  forge again first: a release that is now published is kept and noted `public`. Nothing runs it
  on a timer.
- **Draft cap** (task 2524). After a build ends `ready`, the daemon counts the train's MASON-made
  builds whose draft still exists (`draft`, `superseded` or `failed`, ended `ready` or
  `failed-after-upload`). Over `[train.drafts] keep` it deletes the oldest first: the draft, then
  the tag, asking the forge again before each (a release now published is kept and noted `public`).
  Never deleted: a published release, the newest `ready` build, a build still running, anything
  without a build record. Each deletion is visibility `discarded`, "over the draft cap of N", and
  the build number stays spent. A failed delete is logged and retried after the next ready build.
  See decision 2372.

## Release contract

A train must meet these items. The setup session's gap analysis walks this list.

- **C1** Tag scheme: the tag includes the build, default `v{version}-{build}`.
- **C2** Version and build source: where the current version and build number are read from and written to.
- **C3** Version and build rule: how the next version is chosen; the build number only goes up.
- **C4** Change scope: which changes belong to a build (landed and incoming, since the last build).
- **C5** Start: how a build is started (trigger, schedule or webhook). Besides the owner's start, the
  repository declares a default schedule in `.mason/release.toml` (`[train.schedule]`: `at = "03:30"`,
  `every_days`, `when_drained`, `settle`, `min_gap`), and a project's `[schedule.x] kind = "release"`
  (same keys, plus `train` and `enabled`) replaces it for that train or, with `enabled = false`,
  switches it off. Either starts private builds with the trigger `nightly` or `drained`; see
  decisions 1847 and 2583. A repository schedule waits for the train's first ready build.
  A registration table may instead take `after_run` (below), with the trigger `after-run`.
- **C6** Progress: how MASON follows the run, step by step.
- **C7** Outcome: how the run's result is read back and mapped to one of the five outcomes.
- **C8** Resume: how an interrupted or unconfirmed run is picked up again by watching the tag.
- **C9** Artifacts: what the build produces and where each is kept.
- **C10** Draft per build: each build has its own draft titled `{version} (build {build})`.
- **C11** Notes since the last public release: the draft's notes cover everything since then.
- **C12** Secrets checked first: required secrets are verified at `releasable`, before anything is built (see "Listed secrets").
- **C13** CI gate: the build starts only on a green base sha.
- **C14** Private destinations: where uploads go, all private, and how each is confirmed.
- **C15** Nothing public: the train never publishes, submits for review or promotes.

## Where configuration lives

- How a train releases lives in the repository: `.mason/release.toml`, a protected
  path, edited through the Pipeline editor. That includes the default schedule,
  `[train.schedule]`: `at` (local `HH:MM`), `every_days` (1 to 14, default 1: build at `at`
  only when that many days have passed since the train's newest build), `when_drained`,
  `settle` and `min_gap`; at least one of `at` or `when_drained`.
- The machine-local registration holds webhook URLs and token refs, and may override the
  schedule: a `[schedule.x] kind = "release"` table for a train replaces the repository's
  schedule for it entirely, and `enabled = false` on such a table turns that train's
  automatic builds off. `every_days` is accepted there too.
- A registration table may say `after_run = { workflow = "gherkin.yml", run_name = "Gherkin: full" }`
  in place of `at` and `when_drained` (it is refused beside them: those build the tip). It builds
  the commit that the newest green run of that workflow and title on the base branch tested, when
  that commit is ahead of the newest build's and holds more than release commits. So a train never
  goes backwards, one green run starts at most one build, and a failed build is not tried again on
  its commit. `every_days` and `min_gap` still apply. The runs are read at most every 10 minutes,
  with conditional requests, from the `[ci]` repository on GitHub; while they cannot be read the
  train waits. The gate judges the pinned commit: its own CI and that it is on the remote base,
  not the tip's state. If its CI is not green no build number is spent. When the commit is not the
  base's head, the bump commit has it as its only parent and only the tag reaches it (it waits
  under `refs/mason/release/<tag>` until the tag is out); the base gets no commit. A retry that
  makes a new build builds the tip. See decision 3988.
- A repository schedule is inert until the train has a build that ended `ready`, so landing
  a new release.toml never starts an unattended first build; the sidebar says "automatic
  builds start after the first ready build". A registration schedule starts as it always did.
- A train whose release run takes many GitHub runners should build nightly only (no
  `when_drained`) or with `every_days` of 2 or more: those runs share the account's job
  limit with MASON's own remote runs.

## The nightly release window

One scheduler for all projects (task 4291, decision 4124), set in `daemon.toml`:

```
[release_window]
mode = "off"        # "off" (default), "watch" or "on"
start = "23:00"     # local time; an end at or before the start is on the next day
end = "05:00"

[release_window.priority]
mason = 2           # higher goes first; 0 when absent
```

An unknown key, or a start equal to the end, is refused by name. A change needs a restart.

- **Candidates** are the trains with an enabled release schedule that has `at`, `after_run` or,
  when the train has neither, `when_drained`;
  `every_days` still applies, and a repository's schedule still waits for a first ready build.
  A train with no tickets landed since its last **ready** build is left out. A train whose newest
  build failed is not tried again until something new has landed.
- **A failure is not repeated every night** (decision 4198). While the newest failed build has
  an open release-fix task, the train is skipped and the line names the task. With no fix task,
  two builds in a row that reached the build step and failed at the same jobs or destinations
  put the train last and raise one alert, until a build ends ready or the owner clears the
  failed build. Builds no runner took and gate refusals are not counted. A landed fix task makes
  the train an ordinary candidate again, and the owner's `first` request overrides both rules.
- **Order and room** are decision 4034's (`mason_core::release_night`). While the number of
  free runners is unknown, one release runs at a time.
- **Runners** (decision 4201). A train needs, per platform, the median of the most jobs its last
  five builds ran at once; with none kept it runs alone. A release starts only when that many are
  free of the account's ceilings (`gha_ceiling`, `gha_macos_ceiling`), a full CI run counting at
  the cap it was started with. Otherwise it waits (`It waits for macOS runners: 4 of 5 in use,
  needs 2.`), a train that fits may go first, and at its last safe start it is carried to the
  next night. Counts older than 10 minutes, or unreadable, are unknown: one release at a time.
- **`off`**: each schedule keeps its own times, as before.
- **`watch`**: nothing is started and the schedules work as before. The night's record says what
  would have been started, and when; a train that would have started is counted as running for
  its usual length.
- **`on`**: the scheduler starts the builds (trigger `nightly`) through the same start and gates
  as `mason release start`. `at` and `after_run` no longer start a build by themselves;
  `when_drained` still does, only as below. A build the scheduler pins to a commit, a tested one
  too, has the trigger `nightly-pinned`.
- Before a start the CI of the commit and the state of the base are read. When either would
  refuse, no build number is spent, the reason shows on the project's release schedule, and the
  train is tried again after 10 minutes, the same night.
- **A busy pipeline goes first** (decision 4469). A release waits while task work waits for
  GitHub runners, seen on two looks in a row (`waits: 3 tasks need a GitHub runner`), and a
  build that would push its version bump onto the base waits while a landing batch of its
  project is being tested (`waits: batch #2512 is being tested`). A wait for a ticket about to
  land comes first. Still busy at the last safe start, the train is carried to the next night;
  after two such nights with no build of it since, the third does not wait for the pipeline.
  Runner room still applies.
- A running build is never cancelled when the window ends.
- **The owner's releases go first.** `mason release start`, a release plan and a retry's new
  build begin at once at any hour; while one runs, the scheduler starts nothing. A release-fix
  rebuild counts as an automatic release.
- **Drained builds keep out of the way** (`on` only). Inside the window the drained trigger
  starts nothing. Before it, no drained build starts that would still run when the window opens,
  by the train's usual length (an hour when unknown). The schedule's line says
  `waits for tonight's releases`.
- `mason schedule list` shows the night in one line, the row `release-night`. The record of this
  night and the one before is kept in the store, so a restart neither repeats nor forgets a
  night. A train is started at most once a night.
- Under each release schedule, `mason schedule list` shows what it is waiting for on a
  `next build:` line, once the daemon has looked at it since it started.

### Asking for one night

The owner can put projects first, or leave them out, for one night (task 4292, decision 4200):

```
mason release tonight <project>... --first | --skip | --clear [--json]
```

- A request belongs to the running night inside the window, and to the next one outside it. It
  is kept in that night's record, survives a restart and ends when the window closes.
- `--first` builds the named projects first, in the order given; a later `--first` goes ahead of
  an earlier one. It does not wait for a busy pipeline or for a ticket about to land, but it
  passes the same CI and base gates, and it does not start beside a release of the owner's.
- `--skip` builds none of the project's trains that night. With `mode = "on"`, `when_drained`
  and `after_run` start nothing of it either while the window is open. `mason release start` is
  unaffected.
- `--clear` takes back either request. The newest request for a project replaces its earlier one.
- Refused: a project with no release train, and any request while the scheduler is `off`. A
  project with nothing to release is accepted, and the answer says it will not build unless
  something lands. With `watch` a request changes only what is recorded.
- The protocol's `ReleaseCommand` has the actions `night-first`, `night-skip` and `night-clear`
  (`projects`); they are `POST /releases/night/request` `{request, projects}`, owner only.

### Seeing the night

`mason release tonight` with no project (`GET /releases/night`, `--json` for the answer itself)
prints tonight's order as a table (tickets, days since the last ready build, state, start,
request, reason), then last night's outcomes. The desktop monitors show the same as the Tonight
card at the top of the Releases page, the same for every selected project, with First tonight,
Skip tonight and Undo for the owner. The phone apps do not show the card yet. With `mode = "off"`
there is no card; with `watch` it says that nothing is really started. Outside the window it is
the plan for the coming night, at most five minutes old, taken without asking CI for a commit:
at the opening the scheduler may still wait for CI.

## Version and build rules

`crates/releases` (`history.rs`, `tags.rs`, `write.rs`) turns facts into answers; the daemon
gathers the facts (`GET /releases/version`, `mason release version <project> [--train T]
[--check X.Y.Z] [--json]`). Clients never compute any of it.

- **History** is the remote's tags (a local clone can be stale). A tag is read with the
  train's `tag` and `legacy_tags` patterns, never as plain semver: `v1.0.0-17` is version
  1.0.0, build 17. A tag that matches no pattern (`opencv-prebuilt`) is ignored. A tag with a
  record is as public as the record says; a tag MASON did not create is public, unless the
  provider reports its release as a draft.
- **Default version** (semver): N is the newest build's version. If no build of N is public,
  the default is N; otherwise the last public version's patch + 1. With no history, the
  version in the train's files, else 0.1.0. `calver` gives the date, `script` the hook's output.
- **Next build number**: one above the highest of the train's tags (local and remote), its
  build files, MASON's records, the `floor` and the `store_hook`'s output. It is never reused
  and never reset by a version change.
- **Validation** of a typed version, with the rule that refused it named: `well-formed`
  (`X.Y.Z`), `above-last-public`, `not-below-newest`, `tag-taken` (the tag with the new build
  number exists locally or on the remote).
- **Writers** replace the capture group of each file rule and read it back; a failure writes
  nothing. A `Cargo.toml` write also changes the workspace's own `Cargo.lock` entries.
- A crash report's release string resolves to its commit through the train's patterns.

## Names

The pure crate is `crates/releases`; the daemon module is `crates/daemon/src/releases/`.
`crates/daemon/src/release.rs` stays the update channel (the daemon updating itself).
`docs/RELEASING.md`, MASON's own release procedure, is unchanged.

## Out of scope

Anything public: store review submission, Play production, publishing packages, update
feeds. Release branches with backports.

## Release configuration

`.mason/release.toml` says how a project releases. It is read from the base commit, as
`landing.toml` is, parsed by `crates/releases` (no I/O), and is part of the Pipeline
editor's file set. Nothing about a project's tags, version files, build numbers or
workflows is known to MASON except through this file. Unknown keys are refused by name,
and every problem is reported with its line and field, for example
`release.toml:6: train[0].tag: ...` (indexes count from 0).

Top level: `schema` (1) and one `[[train]]` per train.

A train has:

- `name`: lower-case letters, digits, `-` and `_`. Required.
- `scope`: `{ paths, exclude }`, the paths that count as this train's changes. Optional
  only when there is one train.
- `tag`: a pattern with both `{version}` and `{build}` (`{train}` is also known), such
  as `v{version}-{build}`, `release/{version}-{build}` or `{train}-v{version}-{build}`.
  Two builds of one version never share a tag.
- `legacy_tags`: older patterns with `{version}` and no `{build}`, read as history only.
- `annotated`: annotated tags (default `true`).
- `branch_model`: `bump-commit` (default), `tag-only` or `release-branch`.
- `provider`: `github-actions` or `script`, with the matching `[train.github]` or
  `[train.script]` table.
- `secrets`: `[{ name, scope }]`, the names the train needs; `scope` is `repo`, `var` or
  `env:<name>`. `mason release secrets <project>` lists, per train, which of these names exist
  (names only, never values); see "Owner-action tasks" in docs/stages/s1723.md.
- `[train.drafts] keep`: how many drafts of the train MASON keeps, 1 to 50, default 8 (see "Draft cap").
- `destinations`: `[{ kind, track }]`. Private only: `github-draft` (required),
  `testflight`, `firebase`, `notarized`, `play` with `track` = `internal` or
  `closed:<name>`. A Play `production` or open track, and any publish, submit or
  store-release key or kind, are refused. There is no publish option.

`[train.version]`: `scheme` (`semver` default, `calver`, `script`); `files`, a list of
`{ path, pattern }` saying where the version is written (none means tag-only); `next`, a
hook command for store-aware rules (required for `script`). A `pattern` is a regex
matched line by line with exactly one capture group, the text to replace.

`[train.build]`: either `files` (the same `{ path, pattern }` rules, for
`CFBundleVersion`, `CURRENT_PROJECT_VERSION`, gradle `versionCode`) or `input` (the
workflow input or script argument that carries the number), not both; `floor`, the
number to start above; `store_hook`, a command that prints the highest build a store has
seen.

`[train.github]`: `workflows` (`[{ file, required }]`, best-effort unless `required`),
and the input names `version`, `build` (must equal `[train.build].input` if both are
given) and `dry_run`.

`[train.script]`: `command`, `watch`, `dry_run_command`, and `exit_codes`, a table from an
exit code to `success`, `failed`, `retry` or `blocked` (code 0 must mean `success`).

`[train.assets]`: `patterns` (expected file names, `{version}` `{build}` `{train}` allowed)
`require_signed`, and `platforms`, a list of `{ glob, platform }` that overrides the platform
guessed from an asset's name for the downloads views (`platform` is `macos`, `windows`, `linux`
or `other`; an unknown name is refused). `[train.notes]`: `style` = `user-facing` or `changelog` (default); `footer` = a repository path of a Markdown file, read from the build's base commit and appended after a blank line to the notes MASON writes for the draft (first draft, every regeneration and every owner edit). `{version}`, `{build}` and `{tag}` are filled in. The recorded notes hold only the generated part, so the owner's edits never contain the footer and it cannot be doubled or lost. A footer file missing at the base commit fails the `releasable` step naming the path (`failed-before-upload`).

## Downloads totals and buckets (D3)

`GET /releases/downloads?project=P[&train=T][&by=day|week|month][&release=TAG][&other=1][&since=ms]`
and `mason release downloads <project> [--train T] [--by ...] [--release TAG] [--all] [--json]`
turn the download snapshots into totals per release and asset, a "before tracking began" figure,
and UTC buckets by platform. History starts at the first snapshot; see decision 1786.

### Downloads in the protocol (D4)

`ViewKind DOWNLOADS` (with `Subscribe.project`, `downloads_by` = day|week|month, `downloads_other`)
carries the same report as the route. `TrainReleases.downloads` (total, last 7 and 30 days, a
30-day sparkline) and `ReleaseView.downloads` (per-asset counts, day, week and month totals) are
unset for a project with no GitHub repo. Decision 1858.

### Downloads on the card (D5)

Each train's card shows "442 downloads · 23 last 7 days · 61 last 30 days" and a 30-day sparkline of
`daily_30` (not on the phone). A zero total reads "no downloads yet"; unset downloads draw nothing.
"tracking since <date>" shows while the data's own `as_of_ms` minus `tracking_since_ms` is under 30
days, and "as of <time> UTC" is the tooltip. The click that opens the Downloads page is disabled
until D6. Decision 1905.

A project with a GitHub repo and no release setup (no `release.toml`) shows the same line, tracking
text and click under its "not set up" state, so its Downloads page is reachable without typing
`mason://downloads`. The daemon fills `ReleasesView.downloads` (the project's releases together,
CI data left out); it is unset for a project with no GitHub repo and for one with trains, whose
cards carry their own. Decision 2211, stage s2436.

## Announcements

Optional, per train, in the project's registration file (not the repository):

```
[announce.<train>]
webhook = "env:RELEASE_HOOK"   # or "file:/path"; a literal URL is refused
ready = true                   # post when the build is ready for testers (default false)
public = true                  # post when the build is recorded as public (default false)
format = "text"                # "text" (Slack, Teams) or "discord"
```

One post per tag and kind (`announced.json` in the data directory). See decision 1826.

## Failures and the release-fix loop

A build that ends red has a class: `gate-refused`, `build-red`, `signing`, `upload`,
`store-timeout`, `unconfirmed` or `cancelled`. Each has a sentence for the owner and safe next
actions, and raises the alert `release:<build id>` (kind `release`) until a later build is going or
ready, or the build is discarded. `[train.fix]` (`enabled`, default false; `attempts`, default 2,
at most 5) turns on a loop for `gate-refused` and `build-red`: one fix task per red build with the
failing log, and after it lands one new build of the same version with the next build number.
See decision 1825.

## Release plans

A plan (#1700, decision 1848) makes a build wait for chosen tasks: `mason release plan create <project> <task>... [--train T] [--version X.Y.Z] [--start | --ask] [--ci-override REASON]`. With `--start` (the default is `--ask`) the last member's landing starts the build through the same start as `mason release start`, with the same gates; with `--ask` it raises an "all landed: build now?" card. `plan add|drop|show|cancel` change and read it; `plan answer <plan> drop|wait|build` answers a card. A member that is cancelled, fails or is deferred raises one card. One open plan per train. A start the gates refuse becomes a card, not a build.
