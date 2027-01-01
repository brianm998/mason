<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4218: landing exit scripts run side by side and are planned with measured times

- A suite's `jobs` key (default 1) is how many exit scripts a landing run of it runs at once.
- The fit's budget is `jobs × (limit − margin)`: the runner keeps the margin of wall time, so each lane loses it. A `# mason: alone` script weighs `jobs` times its time, since it holds every lane.
- A script's time is that of the last run that belongs to no task in which it passed or was killed at its own limit. A script that failed early or was cut at the run's budget does not say how long it takes.
- The times are kept in the data directory, not in a tracked file, so no batch conflicts over them. They win over the weights files; a script in none of the three is taken as 60 s.
- A script's own limit and the suite's limit do not change.
- Amended by decision 4757: `jobs × (limit − margin)` is only the hard budget; the map's picks are planned for 10 minutes.
