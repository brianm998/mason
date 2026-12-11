#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# check-minisign-key.sh names minisign 2 SLH-DSA keys and says how to fix them.
set -u
cd "$(dirname "$0")/../.."
S=scripts/package/check-minisign-key.sh
fails=0
mk() { python3 -c "
import base64,sys
n=int(sys.argv[2]);b=bytes.fromhex(sys.argv[1])+b'\x01'*(n-2)
print(sys.argv[3]);print(base64.b64encode(b).decode())" "$1" "$2" "$3"; }
for k in "$(mk 534c 158 'untrusted comment: minisign2 encrypted secret key')" \
         "$(mk 534c 300 'untrusted comment: x')" \
         "$(mk 4564 158 'untrusted comment: minisign2 encrypted secret key')"; do
  out=$(MINISIGN_SECRET_KEY="$k" bash $S 2>&1) && { echo "FAIL: SLH key accepted"; fails=1; }
  case "$out" in *"minisign 2 SLH-DSA key"*"minisign -G -E"*) ;; *) echo "FAIL: no hint: $out"; fails=1 ;; esac
done
grep -q 'minisign -G -E' docs/RELEASING.md || { echo "FAIL: docs"; fails=1; }
grep -q 'minisign -G -E' prompts/release-setup.md || { echo "FAIL: prompt"; fails=1; }
exit $fails
