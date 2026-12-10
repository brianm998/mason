# 2047: TestFlight upload per MASON build

Status: accepted. Supersedes the trigger and build-number lines of 0463.

- The workflow runs on a pushed tag `v*.*.*-*` or `workflow_dispatch` (`version`, `build`, `dry_run`), not on develop pushes. Reason: TestFlight is a private destination of each MASON build, one release train.
- `CURRENT_PROJECT_VERSION` is the build number from `scripts/release-version.sh --build`, never the run number.
- A real run fails naming missing secrets; no unsigned fallback. `dry_run` exports without uploading.
- The upload step is `destinations:testflight` and prints `::release-step destinations:testflight done build=<n>`, the name MASON's release parsers know.
