# 3314: a one-poll sweep of nearly every asset is suspect, not demand

Decision: gains at a poll where >= 90 % of >= 6 existing assets of a repo rose, >= 90 % of them by
exactly 1, count in the totals but not in the 7/30 day windows or buckets, and are reported as
`suspect`.

Why: the counter cannot tell a scanner from a user; a whole-list +1 is the scanner's signature.
Keeping the gains in `total` stays truthful to GitHub; leaving them out of the windows keeps the
card from reporting demand that was not there.

Cost: a real, simultaneous +1 on nearly every asset of a repo with 6 or more assets is also
hidden from the windows (still visible in `suspect` and the note). The thresholds are `pub const`s.
