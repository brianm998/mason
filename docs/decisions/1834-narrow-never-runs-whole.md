# 1834: a narrow_never hit with no smoke list runs whole; a vacuous narrowed run reruns whole

`narrow_never` means "do not trust narrowing for this path". Under `whole_later` with no
`narrow_smoke` the step ran only the pick, which can be a base class with no tests and then
went red as vacuous (star #1973). The step now runs such a suite whole, and any narrowed run
that executes no tests reruns the suite whole once. The whole run's verdict stands, so no red
turns green except by a real run. Protected files (crates/testing, suites.rs) need owner approval.
