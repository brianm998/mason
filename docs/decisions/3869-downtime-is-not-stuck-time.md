<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3869: time masond was down is not stuck time

A gap of more than 5 minutes in the liveness beat is a downtime, reboot or not. An update
takeover is shorter and stays unrecorded. The health check judges ages with recorded downtimes
taken out; counts over "the last day" stay calendar time.

The trade-off: work that goes on without masond (a GitHub run, a step host) gets no credit or
blame for that time, so a task that is truly stuck is found later by as much as the downtime.
