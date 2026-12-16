<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2573 Keep HTTP resource routers separate and authorization central

Each HTTP resource builds a stateful Axum router beside its handlers. The API merges those routers before applying intervention recording and supplying daemon state. The public HTTP module re-exports its existing entry points and helpers. Serving, the single-daemon lock, and announcement live in the serving module.

The principal access table stays in `mason_core::access::ROUTES`, where the loopback, LAN, and WebSocket guards share it. The source parity test follows the API's merges and checks both directions against this table. The daemon integration test also inspects the assembled router's allowed methods using OPTIONS, which avoids invoking mutating handlers.
