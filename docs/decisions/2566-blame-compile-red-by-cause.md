# 2566: blame a compile red by its cause

Decision: a lint red with rustc compile errors is blamed on the tasks whose diff changed the
field, method or item the error names; the file the error shows in is the fallback.
A blame is held for one round, and dropped when the same error returns at the same place.

Why: the file of an error is where a literal breaks, not who broke it; it may be a file no
task touched. Holding the blame costs one lint run for a wrong blame and saves the bisection.

Trade-off: a parked task waits one round before it hears of its send-back.
