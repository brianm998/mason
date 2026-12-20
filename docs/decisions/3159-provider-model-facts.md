# 3159: provider model facts

Decision: model facts come from each adapter's own source (Claude table, Codex catalogue, local
account config); the 7-day comparison reuses the usage aggregation (`Agg`), matching a run's full
model name to the offered alias by substring. No prices are invented. Alternative rejected: a
second token sum for the dialog, which would drift from the usage page.
