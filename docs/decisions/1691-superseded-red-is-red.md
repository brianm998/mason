# 1691: a superseded red full run is recorded red

Decision: when a full run's first attempt has red jobs and develop has moved past its commit,
record a finished red full test of that commit with its jobs, instead of `cut off`. It is not
rerun and nothing is filed. Cut off stays for cancelled, given-up and lost runs, with the reason
in the row's note.

Why: with develop moving during a multi-hour run every full run was superseded, so no verdict
ever replaced the old red and every batch ran the whole suite. A red full test whose jobs all
have tickets lets batches narrow; unticketed ones still keep them whole, so no batch is less
tested than the gate already allows. This touches verdict recording (a gate input); it needs the
owner's approval.
