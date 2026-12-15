# 2596 — refuse owner steps that cannot run here

Context: star #2739's step created its own `dir`, used `any` on a coordinator-only Mac and
assumed unbuilt prerequisites. Decision: a pure check beside `node_step_gaps` refuses the
mechanical cases, with the coordinator's dir stat injected; prerequisites stay the agent's rule in
the tool description. Protected file contracts (`contract.rs`) edited: description text only; it
tightens and weakens nothing.
