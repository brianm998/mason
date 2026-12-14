# 2400: the run-ref sweep judges by the record

Status: accepted.

A run ref is live only while its record says the run is out (or a cancel is pending). A finished
record whose ref is old is deleted even when GitHub cannot say the commit's age. A ref with no
record and unknown age is kept. Branches not under `mason/` are reported, never deleted.
