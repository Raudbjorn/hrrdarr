#!/usr/bin/env bash
# inventory.sh <source_dir> <out_dir>
# Per-package repomix token counts (full and --compress) -> <out_dir>/token-counts.tsv; packs in <out_dir>/packs/.
set -uo pipefail

[ -d "${1:?source_dir}" ] || { echo "inventory: no such directory: $1" >&2; exit 1; }
src=$(cd "$1" && pwd -P)
out=${2:?out_dir}
mkdir -p "$out/packs"
packs=$(cd "$out/packs" && pwd -P)
tsv="$out/token-counts.tsv"
# translation catalogs and static assets are data, not behavior
ignore='**/locales/**,**/public/**,**/*.po,**/pnpm-lock.yaml'

strip_ansi() { sed -E 's/\x1b\[[0-9;?]*[A-Za-z]//g'; }
field() { sed -n "s/.*$1: *\([0-9,]*\) $2.*/\1/p" | tail -1 | tr -d ,; }

# pack <pkg> <outfile> [repomix flags...] -> prints "<files> <tokens>"; fails if repomix fails or output is unparseable
pack() {
  local pkg=$1 file=$2 log files tokens
  shift 2
  # --no-gitignore: the snapshot sits in a repo that ignores it (source/), and git archive already dropped untracked files
  log=$(repomix "$src" --no-gitignore --include "$pkg/**" --ignore "$ignore" --style markdown --no-file-summary "$@" -o "$file" 2>&1 | strip_ansi) || return 1
  files=$(printf '%s\n' "$log" | field "Total Files" files)
  tokens=$(printf '%s\n' "$log" | field "Total Tokens" tokens)
  [ -n "$files" ] && [ -n "$tokens" ] || return 1
  echo "$files $tokens"
}

printf 'package\tfiles\ttokens_full\ttokens_compressed\n' > "$tsv"
fail=0
for dir in "$src"/apps/* "$src"/packages/*; do
  [ -d "$dir" ] || continue
  pkg=${dir#"$src"/}
  name=${pkg//\//__}
  if full=$(pack "$pkg" "$packs/$name.full.md") && comp=$(pack "$pkg" "$packs/$name.compressed.md" --compress); then
    printf '%s\t%s\t%s\t%s\n' "$pkg" "${full% *}" "${full#* }" "${comp#* }" >> "$tsv"
  else
    printf '%s\tERR\tERR\tERR\n' "$pkg" >> "$tsv"
    fail=1
  fi
done
if [ "$(wc -l < "$tsv")" -le 1 ]; then
  echo "inventory: no packages found under $src/apps or $src/packages" >&2
  fail=1
fi
exit "$fail"
