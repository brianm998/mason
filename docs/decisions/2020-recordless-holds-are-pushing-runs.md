# Recordless holds are runs being pushed

Status: accepted (s2245)

A hold is written before its run's record exists. Treating a missing record as an ended run made
views delete live holds. Now holds carry `written_ms`: readers list a recordless hold younger than
the orphan window and delete nothing; only the reaper frees it after the window. Old holds without
the field keep the previous rule so nothing lingers. The run's end clears the step message through
the empty-phase call of `on_phase`, avoiding an edit to protected `suites.rs`.
