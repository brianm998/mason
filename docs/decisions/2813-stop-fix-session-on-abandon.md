# 2813: an abandon stops the repair session through a polled stop function

Decision: the repair session is stopped by a watcher thread polling a stop function (abandon mark, Force, Land now), not by waiting for the next event or for the rung to end. `run_session` blocks on `next_event`, so only an out-of-band cancel is prompt. A stopped round is recorded "stopped" and not counted as a failed attempt. `landing.rs` is protected; the change there is the stop function passed from `fix_round`.
