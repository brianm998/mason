<!-- SPDX-License-Identifier: MIT -->
# compose-desktop.yml

## Fits

Kotlin Compose Multiplatform desktop apps packaged as `.deb` and `.msi`. From ReelVault, Star and MASON's monitor. Edit the Gradle module name (`desktop`) and the `packageRelease*` task names.

## Secrets

The first job, `secrets`, fails naming every missing required secret before any build starts.

| Secret | Use |
| --- | --- |
| WINDOWS_CERT_PFX_B64, WINDOWS_CERT_PASSWORD | Authenticode certificate for the `.msi`. |
| MINISIGN_SECRET_KEY, MINISIGN_PASSWORD, MINISIGN_PUBLIC_KEY | Sign and verify `SHA256SUMS`. All five are optional as a set: with some missing the secrets job names the gap, with none the build runs and nothing reaches the draft. |

## Destinations

None. The packages and a signed `SHA256SUMS` go to the draft only.

## Drafts

MASON creates the draft and the tag `v<version>-<build>`. The `draft` job checks the release is still a draft, then attaches files with `gh release upload --clobber`. It never creates or edits a release and never clears the draft flag. It is the only job with `contents: write`, and `dry_run` skips it.

## Contract

Inputs `version`, `build` and `dry_run` (default true). The build number goes into the artifact names and where the store compares it. The workflow emits `::release-step` markers. Left to MASON: creating the draft and tag, choosing the build number, notes, publishing, and any public track.
