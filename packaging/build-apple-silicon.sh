#!/bin/bash
# Build the local PSP and GameCube/Wii ports without changing release pins for CI.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $(uname -m) == arm64 && $(uname) == Darwin ]] || { echo "Run natively on Apple Silicon" >&2; exit 1; }
gcx="$(cd ../AES_GCX && pwd)"
psp="$(cd ../AES_PSP && pwd)"
[[ -f "$psp/src/movie/videotoolbox.rs" ]] || { echo "Missing sibling AES_PSP Mac port" >&2; exit 1; }
out=${1:-dist}
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
export WGPU_BACKEND=metal
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp Cargo.toml Cargo.lock build.rs "$stage"
for entry in src assets shaders protocols vendor; do ln -s "$PWD/$entry" "$stage/$entry"; done
printf '\n[patch."https://github.com/aruantec/AES_PSP"]\naruanpsp = { path = "%s" }\n' "$psp" >> "$stage/Cargo.toml"
printf '\n[patch."https://github.com/aruantec/AES_GCX"]\naruangcx = { path = "%s" }\n' "$gcx" >> "$stage/Cargo.toml"
cargo fetch --locked --target aarch64-apple-darwin
packaging/metal-naga.sh "$stage/naga"
printf '\n[patch.crates-io]\nnaga = { path = "naga" }\n' >> "$stage/Cargo.toml"
# Only replace source identities for the local patches. Keep all other
# versions and checksums locked, including the cc build dependency.
sed -i '' '
/^name = "naga"$/,/^]$/ {
    /^source = /d
    /^checksum = /d
}
/^name = "aruangcx"$/,/^]$/ {
    /^source = /d
}
/^name = "aruanpsp"$/,/^]$/ {
    /^source = /d
    /^ "bytemuck",$/a\
 "cc",
}
' "$stage/Cargo.lock"
args=(--manifest-path "$stage/Cargo.toml" --locked --offline --release)
cargo test "${args[@]}" -- --test-threads=4
cargo test "${args[@]}" ps2_display_upload_keeps_presented_frames_alive -- --ignored
cargo build "${args[@]}"
packaging/macos.sh "$out"
