<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 3873: progress fills animate only when they grow (task #3773)

- A fill animates only to a larger fraction of the same bar. A smaller one (a new round) is set at
  once: a bar must not appear to run backwards.
- "The same bar" is the task, the step (a card segment: its place and the number of segments) and
  the `ProgressStamp`: the connection and project of the view the cells came from. A new stamp is
  shown at once, so a reconnect or a project change does not animate.
- The stamp lives on each `TaskProgress` entry and changes when the sidebar (or the task page's
  view) is put on show, not at the welcome, so it arrives together with the new values. A held
  sidebar of a hidden window takes it when it is shown.
- Counts and times stay plain text: progress arrives often, and rolling digits would distract.
