# 2663: Compose New Project design mode

Status: accepted (task 2709).

The Compose window follows the Swift one (decision 2603) in words, rules and endpoints:

- Design is the default start; its editor takes the rest of the window and is at least 12 lines tall. Skeleton sends `mode` and no prompt.
- Spec text comes from `GET /newproject/{id}/spec`; the summary has no text, so the state keeps the fetched text while the state is unchanged.
- Plan task states come from `GET /projects/{name}/plan` after Create.
- Cancel ends the session with `POST /sessions/{id}/end` and drops the state; fall back flips the local mode and refetches. Both ask for confirmation.
- Create's gate on the approved spec applies only in design mode.
