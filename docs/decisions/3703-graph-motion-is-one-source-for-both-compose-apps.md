<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3703: the graph's motion is one source for both Compose apps

Task #3764.

## Decision

Compose UI code that the desktop and Android apps share lives in `clients/compose/core/src/ui`. Both
apps add that folder to their own source sets; `:core` itself does not compile it.

## Why

`:core` has only the Compose runtime, and the Android app excludes its JetBrains copy. Each app
compiles the folder against its own Compose instead, with no new module. It sits under `core/` so
that a change to it runs the Android checks and workflow, which watch `clients/compose/core/**`.

## Consequences

- Code there may use only what both Compose copies have (no desktop or Android APIs).
- Its `internal` declarations are compiled into each app separately.
