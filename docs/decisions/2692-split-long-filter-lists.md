# 2692: split long filter lists; exact module prefixes

Decision: a binary's too-long filter list is split into several runs (at most 8 of 12,000
characters) rather than folded into prefixes or run whole. A prefix is used only if it matches no
unpicked test, because libtest filters are substrings. The replayed effect is unmeasured.
