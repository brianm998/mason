# 2144: iPhone owner chat and sessions

Decision: add a Chats screen (More row and Home toolbar item) instead of a Home section; keep the
sheets attached at the tab-stack root and make the chat sheet size platform-dependent.

Why: the sheets already worked on the phone; only the entry and the 600 pt minimum were missing.
The active-sessions panel stays Mac-only (its tests assert that); the Chats screen lists the same
sessions. The SSH key sheet is already reachable through the push banner, so no Settings entry.
Not verified on a device.
