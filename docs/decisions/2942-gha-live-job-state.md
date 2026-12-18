# 2942: Show each GitHub job's live state on a test card

Status: accepted

Decision: a step out on GitHub shows one line per job ("job k/n running M min on <runner>",
queued, or done with its count) and labels the test count "as of <time>, k of n jobs reported";
while failed tests are run again it shows "rerunning N failed tests" with the elapsed time.
Evidence: on 2026-12-17 cards sat at "1,845 of N tests" for an hour because a GitHub job's log
cannot be read until the job ends; the owner read them as stuck.
