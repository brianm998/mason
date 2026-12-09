# 1963: a popover, not a tooltip, for the graph card's details

A `.help` tooltip is plain text and cannot hold links. The card uses a `.popover` that opens after
a short rest of the pointer and stays while the pointer is over the card or the panel (short grace
delays on both edges, not assertions). Clicking the card still opens the task. The wording and
links live in `GraphHoverPanel` in MonitorCore so they are unit-testable.
