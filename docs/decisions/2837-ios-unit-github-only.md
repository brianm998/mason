# 2837: ios-unit runs on GitHub only

`make ios-test` refuses to run without `CI` and a simulator, so `ios-unit` was red whenever the global placement put it on this Mac. A suite key `github_only = true` places a suite on GitHub under every mode and never takes it back here or to a node. `ios-unit` sets it. The Makefile guard, `min_tests` and `ci_jobs` are unchanged. Needs the owner's approval: `.mason/mason.toml` is protected.
