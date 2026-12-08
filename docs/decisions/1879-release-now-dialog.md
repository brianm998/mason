<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 1879: the Release now dialog and plan picker are their own sheets

`CommandDialog` holds only a title and a command text, so it cannot carry a Version field, a
verdict, a report or a checklist. The dialog and the picker are sheets of their own, in the same
pattern as the other sheets; their confirmations (the empty-build question) are shown inside them.

The daemon has no `ReleaseCommand` action for the version check or the landed lists, so the
monitors read `/releases/version` and `/releases/accounting` with Raw GETs. A small proto action
for each would remove the path strings from the clients; left for the owner to file.

The view does not carry the build's destinations, so the sentence reads "the configured
destinations" until it does. `clients/features.toml` is a trust file: this change waits for the
owner's approval.
