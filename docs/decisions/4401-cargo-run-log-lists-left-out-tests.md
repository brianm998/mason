# 4401: The cargo run log lists every test that did not run

Decision 2751 answers a `cargo test` call of an exit script from a log of the cargo-workspace run.
A filter counts as answered when it matches a passing name and no failed or ignored one. A narrowed
run listed only the names it ran, so a filter such as `net_outage::` was answered by the part of the
module that ran.

Rule: landing's log lists every test of the tree (`filtercheck::universe`, the `#[test]` fns read from
the source). A test with no case in the run is `ignored`. A filter that matches one runs for real.
A name held by two packages needs two cases.

Trade-off: the list is read from source, so a test compiled out on this machine (`cfg`) counts as
not run and its module's filters run for real. A test made by a macro is not listed and is not
protected. Withholding the log from every narrowed run was rejected: most landing runs are narrowed,
and the exit tier has a time budget.
