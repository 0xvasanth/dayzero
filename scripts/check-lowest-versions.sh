#!/bin/sh
# Builds dayzero in a small app that has the oldest versions of our dependencies that Cargo.toml
# allows. An app that is older than dayzero has such versions in its Cargo.lock, and Cargo leaves
# them there as long as nothing asks for newer ones.
#
#   scripts/check-lowest-versions.sh                       everything
#   scripts/check-lowest-versions.sh none axum redis,s3    only these
#
# If this fails, raise the version in Cargo.toml to the lowest one that works. This only compiles: an
# old version that compiles but behaves differently shows up in the tests alone. Needs `jq`.
set -eu
cd "$(dirname "$0")/.."

# With no feature and with each one alone, which leaves out what an ORM does on its database.
together="seaorm,postgres toasty,postgres"

# A folder of its own, so that this neither empties nor fills the usual one.
target=${CARGO_TARGET_DIR:-target/lowest}
mkdir -p "$target"
CARGO_TARGET_DIR=$(cd "$target" && pwd)
export CARGO_TARGET_DIR

package=$(cargo metadata --locked --no-deps --format-version 1 |
    jq '.packages[] | select(.name == "dayzero")')
features=$(echo "$package" | jq -r '.features | keys[] | select(. != "full")')
# Lines such as "tokio 1.39.1".
oldest=$(echo "$package" | jq -r '.dependencies[] | select(.kind == null)
    | .name + " " + (.req | ltrimstr("^") | split(".") + ["0", "0"] | .[:3] | join("."))')
dayzero=$PWD

app=$(mktemp -d)
trap 'rm -rf "$app"' EXIT
mkdir "$app/src"
echo "fn main() {}" >"$app/src/main.rs"
cd "$app"

# Writes into the file `used` what dayzero uses in the app, in lines as above.
look() {
    cargo tree --package dayzero --edges normal --depth 1 --prefix none >tree
    sed -n '2,$s/^\([^ ]*\) v\([^ +]*\).*/\1 \2/p' tree | sort -u >used
}

failed=""
for choice in ${*:-none $features $together}; do
    cat >Cargo.toml <<END
[package]
name = "older-app"
edition = "2024"

[dependencies]
dayzero = { path = "$dayzero", features = [$(echo "${choice#none}" | sed 's/[^,]\{1,\}/"&"/g')] }
END
    # Starts from the versions that we test with, so that a new release of another crate cannot make
    # this fail.
    cp "$dayzero/Cargo.lock" .

    # Twice, because a crate that asks for a newer version at first may itself be older by then.
    for _ in 1 2; do
        look
        echo "$oldest" | while read -r name version; do
            now=$(sed -n "s/^$name //p" used)
            [ -n "$now" ] || continue
            for _ in 1 2 3 4 5 6 7 8 9; do
                [ "$now" != "$version" ] || break
                cargo update --quiet --package "$name@$now" --precise "$version" 2>error && break
                grep -q "failed to select a version" error || { cat error >&2 && exit 1; }
                # Another crate needs a newer one. Take the oldest that it names, for the crate or for
                # a part with the same version, such as `serde_core` of `serde`.
                needed=$(sed -n -e "s/.*the requirement \`$name = \"^\([0-9.]*\)\".*/\1.0.0/p" \
                    -e "/version for \`$name[_-]/,\$s/.*the requirements \`^\([0-9.]*\)\`.*/\1.0.0/p" error |
                    cut -d . -f 1-3 | head -n 1)
                [ -n "$needed" ] && [ "$needed" != "$version" ] || break
                version=$needed
            done
        done
    done

    look
    # Names what stays newer, because other crates of the app need it.
    echo "$oldest" | awk -v choice="$choice" '
        NR == FNR { oldest[$1] = $2; next }
        $2 == oldest[$1] { count++; next }
        { newer = newer (newer ? ", " : " ") $1 " " $2 }
        END { print "== " choice ": " count " at the oldest, newer:" (newer ? newer : " none") }
    ' - used
    cargo check --quiet || failed="$failed $choice"
done

if [ -n "$failed" ]; then
    echo "failed:$failed" >&2
    exit 1
fi
