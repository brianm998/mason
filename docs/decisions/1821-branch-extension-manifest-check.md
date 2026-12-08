# 1821: parse a branch's extension manifests in the test step

Decision: the test step parses each extension folder a branch changes with the running
daemon's own scanner and goes red on a refusal. The check lives in `jobs.rs`, not `suites.rs`,
so no protected verdict logic changes. The landing-floor extension is left for the owner.
