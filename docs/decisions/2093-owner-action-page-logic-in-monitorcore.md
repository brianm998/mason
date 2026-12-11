# 2093: The owner-action page decides in MonitorCore, the view only draws

Status: accepted (task #2251)

Which rows, which buttons, the text of each status, the "N of M done" line and which generic
controls are hidden are in `OwnerAction` (MonitorCore), tested without a window. An item is done
when ticked or when the daemon found it present, and only a not-done item gets a Done button.
Tick and help go through the monitor's raw command path with their own ids (`oa-tick:<task>:<item>`,
`oa-help:<task>`) so a refusal lands on its row, not in the page's one action error, and a help
answer reuses the owner-session dialog. Hiding is a flag per control (`OwnerAction.Controls`), so a
code task keeps every control.
