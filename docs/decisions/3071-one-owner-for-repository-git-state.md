# 3071: one owner per repository for git state

Decision: `crates/daemon/src/repo_state.rs` holds each repository's refs, commit graph, missing
set and ref generation, and answers `rev_parse`, `branch_exists`, `commit_exists`, `is_ancestor`,
`merge_base` and first-parent walks from them. Git is started only to build or extend the graph,
to settle a name the service cannot resolve exactly, and for writes.

- **Refs** are read from the ref files and `packed-refs` (symbolic refs and tags are left to git,
  since a tag may be an annotated object).
- **Graph** from `git rev-list --all --parents` once, then `rev-list <new> --not <known tips>`.
  Each commit gets a depth (longest path to a root), so an ancestor walk stops below its target.
  Over 3000 known tips the graph is rebuilt whole instead of excluded by name.
- **Invalidation without polling.** Before every answer the service stats `HEAD`, `packed-refs`
  and every loose ref (time, length, inode) and rereads on any difference; `RepoState::git`
  (the route for writes) invalidates directly and serialises writes per repository.
- **Missing commits** are remembered until the refs change.
- **Budget.** `Budget::look` watches `git::spawns_per_minute()` and raises one alert per episode
  (3 looks in a row over 200 a minute), naming the top call site.
- **Reading files at a commit in-process (gix).** Not chosen in this stage: it adds a dependency
  (a lockfile and supply-chain change) and nothing in stages 1-2 needs it. `cat-file --batch`
  in the landing crate stays. A later stage decides, with the owner.
- **Absorbing `anc.rs`.** `anc.rs` stays as it is; moving debt settlement onto `RepoState` is
  stage 3 (a task of its own), after which its cache is deleted.

Not verified: behaviour on SHA-256 repositories (falls to git for names that are not 40 hex),
very large graphs' memory use (about 100 bytes per commit), and the real alert pass (see the
stage note).
