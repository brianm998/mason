# 1457: landings get a typical time, and a landing floor without one

Status: accepted.

## Context
`stuck:task` read "usually at most 0 min" for every landing over 30 min: a successful land run never had a measured span.

## Decision
- A task's last succeeded run ends at the time the task landed or failed.
- Typical times are per project and step name: one project's landing takes seconds, another's 20 min.
- Without history, `stuck:task` for a landing uses `long_landing_min_ms` (2 h), as `stuck:long` does. Other steps keep `stuck_min_ms`.
- The five-sample minimum stays.

## Consequences
- With history, a landing's limit is three times its typical high end, at least 30 min.
- A project's steps have no typical time until it has five samples of its own. Before, it shared the figure of every project's runs of that step name.
- A silent landing with no history is reported after 2 h instead of 30 min. This loosens a health verdict and needs the owner's approval with the change.
