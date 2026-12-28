#!/bin/sh
# cargo audit не смотрит на крейты из папки vendor. Показываем ему zbus так, будто он из реестра, и
# пропускаем только ту уязвимость, которую мы в своей копии исправили: о новой узнаем сразу.
set -eu
audit=$1
cd "$(dirname "$0")/.."
lock=$(mktemp)
trap 'rm -f "$lock"' EXIT
awk '{ print } $0 == "name = \"zbus\"" { ours = 1 }
  ours && /^version = / { print "source = \"registry+https://github.com/rust-lang/crates.io-index\""; ours = 0; found = 1 }
  END { exit !found }' Cargo.lock > "$lock"
# Без пропуска старая уязвимость обязана найтись: иначе проверка смотрит мимо.
if "$audit" audit --file "$lock" > /dev/null 2>&1; then
  echo "Копия zbus не проверяется" >&2
  exit 1
fi
"$audit" audit --file "$lock" --ignore RUSTSEC-2026-0724
