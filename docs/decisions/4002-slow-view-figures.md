<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4002: what a slow view is, and how its time is split

- A view's time runs from the hello, subscription or event that asked for it (the oldest event
  not yet served) to the moment it is handed to the socket. Over 2 s is slow.
- **queue** is everything before the view's own build began: the pause between rebuilds, the wait
  for a view thread and the views built before it in the same job. **store** is the wait for read
  connections during its build. **build** is the rest, sending of earlier views included.
- The **page on screen** is the views a subscription builds first (`build_order`), not the header,
  sidebar or usage around them.
- The finding is raised when the 95th percentile of a page's views of the last 10 minutes has
  been over 5 s for 10 minutes; one slow view ages out before that.
- The daemon writes the lines the command line and the clients show, so they agree.
