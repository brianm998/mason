# Releasing MASON

Releases are built by GitHub Actions on a pushed tag `vX.Y.Z` (the `stable` update channel and
`scripts/install.sh` expect `v*`). The repository is <https://github.com/brianm998/mason>.
The version is the workspace version in `Cargo.toml`; `scripts/release-version.sh <tag>` prints
it and fails when the tag is malformed or differs from `Cargo.toml`. The Swift monitor
(`scripts/bundle-monitor.sh`, or `MASON_VERSION`) and the Compose monitor (`-Pmason.version`)
take the same version. `mason --version` and `masond --version` print
`mason <version> (<commit>)`; the commit comes from `MASON_BUILD_SHA`, else, in a release build, git, else `unknown`. Any other build says `dev`.

## Asset naming contract

Every packaging job and the download page use these names, with `<ver>` the version without
the `v`. Nothing else is published under a release.

| Asset | Contents |
|---|---|
| `mason-<ver>-<target>.tar.gz`, target in `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` | `mason`, `masond`, `step-host`, `mason-mcp`, `fake-claude`, `mason-askpass.sh`, the LICENSE files, README |
| `mason-<ver>-x86_64-pc-windows-msvc.zip` | CLI + daemon, Windows |
| `mason-<ver>-x86_64-windows-setup.msi` | CLI + daemon, Windows installer |
| `mason_<ver>_amd64.deb`, `mason_<ver>_arm64.deb` | CLI + daemon, Linux |
| `mason-<ver>-macos.pkg` | CLI + daemon, universal, signed + notarized |
| `MASON-<ver>-macos.dmg` | Swift monitor, universal, signed + notarized |
| `mason-monitor_<ver>_amd64.deb` | Compose monitor, Linux |
| `MASON-Monitor-<ver>-windows.msi` | Compose monitor, Windows |
| `SHA256SUMS` (and `SHA256SUMS.minisig` when signed, see Signing) | SHA-256 of every other asset |

## Package layout

Built by `scripts/package/tarball.sh <target> [--out DIR]`, `deb.sh <target>` and
`checksums.sh DIR`.

- Tarball: one top-level folder `mason-<ver>-<target>/` holding `mason`, `masond`, `step-host`,
  `mason-mcp`, `fake-claude` (the self-test of `mason update` needs it next to `masond`), `mason-askpass.sh`, `LICENSE`, `LICENSE-ADDITIONAL-PERMISSION` and `README.md`.
  Binaries are stripped; on macOS each is signed ad hoc, or with `MASON_CODESIGN_IDENTITY`.
- `.deb`: the four binaries and `mason-askpass.sh` in `/usr/bin`, `Depends: git`,
  `/usr/share/doc/mason/copyright`; the postinst only prints `mason service install`.
- `SHA256SUMS`: `<hash>  <file name>` lines for every asset in the folder.

## Cutting a release

1. MASON's release train bumps `version` under `[workspace.package]` in `Cargo.toml`, the only
   place the version is written (no crate manifest repeats it), updates `Cargo.lock` and merges
   to `develop`. Until the `.mason/release.toml` train lands, the bump is made by hand.
2. MASON bumps, creates the draft release `<ver> (build <B>)` on the tag `vX.Y.Z-B` and pushes the
   tag, then dispatches `release.yml` for it (the workflow has no tag-push trigger, so there is one run
   per tag). (By hand: create that draft, push the tag, then run the workflow with `workflow_dispatch`.)
3. `.github/workflows/release.yml` runs `check-secrets` first, then `scripts/release-version.sh`
   (version and build from the tag), builds every asset above, installs each one on a fresh
   runner (`*-e2e` jobs), and in `upload` drops any asset whose end-to-end job did not succeed
   (an `::error::` names it). `linux-land-e2e` and `macos-land-e2e` also take a task from filed to
   landed with the installed binaries and the fake agent, and update the newest published release to
   this run's tarball through the release channel (skipped, and said, when there is none);
   the package is dropped when they fail. `upload` then writes `SHA256SUMS`, fails if an asset from the table is missing,
   checks the release is still a draft and uploads onto it. It writes no release notes.
4. The owner reviews the draft: all assets present, `SHA256SUMS` matches, installers start.
5. The owner publishes the release.

### Tags

A tag is `vX.Y.Z-B`, version and build number (`v0.4.2-17`); `vX.Y.Z` is still accepted.
`scripts/release-version.sh` prints the version, and the build with `--build`. `mason update`
picks the published release for its version, highest build first, and never a draft. See
docs/releases/pilots/mason.md for the first run.

### Secrets

