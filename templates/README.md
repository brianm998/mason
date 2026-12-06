<!-- SPDX-License-Identifier: MIT -->
# Example workflows

Five starting points for `.mason/`. `mason init --workflow NAME` copies one into your
project. They are only a starting point: change anything, any time, in the monitor or in
`.mason/`. These files are under the MIT licence, so copying them creates no obligation.

| Directory | Steps | Landing | Good for |
| --- | --- | --- | --- |
| `solo-fast` | explore, develop, test, land | `direct` | side projects, low risk |
| `reviewed-pr` | explore, develop, review, test, land | `pr-each` (needs a git host) | open source, or working with others |
| `batched-ci` | as reviewed-pr | `pr-batch`, one integration PR per batch | slow or costly CI |
| `device-mobile` | adds simulator and emulator environments | `pr-batch` | iOS and Android apps |
| `human-gated` | explore, approve, develop, test, approve, land | `direct` | getting comfortable, sensitive code |

Each directory has `mason.toml` (the pipeline) and `landing.toml` (how work lands).
`mason init` fills in the `# suites:` marker line of the test step from the suites it
proposed, and takes the landing mode and base branch from your answers.

## `github/mason-run.yml`

Not a workflow pipeline: the GitHub Actions workflow MASON uses to run a suite or a check on a
GitHub-hosted runner (the `[remote_runs]` section of a project file). Put it at
`.github/workflows/mason-run.yml` on the base branch and fill in its setup step.

## `release/`

Release starting points for the setup agent to adapt, harvested from projects that already
release. Each meets the release contract: MASON creates one draft per build, the workflow
attaches files to that draft only, the build number is written wherever a store compares it,
`dry_run` (default true) skips every upload, and nothing becomes public. Each file has a README
beside it with the products it fits, its secrets and its destinations.
`scripts/tests/release_templates.py` checks them.

| File | Fits |
| --- | --- |
| `cli-multi-os.yml` | Rust command-line tools, one archive per platform |
| `macos-app.yml` | Mac apps outside the store: Developer ID, notarised, stapled |
| `macos-appstore.yml` | Mac apps sent to App Store Connect and TestFlight |
| `ios-testflight.yml` | iPhone and iPad apps sent to TestFlight |
| `android-firebase.yml` | Android: Firebase App Distribution and the Play internal track |
| `compose-desktop.yml` | Compose Multiplatform desktop apps (`.deb`, `.msi`) |
| `script-train.toml` | Projects that release from their own script (provisional train file) |
