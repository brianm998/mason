# 2504: park a lone member after two timeouts on different tests

Status: proposed (verdict logic; waits for the owner).

With one member there is nobody to split, and two kills on different tests give no hang to pin.
Holding stops all landing on the owner; parking sends the member back with the note and a later
round settles it. Multi-member batches stay held (safety unchanged); a third run elsewhere is
left for a follow-up.
