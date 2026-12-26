#!/bin/sh
# Copy the PlayerScripts bundle the worker refuses to join without.
# ROVE_DATA_ROOT must contain vendor/roblox-player-scripts-751.
set -e
ROOT="$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)"
ROVE="${ROVE_SRC:-/tmp/rove}"
SRC="$ROVE/vendor/roblox-player-scripts-751"
test -f "$SRC/PlayerScriptsLoader.rbxp"
DEST="$ROOT/App/src/main/assets/RoveData/vendor/roblox-player-scripts-751"
rm -rf "$ROOT/App/src/main/assets/RoveData"
mkdir -p "$DEST"
cp -a "$SRC"/. "$DEST"/
echo "data -> $DEST"
