<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2781: gate waits instead of sleeping

Tests wait for a gate file or a later status check, never for elapsed time. The CLI patience for
the rollback test is lowered per call, not for the default 8 s. Update_gap, net_outage and
auto_retry are left as they are until a trace exists.
