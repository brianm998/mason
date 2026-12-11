# 2160: Fold an over-long filter list to module prefixes

Status: accepted (#2349)

Decision: of the two options in the task, fold (not split into groups). A folded filter is still a plain libtest substring filter, so the command shape, the runner split and the 12,000-character bound (decision 1656) are unchanged. Prefixes are taken in order of fewest unpicked tests added, then shortest prefix; only when the top-level prefixes still do not fit does the binary run whole. Every picked test still matches a filter; the extra tests are reported in the note.
