# 2992: a forecast-driven reserve replaces the static landing unit

A landing that follows a test step ending in minutes had to queue behind new work, because the kept unit was fixed. The reserve is now computed from a forecast (steps and releases expected to need units within a lookahead), capped, and expires on its own if unused.

It is off by default (`reserve_max_units = 0`) because the forecast producer is not built yet; turning it on with no producer would reserve nothing and drop the static unit. The clock is a parameter of `set_forecast` so the behaviour is testable without waiting.

Trust: `crates/daemon/src/sched.rs` is protected.
