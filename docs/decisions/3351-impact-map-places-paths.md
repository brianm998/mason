# 3351 — The impact map places a path for the testing level

The level selector widened every path outside `crates/` and `clients/` to `full`, though the
project's `[impact]` map names it. The map is the project's own statement of which suites a path
needs, so a path it names is placed. Catch-all patterns are ignored for this, so a map with `**`
does not place everything. Empty lists place a path with no suite. Verdict logic in a protected
file; owner approval needed.
