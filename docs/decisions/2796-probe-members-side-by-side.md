# 2796: probe the members of a small red batch side by side

Decision: a red batch of at most four, on suites off this Mac, is searched by running each
member but the last alone in one round, not by halving (two or three rounds). The last member is
blamed when all others are green and it is red alone. An interaction falls back to halving.
Touches protected verdict logic (crates/landing, daemon landing.rs): owner approval needed.
