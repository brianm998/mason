# 2128: RemoveFolder for ProgramsDir in the .msi

Decision: the MasonExe component also removes `ProgramsDir` on uninstall (ICE64 requires every
per-user-profile directory to be removed). Safe: the installer deletes folders only when empty.
The static check in `scripts/tests/wxs_components.py` enforces it. Unverified: later ICE stages.
