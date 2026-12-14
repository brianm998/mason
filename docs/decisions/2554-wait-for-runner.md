<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2554: a check with no runner waits

Status: accepted

The wait lives in hostedcheck.rs (not protected) so the lint check holds rather than failing the batch. A bounded wait of 2 h precedes the old environmental error. The landing.rs change is left for the owner's approval.
