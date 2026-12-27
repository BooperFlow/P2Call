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
sudo apt-get purge -yq p2-call
[ ! -e "$list" ] && [ ! -e /var/lib/p2call ]
# С версии, которая ещё не умела обновляться через apt.
mkdir -p old/DEBIAN
printf 'Package: p2-call\nVersion: 0.12.0\nArchitecture: amd64\nMaintainer: p2call\nDescription: check\n' > old/DEBIAN/control
dpkg-deb --root-owner-group -b old old.deb
sudo dpkg -i old.deb
[ ! -e "$list" ]
sudo dpkg -i "$deb"
[ -e "$list" ]
sudo apt-get purge -yq p2-call
rm -r old old.deb
echo "Источник появляется при установке и исчезает при удалении"
