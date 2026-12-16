# 2667: node limits live on the host card

Status: accepted.

The jobs stepper moves from the Nodes section to the node's host card (one place to change a limit),
as a menu in the title row. The CPU and swap ceilings join it, through one generic daemon function
(`set_node_setting`) that `set_max_jobs` now calls. "Accept work" per node is deferred: a node's
switch is not reachable from its coordinator today.
