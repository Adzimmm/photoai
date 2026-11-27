#!/bin/zsh
# Bring in the newest PhotoCraft (storytold/photocraft main), keep the FotoKraf changes, rebuild and reinstall.
#   adzim/update.sh             merge upstream, then build and install
#   adzim/update.sh --no-merge  just rebuild and install this branch
# Quit FotoKraf first. A merge conflict stops here: fix it, commit, then run it again with --no-merge.
set -e
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"
ROOT=${0:A:h:h}; cd "$ROOT"
if [[ $1 != --no-merge ]]; then
  [[ -z $(git status --porcelain --untracked-files=no) ]] || { echo "uncommitted changes in $ROOT; commit them first"; exit 1; }
  git fetch upstream main
  before=$(git rev-parse HEAD)
  git merge --no-edit upstream/main
  echo "merged $(git rev-list --count $before..HEAD) new commit(s) from PhotoCraft"
fi
nice -n 10 zsh adzim/make_app.sh
