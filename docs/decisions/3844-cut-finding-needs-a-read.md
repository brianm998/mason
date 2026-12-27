# 3844: an approval over an unread, cut weakening finding is `unsure`

The trust reviewer's prompt holds 120,000 bytes of diff. When a file with a weakening finding is cut, wholly or in part, the reviewer must see it through `git_read` before its approval counts.

A file counts as read when an answer showed its hunks (`diff`) or its old text (`show <base>:<path>`). Reading the checkout (Read, Grep) or the new version does not count: it cannot show a removed line, and the daemon does not see those calls. `log`, `blame`, `grep` and `diff --stat` do not count either.

Trade-off: a change with very many cut findings needs many calls (an answer is cut at a fixed size), so it may end at the owner although the reviewer would approve. Protected files without a finding are asked for in the prompt but not enforced.
