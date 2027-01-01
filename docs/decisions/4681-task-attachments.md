<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4681: files on a task

- Files live in the task's folder, not the worktree, so they cannot be committed by accident. Limits:
  25 MB a file, 20 files a task, names of at most 200 bytes with no leading dot.
- They are reference data, not instructions, and only the owner adds or removes them. A step's agent
  cannot attach, and `mason task add --attach` under a run token is refused before filing.
- A filing with files is held by being filed `proposed` (`hold_for_attachments`); the upload of the
  last file (`release=1`) approves it. A failed upload leaves it proposed. This was chosen over a new
  held state or a far `not_before`: proposed already never starts, and needs no new event.
- The CLI sends a file as plain HTTP on the loopback listener, because the client socket carries JSON
  only.
