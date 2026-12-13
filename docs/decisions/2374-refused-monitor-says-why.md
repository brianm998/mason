# 2374: a refused monitor says why, and updates warn before locking one out

Decision: the daemon keeps refusing exactly as before (statuses unchanged); only the wording
changes. Monitors treat 401/403/426 as "refused", never as "daemon down". An update warns, in
`mason update status`, when the target's `MIN_PROTOCOL` exceeds a connected monitor's protocol.

Why a warning and not an automatic monitor build: the build needs the monitor's own path and
kind, which only its update request carries; building unasked is outside what #2547 could
verify. The warning is cheap, never holds the update, and leaves the owner the choice.

Trust: `update_plan.rs` (protected) gets one added line that appends the warning;
`loopback.rs` and ws hello change wording only.
