# 2373: Land now and Force end a batch's wait for a unit

Decision: the wait is ended by the owner's flag through `BatchOwner::alive`, so every broker
wait of the batch (including a suite's runner lease, which already used it) ends the same way.
A frozen project's Land now still does not count, as for `Members::land_now`.
