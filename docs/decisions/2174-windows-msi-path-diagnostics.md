# 2174: collect evidence before changing the Windows MSI PATH

Decision: windows-e2e fails because the user PATH lacks the install folder after a successful install, and the repository and saved log do not show why. The MSI's Environment element looks correct, so a WiX change would be a guess, and changing a component GUID breaks upgrades. We add diagnostics (HKCU Path, msi.log lines, always-uploaded msi.log) and keep the PATH assertion unchanged, since weakening it would hide a real install defect.

Unverified: the root cause. A release dry run is needed to see the evidence and choose a fix.
