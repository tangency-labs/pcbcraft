#!/usr/bin/env bash
# Sign a staged CLI and submit its exact ZIP. The caller publishes it only after success.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=packaging/macos/signing.sh
. "$HERE/signing.sh"
IDENTITY="${MACOS_SIGN_IDENTITY:?Developer ID required}"
cli="$1/pcbcraft-cli"
archive="$2"
sign --options runtime --identifier io.tangencylabs.pcbcraft.cli "$cli"
codesign --verify --strict -R='anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists' "$cli"
ditto -c -k --keepParent "$1" "$archive"
notarize "$archive" 5m
