# 1909: a repository MASON creates gets `.mason/` on its base branch at once

Decision 0290's "default no" protects other people's repositories. When the owner asks MASON to create a repository there is nothing to protect, so `create` runs the setup with `land = merge` (`push` with a remote) instead of leaving a `mason/setup` branch. Adopting an existing repository is unchanged.
