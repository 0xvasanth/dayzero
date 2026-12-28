#!/bin/sh
# Prints `true` if crates.io has this version of dayzero, or of another crate of this repository, and
# `false` if not. A yanked one counts, because its number cannot be used again.
#
#   scripts/is-published.sh 0.0.2
#   scripts/is-published.sh 0.0.2 dayzero-macros
#
# Needs `curl` and `jq`.
set -eu
index=$(mktemp)
trap 'rm -f "$index"' EXIT
status=$(curl -sS --retry 3 -o "$index" -w '%{http_code}' \
    "https://index.crates.io/da/yz/${2:-dayzero}")
case $status in
200) jq -s --arg version "$1" 'any(.vers == $version)' "$index" ;;
# No version of it was ever published.
404) echo false ;;
*) echo "crates.io answered $status" >&2 && exit 1 ;;
esac
