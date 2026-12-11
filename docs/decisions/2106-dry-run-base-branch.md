# 2106: a dry run is dispatched on the base branch

Status: accepted (task 2295, s2331).

GitHub's workflow dispatch takes a branch or tag as `ref`, never a commit sha. A dry run makes no tag, so it dispatches on the base branch name. The sha is still passed as the train's `git_ref` input. Before dispatching, the provider reads the branch tip and refuses (kind Invalid) if it is not the sha the gate checked, so a different commit is never built. The base name lives on `GitHubRelease` (from the project's base), not on `ReleaseRef`, which is built literally in many places and is needed by this provider only.
