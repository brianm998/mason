#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Install the pinned cargo-nextest (#3347, decision 3137) from its GitHub release into
# $CARGO_HOME/bin (default ~/.cargo/bin). Used by the GitHub workflow, by nodes (docs/nodes.md)
# and by hand. Nothing happens when the pinned version is already there. The archive is unpacked
# only after its SHA-256 matches the digest pinned here.
set -euo pipefail
# The version and the digests below change together: each digest is that of the release asset
# cargo-nextest-$version-<target>.tar.gz, as GitHub lists it for the tag cargo-nextest-$version.
version="0.9.100"
sha_linux_x86_64="de8843f9d4cd72ba7ff3995679536b8a5638ebc8f94848cb988c7549d9dc4e7d"
sha_linux_aarch64="53c2e65b61a3736304b3784f1300aaef61fc1538e0b36b7bc7461d4a1c690556"
sha_apple="0d8c1fc024a6a72ebe8a76f3db9220f8c01c7247dc3e68747838393bb7adc957"
bin="${CARGO_HOME:-$HOME/.cargo}/bin"
if "$bin/cargo-nextest" nextest --version 2>/dev/null | grep -q "cargo-nextest $version\b"; then
    echo "cargo-nextest $version is installed"
    exit 0
fi
case "$(uname -s)" in
Linux)
    case "$(uname -m)" in
    x86_64) target=x86_64-unknown-linux-gnu want=$sha_linux_x86_64 ;;
    aarch64 | arm64) target=aarch64-unknown-linux-gnu want=$sha_linux_aarch64 ;;
    *) target="" ;;
    esac
    ;;
Darwin) target=universal-apple-darwin want=$sha_apple ;;
*) target="" ;;
esac
if [ -z "$target" ]; then
    echo "install-nextest: no pinned cargo-nextest for $(uname -s) $(uname -m); use cargo install --locked cargo-nextest --version $version" >&2
    exit 1
fi
asset="cargo-nextest-$version-$target.tar.gz"
archive="$(mktemp "${TMPDIR:-/tmp}/cargo-nextest.XXXXXX")"
trap 'rm -f "$archive"' EXIT
curl --proto '=https' --tlsv1.2 -fsSL -o "$archive" \
    "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-$version/$asset"
if command -v sha256sum >/dev/null 2>&1; then
    got="$(sha256sum <"$archive")"
else
    got="$(shasum -a 256 <"$archive")"
fi
got="${got%% *}"
if [ "$got" != "$want" ]; then
    echo "install-nextest: SHA-256 mismatch for $asset: expected $want, got $got; nothing installed" >&2
    exit 1
fi
mkdir -p "$bin"
tar -xzf "$archive" -C "$bin"
"$bin/cargo-nextest" nextest --version
