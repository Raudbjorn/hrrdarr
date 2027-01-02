#!/usr/bin/env bash
# Usage: sign-release.sh <version> <Rust target> <bundle directory> <output directory>
set -euo pipefail
umask 077
version=$1
target=$2
bundle=$3
prefix=$4/$target
[[ $version =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]
[[ $target == x86_64-unknown-linux-gnu || $target == aarch64-unknown-linux-gnu ]]
cp "$bundle/hrrdarr" "$prefix-hrrdarr"
tar --format=ustar -czf "$prefix-web.tar.gz" -C "$bundle" web
for file in "$prefix-hrrdarr" "$prefix-web.tar.gz"; do
  test -s "$file" && test "$(stat -c %s "$file")" -le 536870912 || exit 1
done
jq -cn --arg version "$version" --arg target "$target" --arg date "$(date -u +%FT%TZ)" \
  --arg binary "$(sha256sum "$prefix-hrrdarr" | cut -d' ' -f1)" \
  --arg web "$(sha256sum "$prefix-web.tar.gz" | cut -d' ' -f1)" \
  '{format:1,product:"hrrdarr",channel:"stable",target:$target,version:$version,release_date:$date,
    binary_sha256:$binary,web_sha256:$web,changes:{new:[("hrrdarr " + $version)],fixed:[]}}' > "$prefix-manifest.json"
openssl pkeyutl -sign -rawin -inkey <(printf '%s\n' "$RELEASE_SIGNING_KEY") \
  -in "$prefix-manifest.json" -out "$prefix-manifest.sig"
test "$(stat -c %s "$prefix-manifest.sig")" = 64
