# 2131: owner-action items carry typed blocks

An item's instructions stay prose in `how`, and may now also be a list of typed `blocks` (text, command, edit, content). Older items are not rewritten: the daemon derives blocks from `how` when it builds a view (fenced shell blocks become commands, other fences content, the rest text; edits are never guessed).

The log form is one extra trailing JSON field on two events, so old lines decode unchanged; core has no JSON dependency, so it has a small string-only writer and reader. One validator in `adapter-api` serves the filing and both tool contracts, so a block is refused the same way everywhere, and any `value` key is refused. The per-item `- Done:` lines left the body: the checklist has its Done button and `mason task show` prints the tick command.
