<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2408: TestFlight export red is an Apple account matter

Status: accepted.

The archive step passes, so the #2226 compile fix holds. The export step fails for lack of a distribution
certificate and App Store profile. Changing ExportOptions or the workflow would not create them, so only
the docs change and the owner fixes the account.
