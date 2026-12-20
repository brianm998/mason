# 3107: a NodeJobId type for every /node/jobs call

Decision: the coordinator's calls to `/node/jobs/...` take a `NodeJobId` (`node_run`), so a raw
run id does not compile. The mapping from run id is unchanged. The project name is checked at
registration against `safe_name` rather than mapped on send (older nodes would not accept a
mapped name). The node's accepted set is unchanged.
