#!/bin/bash
# Signs the zip in a folder for the updater, in GitHub Actions. To sign on your own computer, use
# release.ps1.
#
#     bash scripts/sign-release.sh dist
#
# The key and its password come from MINISIGN_KEY and MINISIGN_PASSWORD.
set -euo pipefail

: "${MINISIGN_KEY:?Add the update key to the release environment. See docs/releasing.md}"
: "${MINISIGN_PASSWORD:?Add the update key password to the release environment. See docs/releasing.md}"
zip="$1/AirTandem-windows-x64.zip"
version=$(grep -m1 '^version = ' Cargo.toml | tr -d '\r' | cut -d'"' -f2)

umask 077
key=$(mktemp)
trap 'rm -f "$key"' EXIT
printf '%s\n' "$MINISIGN_KEY" | tr -d '\r' > "$key"
password=$MINISIGN_PASSWORD
unset MINISIGN_KEY MINISIGN_PASSWORD
# Minisign 2 would call it .minisig2, but the updater looks for .minisig.
printf '%s\n' "$password" | minisign -S -s "$key" -m "$zip" -x "$zip.minisig" -t "AirTandem $version"
