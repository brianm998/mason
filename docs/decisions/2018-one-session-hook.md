# 2018: one session hook, with a declared project extension

Context: star kept its own Bash hook (`heavy_wrap.py`) for patterns, a UI-test refusal and a signed-`xcodebuild` rewrite, while `mason hook bash` wrapped a fixed list.

Decision: `mason hook bash` is the hook every project uses. Project differences go in `[hook.bash]` of `.mason/mason.toml` (patterns with a class, a `rewrite` script).

Why: one place to read, one refusal text, no per-project hook to drift.

Consequence: the hook reads `daemon.toml` and the project files itself, so it does not ask masond; the agent shims still carry their own copy of the rules.
