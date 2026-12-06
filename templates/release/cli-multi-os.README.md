<!-- SPDX-License-Identifier: MIT -->
# cli-multi-os.yml

## Fits

Command-line tools and daemons written in Rust that ship as an archive per platform (Linux x86_64 and arm64, macOS arm64, Windows). Harvested from MASON's own release workflow. Edit `BIN_NAME` and the matrix.

## Secrets

The first job, `secrets`, fails naming every missing required secret before any build starts.

| Secret | Use |
| --- | --- |
| MINISIGN_SECRET_KEY, MINISIGN_PASSWORD, MINISIGN_PUBLIC_KEY | Optional as a set. All three signs SHA256SUMS and verifies it against the public key; one or two of them fail the secrets job naming the gap. None of them: the build runs, but nothing reaches the draft. |

## Destinations

None. Archives and a signed `SHA256SUMS` go to the draft only.

## Drafts

MASON creates the draft and the tag `v<version>-<build>`. The `draft` job checks the release is still a draft, then attaches files with `gh release upload --clobber`. It never creates or edits a release and never clears the draft flag. It is the only job with `contents: write`, and `dry_run` skips it.

## Contract

Inputs `version`, `build` and `dry_run` (default true). The build number goes into the artifact names and where the store compares it. The workflow emits `::release-step` markers. Left to MASON: creating the draft and tag, choosing the build number, notes, publishing, and any public track.
