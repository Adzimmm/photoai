#!/bin/zsh
# Build PhotoAI.app (PhotoCraft, the AdzimKraf fork) and install it, so it shows in Spotlight and Launchpad.
#   adzim/make_app.sh [--skip-build] [--dest /Applications]
# Signed ad hoc: for this Mac only. Low parallelism, for an 8 GB Mac.
set -e
ROOT=${0:A:h:h}
SKIP=0; DEST=/Applications
while (( $# )); do
  case $1 in --skip-build) SKIP=1;; --dest) DEST=$2; shift;; *) echo "unknown argument: $1"; exit 2;; esac; shift
done
cd "$ROOT"
(( SKIP )) || CARGO_BUILD_JOBS=2 cargo build --release -p photocraft -p photocraft-cli --features heif
VERSION=$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -1)
SHA=$(git rev-parse HEAD)
WORK=$ROOT/target/fotokraf-app; APP=$WORK/PhotoAI.app
rm -rf "$WORK"; mkdir -p $APP/Contents/{MacOS,Resources/adzim}

# the launcher (opens the control channel for Adzim) is the bundle's executable; it execs the engine
cp target/release/photocraft $APP/Contents/MacOS/fotokraf-engine
cp adzim/app-launcher.zsh $APP/Contents/MacOS/PhotoAI
chmod 755 $APP/Contents/MacOS/PhotoAI
cp ../adzim-agent/brain/{kraf_otak.py,agent_jobs.py,agent_login.py,agent_pictures.py} adzim/FOTOKRAF.md $APP/Contents/Resources/adzim/   # the brain is shared (adzim-agent, beside this repo)
# PhotoCraft's AI Integrations point MCP clients at the CLI beside the app (`photocraft-cli mcp`)
cp target/release/photocraft-cli $APP/Contents/MacOS/photocraft-cli
cp adzim/brand/PhotoAI.icns $APP/Contents/Resources/PhotoAI.icns
cp NOTICE ATTRIBUTION.md LICENSE-MIT LICENSE-APACHE $APP/Contents/Resources/
cat > $APP/Contents/Resources/adzim-build.json <<JSON
{"version": "$VERSION", "commit": "$SHA", "branch": "$(git rev-parse --abbrev-ref HEAD)", "repo": "$ROOT", "built": "$(date -u +%Y-%m-%dT%H:%M:%SZ)"}
JSON

# PhotoCraft's Info.plist, as FotoKraf. Its document types are imported rather than exported, so PhotoCraft.app
# keeps owning them if it is installed too.
sed -e "s/@VERSION@/$VERSION/g" -e "s/@SHORT_VERSION@/${VERSION%%-*}/g" -e "s/@BUILD_SHA@/$SHA/g" \
    -e 's|<string>ai.storyteller.photocraft</string>|<string>my.adzim.fotokraf</string>|' \
    -e 's|<string>PhotoCraft</string>|<string>PhotoAI</string>|g' \
    -e 's|Copyright © the PhotoCraft authors.|PhotoAI (AdzimKraf), built on PhotoCraft © the PhotoCraft authors.|' \
    -e 's|UTExportedTypeDeclarations|UTImportedTypeDeclarations|' \
    packaging/macos/Info.plist.in > $APP/Contents/Info.plist
plutil -lint $APP/Contents/Info.plist >/dev/null
printf 'APPL????' > $APP/Contents/PkgInfo
xattr -cr $APP
codesign --force --sign - $APP/Contents/MacOS/photocraft-cli
codesign --force --sign - --entitlements packaging/macos/entitlements.plist $APP/Contents/MacOS/fotokraf-engine
codesign --force --sign - --entitlements packaging/macos/entitlements.plist $APP
codesign --verify --strict $APP

[[ -d "$DEST/PhotoAI.app" ]] && rm -rf "$DEST/PhotoAI.app"
ditto $APP "$DEST/PhotoAI.app"
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$DEST/PhotoAI.app"
echo "Installed $DEST/PhotoAI.app ($VERSION, ${SHA:0:7})"
# the app was renamed from FotoKraf: the old one goes to the Trash (its settings and chats stay, in the same data folder)
if [[ -d "$DEST/FotoKraf.app" ]] && pgrep -f "$DEST/FotoKraf.app/" >/dev/null; then
  echo "The old $DEST/FotoKraf.app is still open: close it, then move it to the Trash"
elif [[ -d "$DEST/FotoKraf.app" ]]; then
  osascript -e "tell application \"Finder\" to delete POSIX file \"$DEST/FotoKraf.app\"" >/dev/null 2>&1 || mv "$DEST/FotoKraf.app" ~/.Trash/
  echo "Moved the old $DEST/FotoKraf.app (old name) to the Trash"
fi
