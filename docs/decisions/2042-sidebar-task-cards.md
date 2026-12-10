# 2042: Sidebar task rows are task cards at the panel's width

Status: accepted (owner, 2026-12-09)

The sidebar's rows look like the shared task cards, filled with the status colour (the owner's choice), with no `-` or `+`: the panel's divider sets the width and the cards follow it. The row's content does not change; the progress cells become the card's bar, the time, usual time, model and state icon stay as the meta line (giving way as before), and Approve, the issue link and the blockers go under the card. A fixed 6 pt gap, a 2 pt accent ring for the selected card. The iPhone sidebar uses the same cards at the screen's width.

Not verified: the tests were not run in the authoring session.
