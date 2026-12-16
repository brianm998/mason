# 2679: s1518 anchors on the call the handler makes

Status: accepted.

The handler calls `agent_wait_with` so the in-flight runs are computed once per list. Making http.rs call `agent_wait_of` instead would recompute them for every task. The script's anchor therefore follows the handler.
