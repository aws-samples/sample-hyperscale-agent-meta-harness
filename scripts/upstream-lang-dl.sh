#!/usr/bin/env bash
# upstream-lang-dl.sh <lang.lock> <download cache dir>: put the github.com rows of lang.lock for this machine into the language tools download cache from the
# upstream copy that HAMH_UPSTREAM_CACHE names (issue 1453). Rows: five fields (<tool> <version> <arch> <sha256> <url>), no comment, arch `uname -m` or any,
# url starting https://github.com/. Each row's copy must hold the row's SHA-256: it is placed through a staging file beside the destination
# (<name>.part.XXXXXX) whose SHA-256 is checked again before chmod 0644 and mv -f; a destination that already holds the row's SHA-256 is left as it is. Exit
# 2: missing arguments, HAMH_UPSTREAM_CACHE unset or not an absolute path to a directory, or a lock file that is not there (a usage line on stderr).
set -uo pipefail
usage="usage: upstream-lang-dl.sh <lang.lock> <download cache dir>   (HAMH_UPSTREAM_CACHE: an absolute path to the upstream copy folder)"
if [ "$#" -ne 2 ]; then
  echo "$usage" >&2
  exit 2
fi
lock="$1" cache="$2" copies="${HAMH_UPSTREAM_CACHE:-}"
case "$copies" in
  /*) ;;
  *)
    echo "upstream-lang-dl.sh: HAMH_UPSTREAM_CACHE must be an absolute path to a directory, got '$copies'" >&2
    echo "$usage" >&2
    exit 2
    ;;
esac
if [ ! -d "$copies" ]; then
  echo "upstream-lang-dl.sh: HAMH_UPSTREAM_CACHE names no directory: $copies" >&2
  echo "$usage" >&2
  exit 2
fi
if [ ! -f "$lock" ]; then
  echo "upstream-lang-dl.sh: no lock file $lock" >&2
  echo "$usage" >&2
  exit 2
fi
arch=$(uname -m)
fill=scripts/fleet/fill-upstream-cache.sh
rows=0 failed=0
sha_of() { # <file>: its SHA-256, or nothing when it cannot be read
  local out
  out=$(sha256sum "$1" 2>/dev/null) || return 0
  printf '%s' "${out%% *}"
}
mkdir -p "$cache" || { echo "UPSTREAM-LANG-DL FAIL cannot create $cache"; echo "UPSTREAM-LANG-DL FAIL failed=1 rows=0"; exit 1; }
while read -r tool version sha url; do
  rows=$((rows + 1))
  name=${url##*/}
  copy="$copies/assets/$sha/$name"
  dest="$cache/$name"
  if [ ! -f "$copy" ]; then
    failed=$((failed + 1))
    echo "UPSTREAM-LANG-DL FAIL no upstream copy $copy for $tool $version; fill it with $fill"
    continue
  fi
  got=$(sha_of "$copy")
  if [ "$got" != "$sha" ]; then
    failed=$((failed + 1))
    echo "UPSTREAM-LANG-DL FAIL the upstream copy $copy has the SHA-256 ${got:-unreadable}, lang.lock pins $sha for $tool $version"
    continue
  fi
  if [ -f "$dest" ] && [ "$(sha_of "$dest")" = "$sha" ]; then
    continue
  fi
  part=$(mktemp "$dest.part.XXXXXX") || { failed=$((failed + 1)); echo "UPSTREAM-LANG-DL FAIL cannot create a staging file beside $dest for $tool $version"; continue; }
  if cp -- "$copy" "$part" && [ "$(sha_of "$part")" = "$sha" ] && chmod 0644 "$part" && mv -f -- "$part" "$dest"; then
    continue
  fi
  failed=$((failed + 1))
  [ ! -e "$part" ] || rm -f -- "$part"
  echo "UPSTREAM-LANG-DL FAIL the staged copy of $copy for $tool $version did not keep the SHA-256 $sha; nothing was placed"
done < <(awk -v a="$arch" '!/^[[:space:]]*(#|$)/ && NF == 5 && ($3 == a || $3 == "any") && index($5, "https://github.com/") == 1 { print $1, $2, $4, $5 }' "$lock")
if [ "$failed" -ne 0 ]; then
  echo "UPSTREAM-LANG-DL FAIL failed=$failed rows=$rows"
  exit 1
fi
echo "UPSTREAM-LANG-DL PASS rows=$rows"
