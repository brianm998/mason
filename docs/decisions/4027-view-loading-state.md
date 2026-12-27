<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4027: what a monitor shows while a view is on its way

Task #4213. The Compose monitor takes over the same rule and texts.

- A view is awaited from the first time it is subscribed and not held: the start, a change of
  project, opening a page, and again on each new connection.
- Under 1 s nothing is drawn. From 1 s: a spinner and `Loading <page> for <project>…`
  (`for all projects` with none chosen; the sidebar's page is `Tasks`).
- From 10 s a second line: `<elapsed>, masond is slow to answer`.
- Disconnected, it stays at the 1 s form: the connection banner already gives the reason.
- An empty-list text ("Nothing is landing.", "Nothing here.", "Nothing matched.") is shown only
  once its view has arrived.
- Reduce Motion: a still hourglass in place of the spinner. The line neither fades in nor out.
- Accessibility identifier: `loading:<view>`.
