#!/usr/bin/env bash
# Выполняет шаги «Свой сервер → На своём компьютере» прямо из README.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
steps="$(mktemp)"
awk '/^### На своём компьютере/ {on = 1; next} /^##/ {on = 0}
     on && /^ *```sh/ {code = 1; next} on && /^ *```/ {code = 0; next}
     on && code {sub(/^   /, ""); print}' "$root/README.md" > "$steps"
# Отвечать на вопросы установщика некому, а таблицы берутся из этой же версии репозитория.
sed -i -e 's#setup.sh | sh$#setup.sh | sh -s -- -y#' \
  -e "s#curl -fsSL https://raw.githubusercontent.com/BooperFlow/P2Call/main/\(.*\) |#cat '$root/\1' |#" \
  -e '/^grep /d' "$steps"
cat "$steps"
cd "$(mktemp -d)"
trap 'docker compose ps -a; docker compose logs --tail 40' ERR
# shellcheck disable=SC1090
source "$steps"
docker stats --no-stream
key="$(sed -n 's/^SUPABASE_PUBLISHABLE_KEY=//p' .env)"
echo "::add-mask::$key"
{
  echo "P2CALL_TEST_URL=http://127.0.0.1:8000"
  echo "P2CALL_TEST_KEY=$key"
} >> "$GITHUB_ENV"
