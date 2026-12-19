# 3028: remember missing commits in the ancestry cache

Decision: keep commits git lacks, per repository, valid for one ref generation and at most
10 minutes, rather than re-asking git on every settlement pass. The generation is raised by
`git::run_for` after ref-writing subcommands, which covers all daemon write paths in one place.
Rejected: a global generation (any landing git call would clear the set); asking git every
time (about 1,200 spawns a minute). Later the git service may absorb this cache.
