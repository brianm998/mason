<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4223: a Compose timer that starts over runs only with motion on

Rule: in the Compose monitors, a `LaunchedEffect` that delays again and again starts only when
`LocalMotion.current.enabled` is true.

Why: a desktop Compose test counts a waiting `delay` as pending work, so `waitForIdle` (which `setContent`
and every assertion call) never returns while such a loop lives. The test suite then runs into its time limit
with no failure to read (#4214, reverted for this).

The gate is `enabled`, not `enabled && !reduced`. Both apps turn motion on at their window roots; reduced
motion is a user's setting, and their elapsed time should still count up. It only removes the spinner.
`enabled` is false where no app turned motion on, which is the tests.

Trade-off: with motion off the loading line is drawn from the model when something else redraws it, and does
not appear or count up by itself. A test that turns motion on and leaves a view awaited must drive the clock by
hand (`mainClock.autoAdvance = false`).
