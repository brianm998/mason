# 2172: overloaded:load needs a symptom, not a load reading alone

Status: accepted.

A high loadavg is expected on this Mac during batches, and the owner does not want work or warnings gated on it. `overloaded:load` now requires a symptom in the same tick (queue stall, slot wait, CPU-gate hold, repeated late loops), so it corroborates those findings instead of being a separate alarm. Assumed-busy readings stay silent (decision 0458, unchanged).

Rejected: a window of sustained readings (needs history that is not kept); a new config key (the existing limits already define each symptom).
