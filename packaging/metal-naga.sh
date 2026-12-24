#!/bin/bash
# Apply only to a private copy. Naga 30 emits 32-bit fallback literals for
# 64-bit div/rem. Metal cannot resolve select(ulong, uint, bool) on Apple GPUs.
set -euo pipefail
out=$1
src=$(cargo metadata --offline --locked --format-version 1 --filter-platform aarch64-apple-darwin |
    python3 -c 'import json,sys; print(next(p["manifest_path"] for p in json.load(sys.stdin)["packages"] if p["name"]=="naga" and p["version"] in ("30.0.1","30.0.2")))')
mkdir "$out"
cp -R "$(dirname "$src")/." "$out/"
file="$out/src/back/msl/writer.rs"
[[ $(grep -c 'let (lp, rp) = if scalar.width < 4 {' "$file") == 2 ]]
sed -i '' 's/let (lp, rp) = if scalar.width < 4 {/let (lp, rp) = if scalar.width != 4 {/' "$file"
