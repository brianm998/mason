# 2069: the chat follows by the owner's scrolling; Up/Down history from the transcript

Status: accepted (task 2264).

- Only the owner's scrolling changes whether the transcript follows. A report whose content height changed decides nothing, and a move down never unpins. Reason: the old marker unpinned when one update outgrew the screen, and a programmatic scroll to the bottom must not unpin either.
- Sending always goes to the bottom and pins. Reason: the owner wants to see the reply to what they just sent.
- The history is the transcript's `owner` messages plus the queue, not a list kept in memory. Reason: it survives a reopen and needs no storage.
- Once the owner edits a recalled entry, Up/Down return to the cursor. Reason: multi-line drafts need the arrows.
- The new behaviour is a new feature, `[feature.chat-follow-history]`, with `compose = "todo"`. The task said to edit `[feature.chat-view]` and set its `compose` to "todo". That edit is not made because `scripts/exit/s1751.sh` requires `chat-view` to be done in both desktop clients, and changing that script is a gate change. `chat-view`'s text stays true for both clients. The Compose task (#2265) sets the new feature's `compose` to "done". `clients/features.toml` is protected: this edit only describes the new behaviour and records the Compose debt.
