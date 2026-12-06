<!-- SPDX-License-Identifier: MIT -->
# script-train.toml

## Fits

Projects that release from their own script. This is a provisional train file, not a workflow: MASON's `.mason/release.toml` schema is not final.

## Secrets

| Secret | Use |
| --- | --- |
| None | The train file holds no secrets; the script reads its own. |

## Destinations

Whatever the script uploads, and only with `--dry-run` off. The train names no store.

## Drafts

MASON creates the draft with the title `{version} (build {build})` and no notes body. The script attaches files with `gh release upload` and never edits the release.

## Contract

The tag format and draft title match the workflow templates. MASON creates the draft; publishing is left to the owner.
