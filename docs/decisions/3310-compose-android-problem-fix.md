# 3310 — Per-problem Fix rows on the Compose and Android project cards

The Swift monitor (task 3293) draws one row per red problem with Fix,
Diagnosing…, Make fixes or "Fixing: #N". The Compose desktop and Android phone
cards drew the single health line. Both now follow the same rules.

- The rules live once in `clients/compose/core` (`ProjectProblems.kt`): the four
  controls and their labels, the pending Fix, the card of a diagnosis and its
  three routes (File tasks, Fix now: standard agents, Fix now: strongest agent;
  model text from `route_models` only), and the Fix and answer routes.
- Wire already decodes `ProjectHealth.problems` and the `DIAGNOSIS` view from
  the schema; `CodecTest` pins both. No hand-written decoder was needed.
- With no `problems` the card draws the single health line as before.
- `mason://diagnosis/<id>` is a new `Page.Diagnosis`. The desktop page reuses
  the chat transcript composable and Talk to it opens the owner session in the
  existing chat dialog.
- Android has no chat page, so its diagnosis page shows the transcript lines
  and the card and says that talking to it opens on the Mac or desktop monitor.
  It has no Talk to it button.

Not verified: nothing was run on a device or a screen; the tests render
offscreen. The Android transcript is plain text lines, not the desktop's
markdown rendering.
