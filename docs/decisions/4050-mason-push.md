<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4050: what `mason push` checks before it pushes

Task #4316.

- It runs landing's own checks: the `lint` tier, the build floor, the selected tests and the
  regression set. There is no second definition of green.
- It takes slots ranked as an interactive request, ahead of pipeline work, because a person waits.
- A base that moved during the check is folded in. Lint and the build run again only when
  landing's rule says the move can change the result; the tests are not run again. So the pushed
  commit can hold a newer base than the one the tests saw, exactly as a landing batch can.
- `--override REASON` skips the tests only. Lint and the build floor always run. It is recorded as
  a `push-override` intervention and the outside-push watch tests the new tip without its grace.
- The `pre-push` hook is local and `git push --no-verify` passes it. That is accepted: the
  outside-push watch stays as the net below.
- Only the owner's own local process may call `POST /push`; a step's agent never pushes.
