# 1869: A landed fix for a reusable job counts across workflows

Decision: a landed task naming `<any workflow>/<reusable job>` holds back an older red of that
job in any workflow, and signature-less repeats are found by title (own key or reusable job).
Why: the job is one piece of code; the fix applies to every caller. Cost: a plain job name still
matches only by its own workflow, so unrelated jobs are not held back.
