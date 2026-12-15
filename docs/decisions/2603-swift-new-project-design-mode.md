# 2603: Swift New Project design mode

Status: accepted (task 2708).

The window gets the daemon's design mode as the default start. Choices:

- The spec text comes from `GET /newproject/{id}/spec`; the session summary has no text, so the state keeps the fetched text while the state is unchanged.
- Plan task states come from `GET /projects/{name}/plan` after Create; the session's own `plan` has none.
- Cancel ends the session with `POST /sessions/{id}/end` and drops the window's state; the view closes the window.
- Fall back flips the local mode at once and refetches; Create's gate applies only in design mode.
- Skeleton start sends `mode` too and no prompt.
