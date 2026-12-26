# 3670: a filtered run's doc tests are judged with the whole run

`scripts/test-parallel.py` passes name filters to the doc tests too, where they often match nothing. The exit runners' cargo shim calls such a call vacuous (exit 3, decision 2657), although the executables ran the named tests.

Decision: with name filters, a vacuous doc-test call passes when the executables ran at least one test. A filter that matches no test anywhere still fails under the shim. The shim itself is unchanged.
