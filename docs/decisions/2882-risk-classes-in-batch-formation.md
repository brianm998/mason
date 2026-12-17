# 2882: risk classes in batch formation

Decision: rank-only batch formation also keeps risk apart, by rules only: a never task lands
alone, a batch takes at most one iffy task. Done inside `apart`, so overlap views, kept-apart
badges and the pool filter share one rule. Alternative (a separate counter in `select`) would
have left the views out of step. See docs/stages/s3129.md for what was not verified.
