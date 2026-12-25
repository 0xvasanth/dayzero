#!/bin/sh
# Prints `true` if crates.io has this version of dayzero, and `false` if not. A yanked one counts,
# because its number cannot be used again.
#
#   scripts/is-published.sh 0.0.2
#
# Needs `curl` and `jq`.
set -eu
index=$(curl -sSf --retry 3 https://index.crates.io/da/yz/dayzero)
echo "$index" | jq -s --arg version "$1" 'any(.vers == $version)'
