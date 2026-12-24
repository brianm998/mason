# 3491: one release alert per train (task 3753)

Approved by the owner on 2026-12-22.

- A train's alert is for its newest build that ended failed or unconfirmed. A newer build that is
  running or cancelled says nothing; a newer ready or failed one replaces it. Discarding the
  alerted build clears it and raises no older one.
- A cancelled build raises no alert (it did before): the owner cancelled it.
- A retry into the same tag keeps the alert it has, so starting it announces nothing. If the retry
  fails too, the same alert stays and is not announced a second time.
- The "fix loop stopped" alert (`release-fix:<id>`) shares the kind and opens the same page.
