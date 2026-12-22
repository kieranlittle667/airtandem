#!/bin/bash
# Checks that a folder holds exactly the signed zip the updater looks for.
#
#     bash scripts/check-release.sh dist [public key file]
set -euo pipefail
export LC_ALL=C
shopt -s nullglob dotglob

public=$(grep -v -e '^#' -e '^untrusted comment:' -e '^[[:space:]]*$' "${2:-update/minisign.pub}" | tr -d '\r')
cd "$1"
zip=AirTandem-windows-x64.zip
files=(*)
[[ "${files[*]}" == "$zip $zip.minisig" ]] || { echo "Expected only $zip and its signature, not: ${files[*]}" >&2; exit 1; }
contents=$(unzip -Z1 "$zip" | sort | tr '\n' ' ')
[[ $contents == 'AirTandem.exe LICENSE README.md ' ]] || { echo "Unexpected files in the zip: $contents" >&2; exit 1; }
minisign -V -P "$public" -m "$zip" -x "$zip.minisig"
sha256sum "$zip"
