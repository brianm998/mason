<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4015: Opening a chat tool line does not scroll the Compose chat

Until #3778 a chat pinned to the bottom followed any growth, so opening a tool line jumped to the end.
Now, after the owner opens or shuts a tool line, growth is not followed while the transcript holds the
same messages, live text and working state. The next new content, Send or Jump to latest follows as
before. The owner stays "pinned": no timer and no new `ChatFollow` state.

The trade-off: something else that changes the height in that window (the queue taking room) is not
followed either. The Swift chat is unchanged.
