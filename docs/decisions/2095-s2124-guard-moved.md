# 2095: the cargo-test guard lives in s2124.sh

Decision: the `MASON_TESTS_ALREADY_RAN` guard belongs to the script that runs the cargo tail,
`scripts/exit/s2124.sh`. s1261 checks that script, and s2124 is weighted 900 like s06 was.
