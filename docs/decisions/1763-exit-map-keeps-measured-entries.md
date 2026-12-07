# 1763: The exit coverage map keeps what it measured, and measures what is missing first

Status: accepted (stage 1773, made by hand while the pipeline was stalled).

The map of decisions 1657 and 1658 was rebuilt from nothing each time: a script the rebuild did not reach was dropped, so the map held 448 of 954 scripts and every unmapped script ran in every selection. Each of twelve runners got through about 25 of its 80 scripts in its budget, and a third of that time was spent on scripts that ran into the 900-second limit.

## What changed

- **Carry over.** A rebuild keeps an entry of the last map when its script still exists with the same text hash and the entry was measured less than `MAX_AGE_SECS` ago. A changed or deleted script is dropped. Repeated rebuilds fill the map.
- **Per entry: commit, time, seconds.** `script <path> <hash> <commit> <at> <seconds>`. `at` is when the entry was measured; carrying or re-validating never changes it, so a carried entry cannot keep itself fresh. It ages out by its own `at` (seven days: `exitcov::fresh`, used by `load_fresh`, and the merge). An older file without the extra columns reads with the map's `commit` and `made_at`. An entry older than half the limit is measured again, after scripts with no entry, so a map that nothing changes still renews itself; the map is due again for that reason too.
- **Which commit an entry stands at.** Each rebuild asks the selection rules (`decide`) about every group of entries that stand at the same commit, from that commit to the tip. An entry that nothing since reaches moves up to the tip. One that a change may have altered and that was not reached stays at its own commit (and is carried, because a stale entry answered by whole file is better than none). While such an entry exists the map's own `commit` stays at the last map's, so a selection counts every file changed since as moved (the rule that already answers a hunk in such a file by the file, not by functions). Stale entries leave at the latest after a week. `made_at` is the time of the rebuild; it no longer says how old the entries are.
- **Order.** A rebuild's list is: scripts with no entry, then edited ones, then ones a code change may have altered, then old entries, then scripts that could not be measured and are due another try. A runner measures its lines in that order and the quick ones before the slow ones of a kind (`plan`).
- **Weight.** Runners are filled by the seconds a script took to measure last time (traced), else its weights-file seconds scaled by 1.5, else a minute. Up to 24 runners (was 12), four at a time as before; each wave's result is merged and stored before the next wave starts, so a stop keeps the waves done.
- **Scripts that cannot be measured.** A script that ran over its limit, or exited red under measurement, is recorded in the map as `skipped <path> <hash> <at> <seconds> <why>`. It stays unmapped (so it runs: unknown means run it) and is not tried again for three days (over the limit) or a day (red), unless its text changes. They are listed in the shard's log (`not measurable: ...`), in `exitcov/status.txt` after a rebuild and by `masond exitcov-status`.
- **More rebuilds while incomplete.** A map that lacks scripts is due again two hours after the last one, not a day.

The map still comes from measured execution and the files opened only; nothing reads words in a script.

## Not changed

- The 900-second limit per script and the 85-minute budget per runner. A script over the limit stays unmapped.
