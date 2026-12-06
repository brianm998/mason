<!-- SPDX-License-Identifier: MIT -->
# macos-appstore.yml

## Fits

Mac apps sent to App Store Connect and TestFlight. From Star and disk_free. Edit `APP_NAME` and `PROJECT`.

## Secrets

The first job, `secrets`, fails naming every missing required secret before any build starts.

| Secret | Use |
| --- | --- |
| APPSTORE_APP_CERT_P12, APPSTORE_INSTALLER_CERT_P12, APPSTORE_CERT_PASSWORD | Apple Distribution and installer certificates (base64) and their password. |
| APPSTORE_PROFILE_B64 | The Mac App Store provisioning profile. |
| ASC_KEY_P8, ASC_KEY_ID, ASC_ISSUER_ID | An App Store Connect API key used to upload. |

## Destinations

TestFlight through App Store Connect, skipped by `dry_run`. Nothing is submitted for review. The `.pkg` is not attached to the draft; only symbols and checksums are.

## Drafts

MASON creates the draft and the tag `v<version>-<build>`. The `draft` job checks the release is still a draft, then attaches files with `gh release upload --clobber`. It never creates or edits a release and never clears the draft flag. It is the only job with `contents: write`, and `dry_run` skips it.

## Contract

Inputs `version`, `build` and `dry_run` (default true). The build number goes into the artifact names and where the store compares it. The workflow emits `::release-step` markers. Left to MASON: creating the draft and tag, choosing the build number, notes, publishing, and any public track.
