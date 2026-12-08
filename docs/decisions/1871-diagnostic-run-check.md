# 1871: a diagnostic `run_check` of one named suite

An agent that needs a suite above development run on a node must be able to do it without the owner. `run_check` gains `suite` (needs `tests`): that one suite runs filtered, on its normal placement, and the answer carries its output. It is a separate kind of run, `diagnostic`, so it keeps no green, red or sighting, and the test step still schedules the suite. Requiring filters keeps it from becoming a way around the test step's selection; a suite that cannot take filters is refused.
