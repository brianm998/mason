# 3129: the priority travels on the task row

Decision: `TaskRow.priority` (field 41) is a string with the words `GraphNode.priority` uses, derived from `Task.priority` by `graph_name()`. A change emits `TrackerEdited`, so a row built afterwards is fresh. Additive: an older daemon sends "".
