# 3695: without `agent_resolver`, a predicted conflict with the base goes back to development

Status: accepted (#3910)

A waiting task predicted to conflict with the base was held out of batches and, without `agent_resolver`, waited for the owner to retry it.

- The resolve-ahead pass now runs for such a project. The known resolvers and `json_union` merge; no session starts. A conflict they leave sends the task back to development at once, with the files named.
- A project with a `resolver` command and no `agent_resolver` is unchanged: the command runs at assembly only, so sending the task back before it would lose what it can merge.
- A resolution made without a session is kept only if it passes the dropped-line audit and the protected-path and weakening inspection. Assembly merges a kept commit cleanly and checks nothing, so without this a resolution assembly would hold for the owner could land. One that fails is dropped and assembly merges the task's own head and decides.
- Projects with `agent_resolver = true` are unchanged, including the gap decision 2805 records (a kept resolution is not inspected).
