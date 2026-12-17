# 2876: A `token_lines` resolver for the regression list

Decision: merge `.mason/regression-tests.txt` conflicts by line key instead of changing the
file to one test per line. Keeping the format leaves `scripts/run-regression-tests.sh` (and the
one cargo invocation per target it gives) untouched. Names merge as a set: base order first, then
each side's additions. Anything else (removed line or name, edited comment) is refused and left to
the session. See docs/stages/s3123.md.
