# 3878: overloaded:load needs a waiting task

Status: accepted. Supersedes the symptom list of decision 2172 (stage s2397).

`overloaded:load` is raised only for a measured high load while a task has waited for a slot longer than `slot_wait_ms`. A queue stall, a CPU-gate hold or late event-loop wakes no longer raise it: none needs a waiting task, and each has its own finding. A CPU-gate wait longer than the limit is a slot wait, so it still counts. Assumed-busy readings stay silent (decision 0458, unchanged).
