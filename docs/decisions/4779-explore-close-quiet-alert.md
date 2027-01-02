# 4779: which explorer's closes alert the owner (task 5044)

Approved by the owner on 2027-01-01. Amends 0249 and 4072.

**Alert.** An open `explore-close` card that recommends "Close now" raises no `needs_you` alert,
unless the owner filed the task themself (trust `Owner`, not filed for a red): closing that one
drops work the owner asked for. Who may answer a card is unchanged.

**No card.** For a task an agent filed (trust `OwnerAgent`), a close needs no card when its
`fixed_by` commit is on the base tip, was not on it when the task was filed (first-parent history,
by committer time), is in no commit a red was seen at, and changes (against its first parent) a
file the body names.

"Names" means the repository path, or its end from a directory on (`daemon/src/closer.rs`). A bare
file name such as `mod.rs` does not count: many files share one, and a wrong match closes a task
with nobody looking. The cost is that such a close still gets its (quiet) card.
