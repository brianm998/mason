<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4719: a converted `--exclusive` request leaves one compile unit free

Status: proposed (the owner approves it with the change). Changes the amount set by s552 and s681.

An `--exclusive` request from an origin that is not a person, and not in `[order] exclusive_origins`, takes all `compile` units but one (the one unit when there is only one). It was never promised a quiet machine, since test suites already run beside it, and taking every unit stopped every build here, landing's included, for as long as the command ran.

The free unit is not reserved: whoever ranks first takes it, and a landing ranks ahead of other pipeline work. A person's own `--exclusive`, an allowed origin and a task's step are unchanged.
