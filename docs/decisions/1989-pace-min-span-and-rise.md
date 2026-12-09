<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 1989: the pace needs 10 minutes and 3 points

Decision: `pace()` reads no rate from readings under 600 s apart or rising under 3 points. The
provider reports whole percent, so 1% in 49 s (73%/h) held all admissions after the 2026-12-09
12:20 reset. Real bursts (4% to 63% in 10 min) pass both thresholds. A full window still holds.
