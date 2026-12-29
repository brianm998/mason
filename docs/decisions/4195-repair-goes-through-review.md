# 4195: a red develop's repair goes through review instead of stopping for the owner

Status: accepted (owner, 2026-12-27, task 4322). Amends [3510](3510-red-base-fixes-apply-themselves.md).

Of 31 red-base diagnoses since 2026-12-23, 3 were applied and 18 waited for the owner.

- **Protected paths and looser plans**: where the project's `[self] holds` is `review`, the fix
  task is filed. Its change meets the weakening scan and the trust review at `submit_change`, as
  any task's. A plan that reads as loosening something also gets the line "No test, limit or gate
  may be weakened to make this pass." With `holds = "owner"`, or no `[self]`, the card waits.
- **Dismissal**: a recommended `dismiss` is applied only after the failing names of every
  unclosed incident of the project pass at the tip; the incidents then close at that commit. Any
  red refutes the diagnosis and one more starts, told so. A second refuted dismissal, a name that
  cannot be run, or an incident with no names leaves the card to the owner. All incidents are
  run, not only the card's: a card names no incident, and a wrong dismissal costs more than a card.
- **No progress**: an incident open for 2 hours whose fix is not in landing gets one session: an
  urgent task at the strong tier, started at once, holding the failing names and errors, the first
  bad commit, the attempt so far, earlier diagnoses and the CI logs. It becomes the incident's fix.
  It counts in `problems_per_day`. The owner is alerted when it fails or asks. A fix that is
  proposed, deferred or canceled is held by the owner and gets none.

The session is a develop task rather than a second read-only diagnosis: a diagnosis ends in a plan,
which "one fix at a time" would then refuse while the stuck fix is open.

The older fix task stays open. `[diagnose] apply_base_fixes = false` turns all of this off.
