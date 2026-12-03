# 1568: a workspace-hack crate unifies features across `-p` groups

Status: accepted

A narrowed run builds one cargo group per package (`-p a --lib --test x`), and `-p a` resolves a's features with a's dev-dependencies only, so shared crates were rebuilt per group (21-31 `Finished` lines, 6-8 min per runner).

Options:
1. **Workspace-hack crate** (chosen). Every crate depends on a code-less crate that requests the union of features. Whatever `-p` names, the resolution agrees. Which tests run is untouched, `.mason/mason.toml` and `render` are untouched. Cost: a list to keep current, which `scripts/lib/workspace-hack.py` rewrites and its `--check` (in the s1578 exit script) verifies.
2. Pass the union of the pick's packages to each group (`-p a -p b --test x`). Rejected: `--lib`, `--bins` and `--test x` then apply to every named package, so extra targets (and name collisions such as `it`) would run: it changes which tests run.
3. Resolver settings. `resolver = "2"` is what splits dev-dependency features by package; resolver 1 would unify them but also leak dev and build features into normal builds and change cross-platform behaviour. Rejected as too wide.

Not verified: see docs/stages/s1578.md.
