#!/bin/zsh
# PhotoAI.app's main executable: opens PhotoCraft's control channel (with a fresh token, for Adzim's MCP) and then
# becomes the app (exec, so the Dock, the menu bar and Quit belong to it). The Adzim panel starts the brain itself and
# it inherits this environment. Installed by adzim/make_app.sh as Contents/MacOS/FotoKraf.
CONTENTS=${0:A:h:h}
DIR="$HOME/Library/Application Support/FotoKraf/adzim"
PORT=${FOTOKRAF_PORT:-9888}

# Apps opened from Finder or Spotlight get a bare PATH: add the places claude, codex and python3 live
path=($HOME/.local/bin /opt/homebrew/bin /usr/local/bin $HOME/.npm-global/bin $HOME/.bun/bin $path)
export PATH

mkdir -p "$DIR" "$HOME/Adzim/PhotoAI"; chmod 700 "$DIR"
# A second launch hands its files to the FotoKraf already open (one per user), so it needs no channel of its own
if nc -z 127.0.0.1 $PORT 2>/dev/null; then
  exec "$CONTENTS/MacOS/fotokraf-engine" "$@"
fi
# A fresh start begins with an empty chat (the brain clears it when the app quits, too)
print -r -- '{"lines": [], "busy": false, "status": ""}' > "$DIR/state.json"; print -r -- '{}' > "$DIR/sessions.json"
rm -f "$DIR"/inbox/*.json(N) "$DIR/clear" "$DIR/stop"
export ADZIM_CTL_PORT=$PORT
export PHOTOCRAFT_CONTROL_TOKEN=$(openssl rand -hex 32)
exec "$CONTENTS/MacOS/fotokraf-engine" --control $PORT --automation-read-root "$HOME" --automation-write-root "$HOME" "$@" 2>> "$DIR/app.log"
