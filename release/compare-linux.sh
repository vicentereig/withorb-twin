#!/bin/sh
# From the project root, compare completed native traces with a fresh Linux run.
# Use the already-cached Dockerfile image and only public crates from Cargo.lock.
set -eu
baseline=${1:?expected a native trace directory}
test -f "$baseline/manifest.json" || { echo "missing native manifest" >&2; exit 1; }
if [ "$#" -eq 1 ]; then
    linux=$(mktemp -d)
else
    test "$#" -eq 2
    linux=${2:?expected a new Linux output directory}
    mkdir -m 700 "$linux"
fi
printf 'Linux trace directory %s\n' "$linux" >&2
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0
image=rust@sha256:d7482085ff5b415f84dba5647ae71606650bdef00db7aeb69f4b3d170c3e4082
case "$(uname -m)" in
  arm64|aarch64) target=aarch64-unknown-linux-gnu ;;
  x86_64) target=x86_64-unknown-linux-gnu ;;
  *) exit 2 ;;
esac
cache=${CARGO_HOME:-"$HOME/.cargo"}/registry
index=index.crates.io-1949cf8c6b5b557f
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
cargo tree --frozen --target "$target" --prefix none --format '{p}' > "$scratch/tree"
awk '$1!="orb-twin" {print $1,substr($2,2)}' "$scratch/tree" | sort -u > "$scratch/packages"
# Include index entries for resolution, even for inactive target dependencies.
awk -F '"' '/^name = / && $2!="orb-twin" {
    n=$2
    if(length(n)<=2) print length(n) "/" n
    else if(length(n)==3) print "3/" substr(n,1,1) "/" n
    else print substr(n,1,2) "/" substr(n,3,2) "/" n
}' Cargo.lock | sort -u > "$scratch/entries"
mkdir -p "$scratch/registry/cache/$index" "$scratch/registry/index/$index/.cache"
cp "$cache/index/$index/config.json" "$scratch/registry/index/$index/"
while read -r entry; do
    mkdir -p "$scratch/registry/index/$index/.cache/${entry%/*}"
    cp "$cache/index/$index/.cache/$entry" "$scratch/registry/index/$index/.cache/$entry"
done < "$scratch/entries"
while read -r name version; do
    cp "$cache/cache/$index/$name-$version.crate" "$scratch/registry/cache/$index/"
done < "$scratch/packages"
# A clean Cargo home may resolve optional lockfile dependencies that do
# not appear in the active target tree. Include cached locked versions only.
awk -F '"' '/^name = / {name=$2} /^version = "/ {version=$2}
    /^source = "registry\+/ {print name "-" version ".crate"}' Cargo.lock > "$scratch/locked"
while read -r archive; do
    if test -f "$cache/cache/$index/$archive" && ! test -f "$scratch/registry/cache/$index/$archive"; then
        cp "$cache/cache/$index/$archive" "$scratch/registry/cache/$index/"
    fi
done < "$scratch/locked"
# The fresh process never sees the baseline. Only the trace archive goes to stdout.
COPYFILE_DISABLE=1 tar -cf "$scratch/inputs.tar" Cargo.toml Cargo.lock rust-toolchain.toml build.rs src fixtures sources spec planning/coverage.tsv release/claims.tsv \
    tests/common tests/webhooks/receiver.rs tests/mcp/server.rs tests/release.rs tests/release tests/vcr \
    -C "$scratch" registry
docker --host unix:///var/run/docker.sock run -i --rm --pull=never --network=none --workdir /build \
    -e CARGO_HOME=/build -e CARGO_PROFILE_TEST_DEBUG=0 -e CARGO_INCREMENTAL=0 \
    -e ORB_RELEASE_OUTPUT=/build/linux "$image" \
    sh -ec '
        tar -xf -
        mkdir linux
        cargo test --frozen -j 1 --test release -- --test-threads=1 >&2
        test -f linux/manifest.json
        tar -C linux -cf - .
    ' < "$scratch/inputs.tar" > "$scratch/traces.tar"
tar -xf "$scratch/traces.tar" -C "$linux"
# Retain both runs even when comparison fails. Full coverage is a separate gate.
ORB_RELEASE_REPORT="$linux" ORB_RELEASE_BASELINE="$baseline" ORB_RELEASE_REQUIRE_CROSS=1 \
    cargo test --frozen -j 1 --test release audit::report_unverified_interfaces -- --exact --nocapture
