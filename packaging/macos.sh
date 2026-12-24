#!/bin/bash
# Run from the repository root. Supply an empty destination or a new build folder.
set -euo pipefail
out=${1:-dist}
bin=${CARGO_TARGET_DIR:-target}/release/AES-Oxide
app="$out/AES Oxide.app"
version=$(awk -F '"' '/^version = /{print $2; exit}' Cargo.toml)
[[ $(lipo -archs "$bin") == arm64 ]] || { echo "Expected a native arm64 release" >&2; exit 1; }
[[ ! -e "$app" ]] || { echo "$app already exists" >&2; exit 1; }
mkdir -p "$out"
tmp=$(mktemp -d "$out/.aes.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
contents="$tmp/AES Oxide.app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources" "$tmp/AES.iconset"
install -m 755 "$bin" "$contents/MacOS/AES-Oxide"
cp LICENSE THIRD_PARTY_NOTICES.md "$contents/Resources/"
for size in 16 32 128 256 512; do
    for scale in 1 2; do
        suffix=""
        if [[ $scale == 2 ]]; then suffix=@2x; fi
        px=$((size*scale))
        sips -z "$px" "$px" assets/AES.png --out "$tmp/AES.iconset/icon_${size}x${size}${suffix}.png" >/dev/null
    done
done
iconutil -c icns "$tmp/AES.iconset" -o "$contents/Resources/AES.icns"
cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>AES Oxide</string>
<key>CFBundleIdentifier</key><string>com.aruantec.AES-Oxide</string>
<key>CFBundleExecutable</key><string>AES-Oxide</string>
<key>CFBundleIconFile</key><string>AES.icns</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>NSHighResolutionCapable</key><true/>
<key>LSApplicationCategoryType</key><string>public.app-category.entertainment</string>
<key>NSBluetoothAlwaysUsageDescription</key><string>AES Oxide uses Bluetooth to communicate with connected game controllers.</string>
</dict></plist>
PLIST
plutil -lint "$contents/Info.plist"
codesign --force --sign - "$tmp/AES Oxide.app"
codesign --verify --strict "$tmp/AES Oxide.app"
mv "$tmp/AES Oxide.app" "$app"
