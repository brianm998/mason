<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4480: where a monitor opens an agent session (task 4275)

- The default is the provider's own app. The choice is a preference of each monitor, not a daemon
  setting.
- Sessions whose agent needs MASON's tools (New Project and its plan, release and CI setup, steps
  chats) never go to an app; neither do the choices of Make fixes.
- A button never does nothing: no app, then Terminal with the provider's command line, then MASON's
  chat. Another machine or any other failure: MASON's chat. One line says which and why.
- A Terminal session is not marked as handed off: MASON cannot tell when it is open. As with Open in
  terminal, it does not hold the task.
- Beside a running step the task page asks to confirm; other buttons open MASON's chat and say why.
- A review meant for the app is created without a turn. If it falls back to MASON's chat, the
  monitor sends "Go ahead with the review above." so the turn starts.
