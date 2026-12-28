#!/usr/bin/env bash
# CI/development artifact. Ad-hoc signing is not Developer ID signing or notarization.
set -euo pipefail
cd "$(dirname "$0")/.."
binary=${1:-target/aarch64-apple-darwin/release/rsrewind}
version=$(sed -n 's/^version = "\([0-9][0-9.]*\)".*/\1/p' Cargo.toml | head -1)
[ -n "$version" ]
arch=$(lipo -archs "$binary")
case "$arch" in
  arm64|x86_64) ;;
  *) echo "expected a single macOS architecture, found: $arch" >&2; exit 1 ;;
esac
[ -s THIRD-PARTY-NOTICES.html ]
app=dist/rsRewind.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/rsrewind"
chmod 755 "$app/Contents/MacOS/rsrewind"
sed "s/RSREWIND_VERSION/$version/g" installer/macos/Info.plist > "$app/Contents/Info.plist"
cp LICENSE THIRD-PARTY-NOTICES.html assets/icon/rsrewind.icns "$app/Contents/Resources/"
cp docs/macos.md "$app/Contents/Resources/README.md"
printf '%s\n' 'rsRewind local-replay-v1' > "$app/Contents/Resources/replay-v1.marker"
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app/Contents/MacOS/rsrewind"
codesign --force --sign - "$app"
codesign --verify --strict --verbose=2 "$app"
# Confirm the packaged executable starts without Xcode or toolchain dylibs.
"$app/Contents/MacOS/rsrewind" --version
otool -L "$app/Contents/MacOS/rsrewind" > dist/macos-linked-libraries.txt
if grep -E '/Applications/Xcode|/Library/Developer|/opt/homebrew|/usr/local/(Cellar|opt|lib)|/Users/runner' dist/macos-linked-libraries.txt; then
  echo 'non-system runtime dependency in packaged binary' >&2
  exit 1
fi
archive="rsRewind-$version-macos-$arch.zip"
ditto -c -k --sequesterRsrc --keepParent "$app" "dist/$archive"
(cd dist && shasum -a 256 "$archive" > "$archive.sha256")
