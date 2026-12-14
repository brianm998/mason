#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# check-minisign-key.sh --sign fails when the secret's key id differs from the pinned public key's.
set -u
cd "$(dirname "$0")/../.."
S=$PWD/scripts/package/check-minisign-key.sh
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
fails=0
mkdir "$t/bin"
# Fake minisign: signs with key id from $FAKE_ID (hex, as stored in the signature).
cat > "$t/bin/minisign" <<'FAKE'
#!/usr/bin/env bash
while [ $# -gt 0 ]; do [ "$1" = -x ] && out=$2; shift; done
python3 -c "
import base64,sys
b=bytes.fromhex('4564'+sys.argv[1])+b'\x02'*64
print('untrusted comment: x');print(base64.b64encode(b).decode())" "$FAKE_ID" > "$out"
FAKE
chmod +x "$t/bin/minisign"
key=$(python3 -c "
import base64
print('untrusted comment: x');print(base64.b64encode(bytes.fromhex('45645363')+b'\x01'*154).decode())")
pubfor() { python3 -c "
import base64,sys
print(base64.b64encode(bytes.fromhex('4564'+sys.argv[1])+b'\x03'*32).decode())" "$1"; }
mkpin() { printf 'PINNED_PUBKEY="%s"\n' "$1" > "$t/install.sh"; }
run() { PATH="$t/bin:$PATH" FAKE_ID="$1" PINNED_PUBKEY_FILE="$t/install.sh" MINISIGN_SECRET_KEY="$key" bash $S --sign >"$t/out" 2>&1; }
a=dee43b93e4dc7285; # stored order; displayed reversed
mkpin "$(pubfor $a)"
run $a || { echo "FAIL: matching ids rejected"; fails=1; }
if run 0102030405060708; then echo "FAIL: mismatch accepted"; fails=1
else
  grep -q 8572DCE4933BE4DE "$t/out" || { echo "FAIL: pin id not named"; fails=1; }
  grep -q 0807060504030201 "$t/out" || { echo "FAIL: secret id not named"; fails=1; }
  grep -q "$(pubfor $a)" "$t/out" && { echo "FAIL: key bytes printed"; fails=1; }
fi
mkpin "RWxxxxxx-placeholder"
run 0102030405060708 || { echo "FAIL: placeholder pin rejected"; fails=1; }
printf 'nothing\n' > "$t/install.sh"
run 0102030405060708 || { echo "FAIL: absent pin rejected"; fails=1; }
exit $fails
