#!/usr/bin/env bash
# Ставит и удаляет готовый .deb: источник обновлений должен появиться и исчезнуть вместе с ним.
# Запускается только на машинах GitHub: пакет ставится в саму систему.
set -euo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "Только для машин GitHub"; exit 1; }
list=/etc/apt/sources.list.d/p2call.sources
deb="$(realpath "$1")"
sudo apt-get install -yq "$deb"
cmp "$list" src-tauri/deb/p2call.sources
# Кто отказался, тому повторная установка источник не вернёт.
sudo rm "$list"
sudo dpkg -i "$deb"
[ ! -e "$list" ]
sudo apt-get remove -yq p2-call
sudo dpkg -i "$deb"
[ -e "$list" ]
sudo apt-get remove -yq p2-call
[ ! -e "$list" ]
echo "Источник появляется при установке и исчезает при удалении"
