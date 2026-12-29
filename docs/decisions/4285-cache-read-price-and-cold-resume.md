# 4285: what a cache read costs, and what counts as a cold resume

- **Read price**, in input tokens: 0.05 for Opus and Sonnet 5.5 and 5.6, 0.025 for Fable 5.1 and
  5.2, 0.1 for every other model, known or not. One table, `CACHE_READ_PRICES` in
  `crates/adapters/src/claude.rs`. The 1.25 and 2 write prices are unchanged.
- **Cold resume**: the first turn after a wait wrote more to the cache than it read from it. A
  lapsed cache reads little (at most a prefix shared with other sessions) and writes the context
  again; a live one reads the context and writes the last exchange.
- **Continued fresh** resumes are counted apart: they read nothing by choice. They do count in
  the first-turn average, being new sessions.
- **Not reported** is per provider and project: no recorded turn in the range means resumes and
  first turns are not reported, and no row with a write figure means writes are not.
