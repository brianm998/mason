# 1676: the `script` release provider

Status: accepted with task 1688. The owner may redirect any item.

## Decisions

1. The train's `command`, `watch` and exit table live in the machine-local `[release]`
   table (`kind = "script"`, `[release.exit]`), not in `.mason/release.toml`, which is
   protected and edited through the pipeline editor. #1693 may move them.
2. An exit code the table does not list, and a death by signal, are `unconfirmed`, never
   `failed-before-upload`: that outcome deletes a draft that may already have been uploaded.
3. `skip` is a succeeded step; there is no Skipped state, which would touch the plugin
   adapter's exhaustive matches.
4. Step state is JSON files in the run directory, not the store: no migration.
5. Only the eight step names of `docs/releases.md` are steps; other names go to the log.
6. `upload_started` is true once a `destinations` marker was seen, or the table says
   `failed-after-upload`. `failed-before-upload` in the table wins over the markers.
7. A killed run is not final: no outcome is written until a process exits with a code, so
   `resume` can run `watch`. A cancelled run is final.
8. The script's `visibility` and `delete_draft` are refused: the forge is the host provider's.
9. Version, tag and sha must be plain words (hex for the sha) before they are substituted
   into a command.

## Not verified

See `docs/stages/s1686.md`.
