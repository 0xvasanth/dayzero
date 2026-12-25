#!/bin/sh
# Lints the crate and its tests with no feature, with each feature alone, and with those that
# meet in one app. The features come from Cargo.toml, so a new one is never left out.
#
#   scripts/check-features.sh                      everything
#   scripts/check-features.sh none redis s3,gcs    only these
#
# Needs `jq`.
set -eu
cd "$(dirname "$0")/.."

# Features that meet in code: both ORMs on their database, both web frameworks, and the
# providers of one capability.
together="seaorm,postgres toasty,postgres seaorm,toasty,postgres axum,actix
    redis,sqs s3,gcs aws-kms,gcp-kms cloudfront,gcp-cdn full"

# A folder of its own, so that this neither empties nor fills the usual one.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/features}"

package=$(cargo metadata --locked --no-deps --format-version 1 |
    jq '.packages[] | select(.name == "dayzero")')
features=$(echo "$package" | jq -r '.features | keys[] | select(. != "full")')

failed=""
if [ $# -eq 0 ]; then
    echo "== nothing optional is on by default"
    optional=$(echo "$package" | jq -r '.dependencies[] | select(.optional) | .name')
    direct=$(cargo tree --locked --edges normal --depth 1 --prefix none | cut -d ' ' -f 1)
    for crate in $optional; do
        if echo "$direct" | grep -qx "$crate"; then
            echo "$crate is optional, but comes in without a feature" >&2
            failed="$failed default"
        fi
    done
    echo "== the examples in the docs need no feature that they do not name"
    cargo test --locked --quiet --no-default-features --doc || failed="$failed docs"
fi

for choice in ${*:-none $features $together}; do
    echo "== $choice"
    # First as an app gets it: what the tests bring along can hide that something is missing.
    for targets in --lib --all-targets; do
        cargo clippy --locked --quiet --no-default-features --features "${choice#none}" \
            "$targets" -- -D warnings || failed="$failed $choice($targets)"
    done
done

if [ -n "$failed" ]; then
    echo "failed:$failed" >&2
    exit 1
fi
