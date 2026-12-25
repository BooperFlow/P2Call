#!/usr/bin/env bash
# Ищет в репозитории и во всей его истории адреса и ключи серверов: здесь им не место.
set -euo pipefail
pattern='[a-z0-9]{20}\.supabase\.(co|in)|sb_(publishable|secret)_[A-Za-z0-9_-]{10,}|eyJ[A-Za-z0-9_-]{20,}\.[A-Za-z0-9_-]{20,}|p2call1\.[A-Za-z0-9_-]{40,}|BEGIN [A-Z ]*PRIVATE KEY'
found="$(git log --all -p --no-color -- . | grep -E '^\+' | grep -Eo "$pattern" | sort -u || true)"
if [ -n "$found" ]; then
  echo "Похоже на ключ или адрес сервера:"
  # Сам ключ в открытый журнал не печатаем.
  sed -E 's/^(.{14}).*/\1…/' <<< "$found"
  exit 1
fi
echo "Ключей и адресов серверов нет"
