#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2350 exit test: phone-initiated pairing. The open LAN route, the owner-only allow and deny
# routes, the banner kind and the markers in both desktop monitors and the phone are present, and
# the daemon never logs the code with the request.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '"/pair/request", post(crate::pair_request::request)' crates/daemon/src/lan.rs
grep -q '"/pair/requests/{id}/allow"' crates/daemon/src/http/pairing.rs
grep -q '"/pair/requests/{id}/deny"' crates/daemon/src/http/pairing.rs
grep -q 'starts_with("/pair/requests")' crates/core/src/access.rs
grep -q 'REQUEST_TTL_MS: u64 = 120_000' crates/core/src/pair_request.rs
grep -q 'MAX_PENDING: usize = 5' crates/core/src/pair_request.rs
grep -q 'kind: "pair_request".into()' crates/daemon/src/views.rs
grep -q '"pair_request"' crates/daemon/src/views.rs
# The code is returned on the held connection only: no log line in the module names it.
if grep -nE 'tracing::[a-z]+!\(.*code' crates/daemon/src/pair_request.rs | grep -v 'randomness'; then
  echo 'pair_request.rs logs the code'; exit 1
fi
# Swift desktop, Swift phone, Compose desktop.
grep -q 'PairRequest.kind' clients/swift/Sources/MonitorCore/Notifications.swift
grep -q 'pair-request:\\(id):deny' clients/swift/Sources/MonitorUI/TopBar.swift
grep -q 'Request pairing' clients/swift/Sources/MonitorPhone/PairingViews.swift
grep -q 'timeoutIntervalForRequest' clients/swift/Sources/MonitorCore/Pairing.swift
grep -q 'PairRequestRow' clients/compose/app/src/main/kotlin/mason/monitor/ui/TopBar.kt
grep -q 'pair-request:$id:deny' clients/compose/app/src/main/kotlin/mason/monitor/ui/PairRequestUi.kt
# No new proto message or event kind.
if grep -q 'pair_request' schemas/mason.proto crates/core/src/event.rs; then
  echo 'pair_request must stay a banner kind, not a proto or event change'; exit 1
fi
echo "s2350 OK"
