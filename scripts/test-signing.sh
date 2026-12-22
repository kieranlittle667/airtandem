#!/bin/bash
# Tests signing and checking a release with a throwaway key. Needs Minisign 2 and zip.
set -euo pipefail

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
dist="$work/dist"
zip="$dist/AirTandem-windows-x64.zip"

fail() { echo "FAILED: $1" >&2; exit 1; }
refuses() {
    local what=$1
    shift
    if "$@" >"$work/output" 2>&1; then fail "$what"; fi
    echo "ok: $what ($(tail -n 1 "$work/output"))"
}
new_key() { printf 'test\ntest\n' | minisign -G -s "$work/$1.key" -p "$work/$1.pub" >/dev/null 2>&1; }

mkdir "$dist" "$work/files"
touch "$work/files/AirTandem.exe" "$work/files/LICENSE" "$work/files/README.md"
(cd "$work/files" && zip -q "$zip" ./*)
new_key right
new_key other
key=$(cat "$work/right.key")

refuses 'no key' env -u MINISIGN_KEY MINISIGN_PASSWORD=test bash scripts/sign-release.sh "$dist"
refuses 'an empty key' env MINISIGN_KEY= MINISIGN_PASSWORD=test bash scripts/sign-release.sh "$dist"
refuses 'no password' env -u MINISIGN_PASSWORD MINISIGN_KEY="$key" bash scripts/sign-release.sh "$dist"
refuses 'the wrong password' env MINISIGN_KEY="$key" MINISIGN_PASSWORD=wrong bash scripts/sign-release.sh "$dist"
[[ ! -e $zip.minisig ]] || fail 'something was signed'
refuses 'an unsigned zip' bash scripts/check-release.sh "$dist" "$work/right.pub"

MINISIGN_KEY="$key" MINISIGN_PASSWORD=test bash scripts/sign-release.sh "$dist"
bash scripts/check-release.sh "$dist" "$work/right.pub"
echo 'ok: a signed zip'
refuses 'a different key' bash scripts/check-release.sh "$dist" "$work/other.pub"
refuses "a key that isn't in update/minisign.pub" bash scripts/check-release.sh "$dist"

cp "$zip" "$work/original.zip"
(cd "$work/files" && echo changed > LICENSE && zip -q "$zip" LICENSE)
refuses 'a changed zip' bash scripts/check-release.sh "$dist" "$work/right.pub"
cp "$work/original.zip" "$zip"
touch "$dist/extra"
refuses 'an extra file' bash scripts/check-release.sh "$dist" "$work/right.pub"
