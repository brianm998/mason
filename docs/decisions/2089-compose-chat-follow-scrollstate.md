# 2089: The Compose chat transcript is a scrolled Column measured by ChatFollow

Status: accepted (task #2265)

The Compose owner chat follows new content with the rules of the Swift `ChatFollow` (s2294), now a
pure `ChatFollow` in Compose core: the view reports the scroll offset, the content height and the
viewport height; a report whose content height changed decides nothing; only a move up out of 24 dp
of the end unpins, and coming back within it pins again; content changes scroll to the end while
pinned and show Jump to latest while not; sending and Jump to latest pin and scroll.

The transcript is a `Column` with `verticalScroll(ScrollState)`, not a `LazyColumn`. `ChatFollow`
needs the content's real height and offset: `ScrollState` gives them exactly (`value`, `maxValue`,
`viewportSize`), while a lazy list knows only the visible items, so a content height would be an
estimate that changes as rows are measured, and every such change would read as "content moved"
and swallow the owner's scroll. Watching `maxValue` also catches every growth whatever its cause
(a message, the live text, the working indicator, a tool row opening, the queue taking room below
the transcript), and `scrollTo(maxValue)` is the real end, so a tall last row shows its bottom.

The cost: every row of a session is composed, not only the visible ones. Sessions are hundreds of
rows at most; if a very long one is slow, the next step is a lazy list with a trailing measured
spacer, keeping `ChatFollow` unchanged.

Up/Down history moved into core `ChatComposer` with the Swift rules (`history`, `historyUp`,
`historyDown`); the in-memory `lastSent`/`recall()` are gone, because the history comes from the
session's own `owner` messages and so works after a reopen.