Repository secrets (copy the Apple ones from the star repository's settings):
`APPLE_CERTIFICATE_P12_BASE64` (a .p12 holding the Developer ID Application and Installer
identities), `APPLE_CERTIFICATE_PASSWORD`, `KEYCHAIN_PASSWORD`, `ASC_KEY_P8` (the whole text of the `.p8` file),
`ASC_KEY_ID`, `ASC_ISSUER_ID`, `APPLE_TEAM_ID`, and for Signing below
`MINISIGN_SECRET_KEY` and `MINISIGN_PASSWORD`. The `check-secrets` job runs first and fails a real
run naming each one that is missing, so nothing is built unsigned; a dry run only warns.

The iOS TestFlight workflow also needs `IOS_DIST_CERT_P12_BASE64` and `IOS_DIST_CERT_PASSWORD` (the Apple
Distribution certificate's .p12 and its password) and `IOS_PROVISION_PROFILE_BASE64` (an "App Store Connect"
distribution profile for the iOS bundle id); see docs/ios-testflight.md.
The macOS TestFlight workflow (`destinations:testflight-macos`, the App Sandbox monitor beside the dmg)
needs `MAC_DIST_CERT_P12_BASE64`, `MAC_DIST_CERT_PASSWORD`, `MAC_PROVISION_PROFILE_BASE64` and the
`MAC_BUNDLE_ID` variable; it skips with a warning without them. See docs/macos-testflight.md.

To make `APPLE_CERTIFICATE_P12_BASE64`: in Keychain Access select both Developer ID identities
(Application and Installer), File, Export Items, format .p12, set a password (that is
`APPLE_CERTIFICATE_PASSWORD`), then `base64 -i certs.p12 | gh secret set APPLE_CERTIFICATE_P12_BASE64`.
`check-secrets` runs `scripts/package/check-p12.sh` on it, in a dry run too: it must be base64 of a
PKCS#12 (not a PEM, not base64 twice), open with the password, avoid PBES2/AES encryption (macOS
`security import` refuses it; an OpenSSL 3 export needs `-legacy` or `-certpbe PBE-SHA1-3DES -keypbe
PBE-SHA1-3DES -macalg sha1`), and hold one `Developer ID Application:` and one `Developer ID
Installer:` certificate for `APPLE_TEAM_ID`.

### Signing

`SHA256SUMS` proves a download matches the release, not that the release is yours. The
`upload` job signs it with minisign and uploads `SHA256SUMS.minisig`. Once your public key
is pinned, `scripts/install.sh` and `mason update` (release channel) refuse a release that is
unsigned, badly signed, or checked on a machine without `minisign`.

1. Generate the pair once, on your own machine (`brew install minisign` / `apt install minisign`):
   `minisign -G -E -p minisign.pub -s minisign.key` (it asks for a password). Keep `minisign.key`
   and the password out of the repository. `-E` matters: minisign 2 (Homebrew) makes SLH-DSA keys by
   default (public key starts `U0`), which minisign 0.x (the runner, most Linux `install.sh` users)
   cannot read. `-E` makes an Ed25519 key (`RW...`). Only minisign 2 accepts `-E`; with minisign 0.x
   leave it out, its keys are already Ed25519.
2. Add two repository secrets: `MINISIGN_SECRET_KEY` (the whole contents of `minisign.key`) and
   `MINISIGN_PASSWORD`. Set the key with
   `gh secret set MINISIGN_SECRET_KEY < minisign.key`; `check-secrets` checks its shape and test-signs with it. Without them a real run fails in `check-secrets`.
3. Pin the public key, the second line of `minisign.pub` (starts `RW`, 56 characters), in two
   places that must match: `PINNED_PUBKEY` in `scripts/install.sh` and `PINNED_PUBKEY` in
   `crates/daemon/src/release.rs`. The key is pinned in both (task #2248, owner-approved, commit
   in the git log of those files); the placeholder `REPLACE_WITH_MINISIGN_PUBLIC_KEY` is never
   used as a key. Pin a key only after a signed release exists, or every install is refused.
4. `MASON_MINISIGN_PUBKEY` overrides the pinned key in both (tests use it).

### Dry run

Actions, Release, Run workflow (`workflow_dispatch`) with `version` (the workspace version),
`build` and `dry_run` (default on). A dry run builds, signs and tests everything and uploads
nothing; it may build unsigned when secrets are missing. A real run (`dry_run` off) is dispatched
on the tag `vX.Y.Z-B` whose draft exists, and uploads onto that draft.
Do this once after landing changes to the workflow, before the first real tag.
The workflow has run: v0.1.0 (build 7), public since 2026-12-14, was built with it.

## Windows CLI and daemon

`pwsh scripts/package/windows.ps1 [-Out DIR]` builds `mason-<ver>-x86_64-pc-windows-msvc.zip`
(folder `mason-<ver>-x86_64-pc-windows-msvc/` with the five `.exe`, `mason-askpass.cmd`, the
LICENSE files and README) and `mason-<ver>-x86_64-windows-setup.msi` from
`packaging/windows/mason.wxs` (WiX v3). The C runtime is linked statically
(`-C target-feature=+crt-static`), so no VC++ redistributable is needed. The MSI installs per
user to `%LOCALAPPDATA%\Programs\MASON`, appends that folder to the user PATH and has the fixed
UpgradeCode `3571d89e-2987-428c-a619-e8d01075c3a6`; never change it. Neither file is signed.
`windows-e2e` unzips, runs, checks DLL imports with `dumpbin`, installs the MSI with
`msiexec /qn`, runs again, uninstalls and checks nothing is left.

## macOS monitor dmg

`scripts/package/macos-dmg.sh` builds `MASON-<ver>-macos.dmg`. Set `SIGN_APP=1` and
`SIGN_IDENTITY` ("Developer ID Application: ...") to sign with the hardened runtime, and
notarization credentials (`NOTARY_PROFILE`, or `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD`)
to notarize and staple through `scripts/package/notarize.sh`. No entitlements are needed.

## Download page

The page at `site/` reads `release.json`, a copy of the latest release that the `pages` workflow
makes at deploy. Publishing a release starts a deploy from `develop`, so the copy follows each
release (the release run itself does not deploy: the `github-pages` environment accepts only
`develop`). To start a deploy by hand: `gh workflow run pages.yml --ref develop`. Only when the copy is missing does the page call the GitHub API from the browser.
