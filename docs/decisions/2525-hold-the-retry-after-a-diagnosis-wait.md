<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2525: hold the retry after a diagnosis wait

Status: accepted

The retry or explore listed after `wait_for` in one option is stored with the wait and applied when the blocker lands, not at once. Only the first such action after the `wait_for` is held; actions before it run now. The migration is additive (nullable column), so existing waits retry as before. The migration files are protected: the change needs the owner's approval of that one append.
