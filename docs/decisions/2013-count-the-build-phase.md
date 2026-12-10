# 2013: count the build phase

Status: accepted (task #2208).

Decision: build output is counted for display, as a sub-count beside the step's own figure.

- The total is the tool's own when it gives one (swift), else the usual figure from past
  successful builds of that suite, offered as `History` so clients draw it lighter.
- A build that compiled nothing shows no sub-count.
- History is kept in `step_history` under "<suite> / build units" with a synthetic run key,
  because that table holds one row per run and the step's own row must stay.
- Build sub-counts are excluded from `rollup`: units of compilation are not tests.
- Display only. No verdict, gate or limit reads the count (`suites.rs` is protected; the owner
  approves the display-only edit).

Alternatives left: a new table (needs a migration), counting GitHub builds from the final log.
