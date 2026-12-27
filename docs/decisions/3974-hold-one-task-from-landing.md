<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3974: a hold on one task's landing

Task #4179. The owner could hold a project from landing, but not one task.

- The hold waits at landing only: exploring, development, tests and review go on. It may be set
  in any state that has not ended, has no expiry, and only `--off` lifts it.
- Nothing passes it: Land now and force are refused, and a testing pause, the red lane,
  `verify = "after"`, express and a reopened batch all go through the same push gate.
- "Held" is never answered for a change that then lands. The push is claimed under the landing
  lock right before it happens; after that, or when the head is already on the base, the hold is
  refused.
- A member of a running batch leaves it through the retry path (its landing step starts again).
  The restart rule (decision 1447) is not asked, since the owner's hold is the request.
- The parts a plan is split into inherit the parent's task overrides, the hold among them: a part
  of a held task is held too, and each is lifted by itself.
