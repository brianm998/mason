# 1659: s02 ignores the workspace-hack crate

Decision: s02's dependency checks ignore exactly `mason-workspace-hack`; core and engine keep depending on it.
Reason: decision 1568 requires it; removing it would break workspace-hack.py --check / s1578.
Cost: the hack crate's features (tokio, nix, ...) enter core's build graph; purity is enforced on source by check-pure.sh.
