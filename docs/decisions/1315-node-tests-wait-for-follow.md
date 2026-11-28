# 1315: node tests wait for the coordinator to follow the run

Decision: tests that cancel or take back a node job first wait for the coordinator to list the
run as running on the node, not only for the node's job count. This removes the race rather
than lengthening waits. No assertion is weakened.
