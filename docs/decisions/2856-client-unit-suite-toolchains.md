# 2856: toolchains by suite-name prefix, extended to android* and ios*

Decision: keep the prefix rule in `remote::toolchains` and add `android*` (java) and `ios*` (swift),
guarded by a test over `.mason/mason.toml`. Deriving it from the command was not done: the function
takes only the suite name, and the test checks the command against the rule instead.
