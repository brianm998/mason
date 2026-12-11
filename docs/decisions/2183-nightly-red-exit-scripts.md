# 2183: fix the stale nightly exit scripts, never loosen them

Decision: each red script is fixed where it was wrong. Stale greps follow the code that replaced the text they matched (s1576, s203, s2075, s2259); pipes into `grep -q` under pipefail become here-strings (s26, s1687); s26 follows the pinned minisign key (#2248) with a stand-in `minisign` and leaves real signature checks to s274; s703 gets a coverage map in its probe because selection is by coverage only (decision 1656). No assertion is dropped and no timeout is changed. The `! grep` in s1687, which `set -e` ignores, now fails the script.

Unverified: s2044 and s1687 as full runs (s2044's cause is not found; its failure dump is extended), and s26 on this change until the check answers. features.toml is untouched. The scripts changed are protected and need owner approval.
