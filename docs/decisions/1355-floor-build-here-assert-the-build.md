# 1355: assert the floor's build, not every GitHub connection

Status: accepted (task #1360)

The test counted every connection to the fake GitHub and expected 0, but the same world runs the
task's own suites under the global Remote switch, and those reach GitHub by design (#815). The
floor's build stays local (`executor_for(.., None)` is Local). The test now records each
request and asserts none names `build.sh`; `a_floor_set_to_github_goes_there` asserts one does,
which proves the recorder can tell a floor build from a suite run.

The source of the one hit was inferred from code, not observed: no local run was possible. If the
test still fails with a `build.sh` request, the floor itself reached GitHub and the code is wrong.
