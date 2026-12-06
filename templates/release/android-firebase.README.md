<!-- SPDX-License-Identifier: MIT -->
# android-firebase.yml

## Fits

Android apps built with Gradle that go to Firebase App Distribution and the Play internal track. Needs the Firebase App Distribution plugin and gradle-play-publisher in the app module, and a build script that reads `versionCode`, `versionName`, `keystoreFile` and the signing properties.

## Secrets

The first job, `secrets`, fails naming every missing required secret before any build starts.

| Secret | Use |
| --- | --- |
| ANDROID_KEYSTORE_B64, ANDROID_KEYSTORE_PASSWORD, ANDROID_KEY_ALIAS, ANDROID_KEY_PASSWORD | Required. The upload keystore and its credentials. |
| FIREBASE_SERVICE_ACCOUNT_JSON | Optional. The `firebase` job stays off until it exists. |
| PLAY_SERVICE_ACCOUNT_JSON | Optional. The `play` job stays off until it exists. |

## Destinations

Firebase App Distribution and the Play **internal** track only, both skipped by `dry_run`. The APK and bundle are not attached to the draft; only the mapping file and checksums are.

## Drafts

MASON creates the draft and the tag `v<version>-<build>`. The `draft` job checks the release is still a draft, then attaches files with `gh release upload --clobber`. It never creates or edits a release and never clears the draft flag. It is the only job with `contents: write`, and `dry_run` skips it.

## Contract

Inputs `version`, `build` and `dry_run` (default true). The build number goes into the artifact names and where the store compares it. The workflow emits `::release-step` markers. Left to MASON: creating the draft and tag, choosing the build number, notes, publishing, and any public track.
