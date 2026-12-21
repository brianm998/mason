# 3242 — Start the Land now fixture batch at capacity

The fixture admitted two tasks into five slots with a three-second window.
Git work before the second admission could let the first task enter verification
alone. Its suite then waited for a gate that the test released only after both
tasks landed, while the test waited for a joint batch.

Use two slots and a 600-second fallback window. The second admission starts
verification immediately, so setup can tolerate slow Git operations without
adding a timer delay to the normal path. Keep the matching batch row across
the wait and API call to avoid selecting a different unfinished batch.

This race was identified by inspection. We could not confirm the batch state
in the historical failures. Production batching and quarantine are unchanged.
