#!/usr/bin/env bash
# Ищет в готовых пакетах адреса и ключи серверов. APK и установщики сжаты, поэтому сначала их
# распаковывает 7-Zip; AppImage читается так же.
set -euo pipefail
files="$(realpath "$1")"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
for file in "$files"/*; do
  case "$file" in *.sig) continue ;; esac
  out="$work/$(basename "$file")"
  7z x -y -o"$out" "$file" >/dev/null 2>&1 || true
  # В .deb, .rpm и архиве для Mac внутри ещё один архив.
  find "$out" -name 'data.tar*' -o -name '*.cpio*' | while read -r inner; do
    7z x -y -o"$inner.d" "$inner" >/dev/null 2>&1 || true
    find "$inner.d" -name '*.tar' -exec tar -xf {} -C "$inner.d" \;
  done
  [ -n "$(find "$out" -type f -size +1M 2>/dev/null | head -1)" ] || { echo "Не распаковался $(basename "$file")"; exit 1; }
done
# Код подключения — это JSON, поэтому после приставки всегда идёт eyJ: без этого проверка путает
# его с соседними строками программы.
pattern='[a-z0-9]{20}\.supabase\.(co|in)|sb_(publishable|secret)_[A-Za-z0-9_-]{16,}|p2call1\.eyJ[A-Za-z0-9_-]{40,}'
if grep -rEaol "$pattern" "$work"; then
  echo "В этих файлах есть адрес или ключ сервера"
  exit 1
fi
echo "Лишнего в файлах нет"
