# 1957: serialise tests that share the blame script

Decision: the two tests that install a `blamejudge` script hold a module-level mutex for their whole body.

Rejected: a per-world script keyed by daemon; it changes the test seam in product code for a test-only race.
