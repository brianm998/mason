# 3077: the project card reads the newest full run

Decision: the card's CI reading keeps the push reading and adds the newest finished full run
(`event == "workflow_dispatch"`) of the base branch, kept apart (`Reading.full`). The card's
state is red when either is red. A running full run shows as `full_running` beside the last
finished one. A full run cancelled by a newer dispatch is passed over (as #3230 does for push
runs); a cancelled newest run counts as red only when a job hit its time limit. Push-run rules
are unchanged. New `CiStatus` fields are optional, so older clients ignore them.
