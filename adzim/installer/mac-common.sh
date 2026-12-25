# What adzim/make_app.sh and adzim/installer/build-mac.sh share, the same file in each app's repo. Read with `.` by zsh
# (make_app.sh) and by the Mac's old bash 3.2 (build-mac.sh): only what both understand, no arrays.
# shellcheck shell=sh

# The compiler's error texts hold the folders the code was built in. The same flags for every build on this Mac (also
# update.sh's), or each kind of build would compile everything again. $1: the repo
mac_build_flags() {
  CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=home$(printf '\037')--remap-path-prefix=$(dirname "$1")=src"   # the last match counts
  MACOSX_DEPLOYMENT_TARGET=11.0   # LSMinimumSystemVersion in packaging/macos/Info.plist.in
  export CARGO_ENCODED_RUSTFLAGS MACOSX_DEPLOYMENT_TARGET
}

# Stops unless adzim-agent is beside this repo with a whole brain. $1: the app's brain file, such as kraf_otak.py
mac_check_brain() {
  for f in agent_boot.py brain.json agent_alert.py agent_tray.py agent_image.py sounds "$1"; do
    [ -e "../adzim-agent/brain/$f" ] || { echo "adzim-agent/brain/$f is missing: clone or update adzim-agent beside this repo" >&2; return 1; }
  done
}

# The shared brain into the folder $1: everything but its tests and Python's caches
mac_copy_brain() {
  for f in ../adzim-agent/brain/*; do
    case "${f##*/}" in tests|__pycache__) ;; *) cp -R "$f" "$1/" ;; esac
  done
  find "$1" -name __pycache__ -type d -prune -exec rm -rf {} +
}

# Builds the packages in $2 (cargo's -p words) for $1: "" (this Mac's own kind), arm64, or universal (Intel too). The
# programs $3 and $4 are then in the folder MAC_BIN. $5: skip (use the last build) or build
mac_build() {
  _args=$2
  case "$1" in
    ''|"$(uname -m)")
      MAC_BIN=target/release
      [ "$5" = skip ] || sh -c "cargo build --release $_args" || return 1 ;;
    arm64|universal)
      _targets=aarch64-apple-darwin; [ "$1" = arm64 ] || _targets="aarch64-apple-darwin x86_64-apple-darwin"
      for t in $(echo "$_targets"); do
        [ "$5" = skip ] || { rustup target add "$t" && sh -c "cargo build --release --target $t $_args"; } || return 1
      done
      MAC_BIN="target/mac-$1"; mkdir -p "$MAC_BIN"
      for b in "$3" "$4"; do
        if [ "$1" = universal ]; then
          lipo -create -output "$MAC_BIN/$b" "target/aarch64-apple-darwin/release/$b" "target/x86_64-apple-darwin/release/$b" || return 1
        else
          cp "target/aarch64-apple-darwin/release/$b" "$MAC_BIN/$b" || return 1
        fi
      done ;;
    *) echo "unknown kind of Mac: $1 (arm64 or universal)" >&2; return 2 ;;
  esac
}

# The Agent's timer in the menu bar (adzim-agent/menubar/AgentMenuBar.swift) into the folder $1, for $2: "" (this Mac's
# own kind), arm64 or universal. The panel starts it beside the app's program; without it there is just no timer there.
mac_build_menubar() {
  _src=../adzim-agent/menubar/AgentMenuBar.swift
  [ -f "$_src" ] || { echo "$_src is missing: update adzim-agent beside this repo" >&2; return 1; }
  case "$2" in
    universal)
      swiftc -O -target arm64-apple-macos11 -o "$1/agent-menubar.arm64" "$_src" || return 1
      swiftc -O -target x86_64-apple-macos11 -o "$1/agent-menubar.x86_64" "$_src" || return 1
      lipo -create -output "$1/agent-menubar" "$1/agent-menubar.arm64" "$1/agent-menubar.x86_64" || return 1
      rm -f "$1/agent-menubar.arm64" "$1/agent-menubar.x86_64" ;;
    *) swiftc -O -target "$(uname -m)-apple-macos11" -o "$1/agent-menubar" "$_src" || return 1 ;;
  esac
}

# codesign with the identity in MACOS_SIGN_IDENTITY, or ad hoc ("-"). A real identity also gets the hardened runtime and
# Apple's timestamp, which notarisation asks for. The arguments: codesign's own, the path last
mac_sign() {
  if [ "${MACOS_SIGN_IDENTITY:--}" = "-" ]; then
    codesign --force --sign - "$@"
  else
    codesign --force --sign "$MACOS_SIGN_IDENTITY" --options runtime --timestamp "$@"
  fi
}

# build.json's "repo": this folder for an app installed on this Mac (PremiereAI's update button builds there), nothing
# in one that goes to other Macs. $1: the repo, $2: the --stage folder or ""
mac_repo_field() { if [ -n "$2" ]; then echo ""; else echo "$1"; fi; }

# For an app that goes to other Macs: no private address and no folder of this Mac in its text files. $1: the .app
mac_check_private() {
  _found=$(grep -rIlE "$(printf '%s' "$HOME" | sed 's/[.[\*^$()+?{|]/\\&/g')|github\.com/Adzimmm/(vectorai|wordai|effectai|audioai)" "$1" || true)
  [ -z "$_found" ] || { echo "A folder of this Mac or a private repo's address is in: $_found" >&2; return 1; }
  _found=$(find "$1" \( -name auth.json -o -name .credentials.json -o -name .claude.json -o -name .codex -o -name .claude -o -name tests -o -name '*.rs' \) -print)
  [ -z "$_found" ] || { echo "This must not go into an installer: $_found" >&2; return 1; }
}
