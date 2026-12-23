#!/bin/bash
# Make this app's own installer for a Mac: <App>-<version>-mac.dmg, to open and drag into Applications. The same file is
# in each app's repo; app.conf has the app's name. Run it on a Mac. It publishes nothing.
# Beside it, for the Mac's AI Suite (SUITE-FORMAT.md, section 4): <App>-<commit>-mac-<arch>.zip with the same app, and a
# .json of that name with the zip's entry for suite-mac.json.
#   bash adzim/installer/build-mac.sh [--skip-build] [--universal]
# --skip-build uses the last build. --universal makes one for Apple silicon and Intel (compiles everything twice);
# without it: Apple silicon only.
#
# Signing, from the environment only (never write these in a file of the repo):
#   MACOS_SIGN_IDENTITY   "Developer ID Application: Name (TEAMID)". Without it: ad hoc, and the first start on another
#                         Mac has to be allowed by hand (README.md).
#   MACOS_NOTARY_PROFILE  the name of a notarytool keychain profile. With it, and an identity, Apple notarises the app
#                         and the disk image. README.md says how to make one.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"; ROOT="$(cd "$HERE/../.." && pwd)"
SKIP=""; ARCH=arm64
while [ $# -gt 0 ]; do
  case "$1" in
    --skip-build) SKIP=--skip-build ;;
    --universal) ARCH=universal ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac; shift
done
[ "$(uname -s)" = Darwin ] || { echo "build-mac.sh runs on a Mac" >&2; exit 1; }
for t in hdiutil codesign ditto plutil lipo python3 cargo zsh; do
  command -v "$t" >/dev/null || [ -x "$HOME/.cargo/bin/$t" ] || { echo "$t is missing (README.md, Before you start)" >&2; exit 1; }
done
# shellcheck source=mac-common.sh
. "$HERE/mac-common.sh"
IDENTITY="${MACOS_SIGN_IDENTITY:--}"; PROFILE="${MACOS_NOTARY_PROFILE:-}"
[ -z "$PROFILE" ] || [ "$IDENTITY" != - ] || { echo "MACOS_NOTARY_PROFILE needs MACOS_SIGN_IDENTITY too" >&2; exit 1; }

NAME="$(sed -n 's/^NAME=//p' "$HERE/app.conf" | tr -d '\r')"
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
OUT="$ROOT/dist/installer"; WORK="$ROOT/target/mac-installer"; STAGE="$WORK/$NAME"
SUFFIX=mac; [ "$ARCH" = arm64 ] || SUFFIX="mac-$ARCH"
DMG="$OUT/$NAME-$VERSION-$SUFFIX.dmg"
rm -rf "$WORK"; mkdir -p "$STAGE" "$OUT"

# the app, made and signed by make_app.sh as for this Mac, but not installed here
zsh "$ROOT/adzim/make_app.sh" $SKIP --arch "$ARCH" --stage "$STAGE"
APP="$STAGE/$NAME.app"
mac_check_private "$APP"
codesign --verify --strict --verbose=2 "$APP"
lipo -archs "$APP/Contents/MacOS/"*-engine

notarise() {   # $1: a .zip or .dmg
  echo "==> notarising ${1##*/} (some minutes)"
  xcrun notarytool submit "$1" --keychain-profile "$PROFILE" --wait --timeout 1h | tee "$WORK/notary.txt"
  # notarytool ends well even when Apple says no
  grep -q 'status: Accepted' "$WORK/notary.txt" || {
    echo "Apple did not accept it. Why: xcrun notarytool log <the id above> --keychain-profile $PROFILE" >&2; exit 1; }
}
if [ -n "$PROFILE" ]; then
  ditto -c -k --keepParent "$APP" "$WORK/$NAME.zip"
  notarise "$WORK/$NAME.zip"
  xcrun stapler staple "$APP"
fi

# AI Suite's package: the app as it is now, signed (and notarised). Unpacked again to see that the signature survives
COMMIT="$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["commit"])' "$APP/Contents/Resources/adzim/build.json")"
PACKAGE="$OUT/$NAME-$(printf %.8s "$COMMIT")-mac-$ARCH"
echo "==> $PACKAGE.zip"
rm -f "$PACKAGE.zip" "$PACKAGE.json"
ditto -c -k --keepParent "$APP" "$PACKAGE.zip"
mkdir -p "$WORK/unzipped"
ditto -x -k "$PACKAGE.zip" "$WORK/unzipped"
codesign --verify --strict "$WORK/unzipped/$NAME.app"
python3 - "$APP" "$PACKAGE.zip" "$ARCH" "$NAME" > "$PACKAGE.json.part" <<'PY'
import hashlib, json, os, re, sys
app, package, arch, name = sys.argv[1:]
b = json.load(open(os.path.join(app, "Contents/Resources/adzim/build.json"), encoding="utf-8"))
if b.get("app_name") != name or not re.fullmatch("[0-9a-f]{40}", b.get("commit", "")) or not re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ", b.get("built", "")):
    sys.exit("build.json is not right: %s" % b)
files = [os.path.join(d, f) for d, _, fs in os.walk(app) for f in fs]
sha = hashlib.sha256()
with open(package, "rb") as f:
    for part in iter(lambda: f.read(1 << 20), b""): sha.update(part)
print(json.dumps({"name": name, "version": b.get("pai_version") or b["version"], "commit": b["commit"], "built": b["built"],
    "file": os.path.basename(package), "size": os.path.getsize(package), "unpacked": sum(os.lstat(f).st_size for f in files),
    "sha256": sha.hexdigest(), "arch": arch}, indent=2))
PY
mv "$PACKAGE.json.part" "$PACKAGE.json"

ln -s /Applications "$STAGE/Applications"
if [ "$IDENTITY" = - ]; then cat > "$STAGE/Open it the first time.txt" <<TXT
1. Drag $NAME into Applications.
2. Open it. macOS says it cannot check the app: click Done (not Move to Trash).
3. Open System Settings, Privacy & Security, scroll down and click Open Anyway beside $NAME.
   (macOS 14 and older: right-click $NAME, choose Open, then Open again.)
The Agent needs Python 3. If your Mac has none: open Terminal and type  xcode-select --install
TXT
fi
echo "==> $DMG"
rm -f "$DMG"
hdiutil create -volname "$NAME" -srcfolder "$STAGE" -fs HFS+ -format UDZO -ov "$DMG"
if [ "$IDENTITY" != - ]; then codesign --force --sign "$IDENTITY" --timestamp "$DMG"; fi
if [ -n "$PROFILE" ]; then notarise "$DMG"; xcrun stapler staple "$DMG"; fi
hdiutil verify "$DMG"

# what a user gets: the signature must have survived the disk image
MNT="$WORK/mnt"; mkdir -p "$MNT"
hdiutil attach "$DMG" -readonly -nobrowse -mountpoint "$MNT"
OK=1; codesign --verify --strict "$MNT/$NAME.app" || OK=0
hdiutil detach "$MNT"
[ "$OK" = 1 ] || { echo "The app in the disk image is not signed right" >&2; exit 1; }
rm -rf "$WORK"
echo "Done: $DMG"
echo "Done: $PACKAGE.zip (and .json), for AI Suite"
