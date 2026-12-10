# 2046: release.yml inputs, secrets first, upload onto the draft

Status: accepted (task 2244)

MASON drives releases as a `github-actions` train: it makes the draft `{version} (build {build})` on tag `v{version}-{build}`, then pushes the tag or dispatches the workflow with `version`, `build`, `dry_run`.

- `check-secrets` runs first on every run and names each missing secret of the nine. A real run fails; a dry run warns. It does not skip on dry runs, because a skipped `needs` would skip every job after it.
- The old `publish` job is `upload`. It never creates, edits or publishes a release and has no generated notes. It checks `isDraft` before `gh release upload --clobber`, and only the upload job has `contents: write`.
- The expected-assets check runs before the upload, against `dist/`, and also on dry runs.
- A real run builds nothing unsigned; a dry run may.
- The monitor's `CFBundleVersion` is the build number (`MASON_BUILD_NUMBER`); unset keeps today's bundle.

Not verified: the workflow has not run; the static check and actionlint (if present) are all that ran.
