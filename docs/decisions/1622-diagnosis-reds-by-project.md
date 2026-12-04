# 1622: a cause diagnosis reads only its project's red rows

Decision: the facts for a cause diagnosis filter base_red and persistent_red rows by the task's
project, with the cap applied after filtering. Alternative (filtering after the capped query)
was rejected because it still lets other projects hide the project's reds. No gate or verdict
logic changes; it only narrows what a diagnosis reads.
