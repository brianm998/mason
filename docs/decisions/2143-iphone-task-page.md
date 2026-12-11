# 2143: iPhone task page

- The phone page reuses `TaskDetailPage` (compact) and adds pieces rather than forking the page, so
  Mac and iPad output stays identical.
- The decision card is not rewritten: it opens unchanged in a full-screen sheet, so answers still
  send with the card hash.
- Destructive set (confirm first): cancel, reject, force, skip_all_tests. A choice; adjust in
  `PhoneActions.isDestructive`.
- Swipe actions only on Tasks-tab rows (Home rows are not in a `List`).
- The log follow rule is the chat's `ChatFollow`, so both behave alike.
- `clients/features.toml` is not edited; the iOS differences are recorded by the parity-gate ticket.
