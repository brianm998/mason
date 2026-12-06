# 1696: exit s1015 checks the coverage note

Status: pending owner approval (the edit touches protected `scripts/exit/**`).

The old s1015 described a removed design: unit narrowing without a note, via `unit_modules`. Commit 9c18e970f removed it, and coverage narrowing (decisions 0721, 1567, 1577) writes `by the coverage map of <commit>`. s1015 now keeps its refusal of the by-name-scan note and checks that this note and its test exist. This supersedes the "unit narrowing has no note" line of decision 1008, which is left unedited.
