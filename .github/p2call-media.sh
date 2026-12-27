#!/bin/sh
# Ставит P2Call Media командой из README поверх coturn, который подняла media-server.sh.
set -eu
command=$(grep -o 'curl .*P2Call-Media.*install.sh.*' README.md)
test "$(printf '%s\n' "$command" | wc -l)" = 1
sh -c "$command"
sudo p2call-media status
echo "P2CALL_MEDIA=${P2CALL_TURN:?}" >> "$GITHUB_ENV"
