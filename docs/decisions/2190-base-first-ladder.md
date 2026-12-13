# 2190: ask whether the base is red before the ladder blames a suspect

**Context.** The suspect was run alone first, so a red base made it look guilty; a single
impact-blamed task was parked with no run at all.

**Decision.**
- By-name mode (`alone` is set, `base_first`): `red(&[])` runs the failing tests alone on the base
  and is asked before the suspect. Red: `Pin::Base`, nobody is run.
- Whole-suite mode: `red(&[])` runs the suites that were red, whole. That colour alone proves
  nothing, so it is asked only after the suspect is red alone, and the two runs' failing test
  names are compared: all of the suspect's are the base's means `Pin::Base`. Names missing on
  either side (a cached result, a build failure) keep the old answer.
- Impact rung: each blamed subset, one task included, is run (`pin_single`). Green, or red only
  with the base's failures, clears it and the next rung searches every task. The
  `active.len() == 1` branch is unchanged.
- After an early landing: a multi-task group is re-checked on the moved base, preceded by one base
  question in by-name mode. Whole-suite mode has no sound base question there.

**Red base.** `Pin::Base` leads to `settle_pin`, `Settled::Base`, `raise_base`, `freeze_base`
(`landing.rs`): landing freezes and the urgent "Fix the base" task is filed. `freeze_base` returns
early when a freeze is held, so another reason (Q2's ceiling) is not overwritten.

**Cost.** One extra base run per suspect search in whole-suite mode.

**Not verified.** Whether a ledger-excused base red can reach `Pin::Base` and freeze landing.
