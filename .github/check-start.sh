#!/usr/bin/env bash
# Запускает собранную программу на пустом столе с чистым профилем и проверяет, что она не падает.
# Второй аргумент — куда положить снимок экрана.
set -euo pipefail

program="$(realpath "$1")"
home="$(mktemp -d)"
trap 'rm -rf "$home"' EXIT
export HOME="$home" XDG_DATA_HOME="$home/data" XDG_CONFIG_HOME="$home/config" XDG_CACHE_HOME="$home/cache"

code=0
if [ -n "${2:-}" ]; then (sleep 14; import -window root "$2") & fi
timeout 20 dbus-run-session -- "$program" >"$home/output" 2>&1 || code=$?
cat "$home/output"
# 124 — программу остановили мы сами, значит, всё это время она работала.
[ "$code" = 124 ] || { echo "Программа закрылась с кодом $code"; exit 1; }
if grep -qi "panic" "$home/output"; then echo "В журнале паника"; exit 1; fi
# Хранилище создано, и посторонним его не прочитать.
key="$(find "$home/data" -name key.json)"
[ "$(stat -c %a "$key")" = 600 ] || { echo "Файл ключа доступен посторонним"; exit 1; }
