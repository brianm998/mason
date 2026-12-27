<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# A red base alerts the owner only when MASON is stuck (task 3817)

A red base is "somebody's" while it has an open fix task or an automatic rerun goes on. Fix tasks
are what a red freeze, the CI watch, the red full run's schedule (not its flaky tasks) or a
diagnosis card filed or waits for.

The owner gets one alert per red-base problem, only when nobody is on it and:

- a card waits that MASON looked at and may not apply (or automatic fixes are off);
- three diagnoses did not clear it;
- the day's diagnoses are used up.

A fix task that failed or asks the owner already has an alert of its own, so no second one is
raised; the card's line names it. The exception is a waiting card, which is a question of its
own. A fix MASON applied by itself is listed for an hour and asks nothing.

The same open tasks stop a second automatic fix, however the first one was filed.
