# 2540: batch size comes from BatchLine.tasks

The size shown at the top of a batch is `tasks.size`, every task the batch formed with. `members` holds only tasks neither landed nor parked, so counting it made the number shrink after a split. Empty `tasks` (older daemon) falls back to `members`, then to the grouped rows. No daemon or proto change.
