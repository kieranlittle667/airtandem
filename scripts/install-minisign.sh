#!/bin/bash
# Installs Minisign on a GitHub runner. The update key is a Minisign 2 key, and Ubuntu's own package
# is too old to use it.
set -euo pipefail

version=2.0.1
sha256=a6e6f0eb5affcd13b730fcd04acc0537c9260ef03eee0b510af2c35255c4273d

dir=$(mktemp -d "$RUNNER_TEMP/minisign.XXXXXXXX")
file="minisign-$version-linux.tar.gz"
curl -fsSL --retry 3 -o "$dir/$file" "https://github.com/jedisct1/minisign/releases/download/$version/$file"
echo "$sha256  $dir/$file" | sha256sum -c -
tar -xzf "$dir/$file" -C "$dir"
"$dir/minisign-linux/x86_64/minisign" -v
echo "$dir/minisign-linux/x86_64" >> "$GITHUB_PATH"
