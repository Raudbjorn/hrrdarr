#!/usr/bin/env bash
# snapshot.sh <name> <repo> <rev> <dest> <pins.json>
# Export <repo>@<rev> to <dest> with git archive (no .git, no working-tree state) and record the pin.
set -euo pipefail

name=${1:?name} repo=${2:?repo} rev=${3:?rev} dest=${4:?dest} pins=${5:?pins.json}

if [ -f "$pins" ] && ! jq -e 'type == "object"' "$pins" >/dev/null 2>&1; then
  echo "snapshot: $pins is not valid JSON (an object is required); fix or remove it first" >&2
  exit 1
fi
if [ -n "$(ls -A "$dest" 2>/dev/null)" ]; then
  echo "snapshot: refusing to overwrite non-empty $dest" >&2
  exit 1
fi
sha=$(git -C "$repo" rev-parse --verify --quiet "${rev}^{commit}") || {
  echo "snapshot: unknown revision '$rev' in $repo" >&2
  exit 1
}
# local state is recorded, never exported or read
dirty=$(git -C "$repo" status --porcelain | jq -R . | jq -s .)

mkdir -p "$dest"
git -C "$repo" archive --format=tar "$sha" | tar -x -C "$dest"

want=$(git -C "$repo" ls-tree -r --name-only "$sha" | wc -l)
got=$(find "$dest" \( -type f -o -type l \) | wc -l)
if [ "$want" != "$got" ]; then
  echo "snapshot: file count mismatch (tree $want, exported $got); check export-ignore, then remove $dest" >&2
  exit 1
fi

[ -f "$pins" ] || echo '{}' > "$pins"
entry=$(jq -n --arg repo "$(cd "$repo" && pwd -P)" --arg sha "$sha" --argjson dirty "$dirty" \
  --arg at "$(date -u +%Y-%m-%dT%H:%M:%SZ)" '{repo: $repo, sha: $sha, dirty: $dirty, archived_at: $at}')
tmp=$(mktemp)
if ! jq --arg n "$name" --argjson e "$entry" '.[$n] = $e' "$pins" > "$tmp"; then
  rm -f "$tmp"
  echo "snapshot: could not record the pin in $pins" >&2
  exit 1
fi
mv "$tmp" "$pins"
echo "snapshot: $name = $sha -> $dest ($got files)"
