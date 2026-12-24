#!/usr/bin/env bash
# Builds dist/Gentle Shell.app, dist/gentle-shell-gpui-<version>-macos-<arch>.zip
# (what the in-app updater downloads) and a .dmg of the same signed app with an
# Applications shortcut (what people download to install by dragging).
#
#   packaging/macos/bundle.sh <target-triple> <version>
#   packaging/macos/bundle.sh aarch64-apple-darwin 0.1.0
#
# Set GENTLE_BIN=<path> to bundle an already-built binary instead of running
# `cargo build --profile dist --target <target-triple>` (the shipping profile),
# and GENTLE_SERVER_BIN=<path> for the gentle-shell-server it carries (the
# server this machine's agents run in, so they outlive the app).
#
# Signs ad hoc unless MACOS_SIGN_IDENTITY names a "Developer ID Application"
# identity in the keychain. That build is also notarized, with an App Store
# Connect team API key: NOTARY_KEY_PATH (the .p8), NOTARY_KEY_ID and
# NOTARY_ISSUER_ID.
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <target-triple> <version>" >&2
  exit 2
fi
target="$1"
version="$2"
case "$target" in
  aarch64-apple-darwin) arch=aarch64 ;;
  x86_64-apple-darwin) arch=x86_64 ;;
  *) echo "unsupported macOS target: $target" >&2; exit 2 ;;
esac

identity="${MACOS_SIGN_IDENTITY:-}"
if [[ -n "$identity" ]]; then
  : "${NOTARY_KEY_PATH:?needed to notarize}" "${NOTARY_KEY_ID:?needed to notarize}" "${NOTARY_ISSUER_ID:?needed to notarize}"
fi

# Stapling fails when Apple rejected the file, so a rejected build stops here.
notarize() { # <file to upload> <file to staple>
  xcrun notarytool submit "$1" --wait --timeout 30m \
    --key "$NOTARY_KEY_PATH" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER_ID"
  xcrun stapler staple "$2"
}

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
min_macos=11.0

if [[ -n "${GENTLE_BIN:-}" ]]; then
  binary="$GENTLE_BIN"
else
  MACOSX_DEPLOYMENT_TARGET="$min_macos" \
    cargo build --profile dist --locked -p gentle-shell-gpui --target "$target"
  binary="target/$target/dist/gentle-shell-gpui"
fi
[[ -x "$binary" ]] || { echo "missing binary: $binary" >&2; exit 1; }
if [[ -n "${GENTLE_SERVER_BIN:-}" ]]; then
  server="$GENTLE_SERVER_BIN"
else
  MACOSX_DEPLOYMENT_TARGET="$min_macos" \
    cargo build --profile dist --locked -p gentle-shell-server --target "$target"
  server="target/$target/dist/gentle-shell-server"
fi
[[ -x "$server" ]] || { echo "missing server: $server" >&2; exit 1; }

app="dist/Gentle Shell.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/gentle-shell-gpui"
cp "$server" "$app/Contents/MacOS/gentle-shell-server"
cp packaging/icons/AppIcon.icns "$app/Contents/Resources/AppIcon.icns"
sed -e "s/@VERSION@/$version/g" -e "s/@MIN_MACOS@/$min_macos/g" \
  packaging/macos/Info.plist > "$app/Contents/Info.plist"
printf 'APPL????' > "$app/Contents/PkgInfo"
plutil -lint "$app/Contents/Info.plist" >/dev/null

# Stray xattrs (quarantine, Finder info) would break the signature seal.
xattr -cr "$app"
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
if [[ -n "$identity" ]]; then
  # Nested code first: the app's signature seals the server's.
  for code in "$app/Contents/MacOS/gentle-shell-server" "$app"; do
    codesign --force --options runtime --timestamp \
      --entitlements packaging/macos/entitlements.plist --sign "$identity" "$code"
  done
  codesign --verify --deep --strict "$app"
  # Stapled before the zip and the DMG are made, so both carry the ticket.
  ditto -c -k --norsrc --noextattr --noacl --keepParent "$app" "$stage/notarize.zip"
  notarize "$stage/notarize.zip" "$app"
  rm "$stage/notarize.zip"
else
  codesign --force --deep --sign - "$app"
fi

zip="dist/gentle-shell-gpui-$version-macos-$arch.zip"
rm -f "$zip"
# No AppleDouble `._*` entries: non-Apple unzippers (incl. the in-app
# updater) would write them into the bundle and invalidate the seal.
ditto -c -k --norsrc --noextattr --noacl --keepParent "$app" "$zip"

dmg="dist/gentle-shell-gpui-$version-macos-$arch.dmg"
ditto --norsrc --noextattr --noacl "$app" "$stage/Gentle Shell.app"
ln -s /Applications "$stage/Applications"
rm -f "$dmg"
hdiutil create -quiet -volname "Gentle Shell" -srcfolder "$stage" -ov -format UDZO "$dmg"
if [[ -n "$identity" ]]; then
  codesign --timestamp --sign "$identity" "$dmg"
  notarize "$dmg" "$dmg"
fi

echo "$app"
echo "$zip"
echo "$dmg"
