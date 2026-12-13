# 2311: base unknown is environmental; the change's own flakes need k of n

A red whose failing tests could not be run at the base twice used to close the step as `Excused`,
and a failing test that passed one immediate rerun was `Flaky` whatever its origin. Both let a
change land with a race it introduced, and three such landings quarantined the test.

Decision: base unknown reruns the attempt twice and then fails the step outside the code. A
failing test that belongs to the change (new at the base, or in a file the diff touches) is
flaky only if it passes five more reruns; otherwise it is the task's. Flake rows carry an `own`
flag; own rows never count toward the three-task quarantine, and a test that first flaked on its
own change is never quarantined automatically (a proposed task is filed instead). Landed in s2536.
