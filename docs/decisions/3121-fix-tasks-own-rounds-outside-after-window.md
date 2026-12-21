# 3121: the fix task's own rounds are outside the after window

Decision: the after measure in `close_loops` leaves out every attempt of the fix task itself that
did not fail, whatever its timestamp. Attempts strictly after the Landed event are still the only
ones counted. This refines decision 1929.

Reason: decision 1929 assumed the landing step stamps its green attempt in the same millisecond as
Landed. On a busy runner it is stamped a few ms later, so it was counted as evidence after the
fix (`learning::a_fix_that_did_not_help_files_one_revert_proposal_with_both_numbers` read "6 of 7").
Sleeps in the test only made this rarer. Leaving the fix task's own non-failing rounds out works
whatever the timing.
