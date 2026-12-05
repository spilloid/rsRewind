#!/usr/bin/env bash
# Wraps dist/rsRewind.app (made by package-macos.sh) in a disk image. Ad-hoc signed, not notarized.
# Usage: scripts/package-macos-dmg.sh <version>
set -euo pipefail
cd "$(dirname "$0")/.."
version=${1:?version}
[ -d dist/rsRewind.app ]
arch=$(lipo -archs dist/rsRewind.app/Contents/MacOS/rsrewind)
case "$arch" in
  arm64|x86_64) ;;
  *) echo "expected a single macOS architecture, found: $arch" >&2; exit 1 ;;
esac
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp -R dist/rsRewind.app "$stage/"
ln -s /Applications "$stage/Applications"
dmg="dist/rsrewind-v$version-macos-$arch.dmg"
hdiutil create -volname "rsRewind $version" -srcfolder "$stage" -ov -format UDZO "$dmg"
hdiutil verify "$dmg"
