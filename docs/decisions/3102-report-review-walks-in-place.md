# 3102: Report and review log walks apply each event in place

Decision: `report::Collector::feed` and `review::walk` apply each event with `reduce_in_place`
instead of `reduce` (a full `World` clone per event), as 934da5fd10 did for the introspect
replay. Report numbers are unchanged. `Collector::feed` snapshots only the open runs (with their
`StepRun`) and the waits before applying, and refreshes task project names from `Touched.tasks`;
when an event touches a project (a rename) it rescans all tasks, as the old per-event loop did.
