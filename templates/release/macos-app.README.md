<!-- SPDX-License-Identifier: MIT -->
# macos-app.yml

## Fits

Mac apps shipped outside the App Store as a notarised, stapled disk image (Developer ID). From Star and djukebox. Edit `APP_NAME` and `PROJECT`.

## Secrets

The first job, `secrets`, fails naming every missing required secret before any build starts.

| Secret | Use |
| --- | --- |
| DEVELOPER_ID_CERT_P12, DEVELOPER_ID_CERT_PASSWORD | The Developer ID Application certificate (base64 `.p12`) and its password. |
| DEVELOPER_ID_IDENTITY | The signing identity name, for example `Developer ID Application: Name (TEAMID)`. |
| ASC_KEY_P8, ASC_KEY_ID, ASC_ISSUER_ID | An App Store Connect API key (base64 `.p8`), used by `notarytool`. |

## Destinations

None. The notarised, stapled `.dmg` goes to the draft only.

## Drafts

MASON creates the draft and the tag `v<version>-<build>`. The `draft` job checks the release is still a draft, then attaches files with `gh release upload --clobber`. It never creates or edits a release and never clears the draft flag. It is the only job with `contents: write`, and `dry_run` skips it.

## Contract

Inputs `version`, `build` and `dry_run` (default true). The build number goes into the artifact names and where the store compares it. The workflow emits `::release-step` markers. Left to MASON: creating the draft and tag, choosing the build number, notes, publishing, and any public track.
