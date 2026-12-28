#!/usr/bin/env bash
# База внутри P2Call Media: жизнь базы целиком и те же разговоры, что и через Supabase.
# $1 — программа сервера; остальное достаётся проверке разговоров.
set -euo pipefail
export P2CALL_MEDIA_PROGRAM=$1
shift
cargo test -p p2c-core --test homebase --test live --no-run
cargo test -p p2c-core --test homebase -- --nocapture

work=$(mktemp -d)
echo '{"port": 34780, "min": 34800, "max": 34999}' > "$work/config.json"
P2CALL_MEDIA_DIR=$work P2CALL_MEDIA_TEST=private "$P2CALL_MEDIA_PROGRAM" serve > "$work/log" 2>&1 &
server=$!
trap 'kill $server; wait $server || true; rm -rf "$work"' EXIT
for _ in $(seq 100); do [ -s "$work/panel.json" ] && break; sleep 0.1; done
panel() {
  curl -fsS --retry 5 --retry-connrefused -H "Authorization: Bearer $(jq -r .token "$work/panel.json")" "$@"
}
address=http://$(jq -r .address "$work/panel.json")
P2CALL_TEST_CODE=$(panel -d '{"on": true}' "$address/api/base/power" | jq -r .base.text)
# Без узлов: проверке незачем стучаться к чужим. P2CALL_TEST_URL остаётся второй базой.
export P2CALL_TEST_CODE P2CALL_NODES=ws://127.0.0.1:1
cargo test -p p2c-core --test live -- --nocapture "$@"
