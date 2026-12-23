# MASON releases itself: the owner's checklist

MASON's `.github/workflows/release.yml` has run, and v0.1.0 (build 7) has been public since
2026-12-14. This was the owner's part of making MASON its own first train. An agent task cannot run a live
setup session, add secrets or start a build, so these steps are yours.

Tags are `v{version}-{build}` (for example `v0.4.2-17`); the legacy `vX.Y.Z` still works.
`mason update` on the release channel lists releases, takes the published one for its version
(highest build wins) and never offers a draft.

## 1. Run the setup session

From the Releases page, run the setup session on the mason project. It should classify mason
as class C and file these gaps as tasks:

- `.mason/release.toml`;
- the `version` and `build` inputs of the workflow;
- the secrets check, first in the workflow;
- step markers;
- release notes written by MASON;
- the version bump through landing (RELEASING.md still says to bump Cargo.toml by hand);
- the `v{version}-{build}` tag made in the workflow's version job (use `scripts/release-version.sh
  --build` for the build); `cli-multi-os.yml` is the reference for the workflow task.

## 2. Secrets (owner tasks)

Secret values cannot be read back from the star repository's settings, so re-enter each one:

- Developer ID certificate `.p12` (`APPLE_CERTIFICATE_P12_BASE64`) and its password
  (`APPLE_CERTIFICATE_PASSWORD`);
- the keychain password (`KEYCHAIN_PASSWORD`);
- the App Store Connect key (`ASC_KEY_P8`, the whole `.p8` text), its id (`ASC_KEY_ID`) and issuer
  (`ASC_ISSUER_ID`);
- the team id (`APPLE_TEAM_ID`);
- the minisign key (`MINISIGN_SECRET_KEY`) and password (`MINISIGN_PASSWORD`);
- the TestFlight credentials described in docs/ios-testflight.md;
- the macOS TestFlight credentials described in docs/macos-testflight.md (optional: the job skips without them).

## 3. Dry run, then the real build

Run one dry run from the monitor. Then start a real build from the Releases page with the
owner watching.

## 4. Publish

The build leaves a draft. Publish the draft on GitHub; that starts the stable update channel.

## 5. Pin the key

`PINNED_PUBKEY` (`crates/daemon/src/release.rs` and `scripts/install.sh`) is pinned (task #2248,
owner-approved; see the git log of those files for the commit). It was pinned only after a
signed build existed, since pinning earlier refuses every install.
