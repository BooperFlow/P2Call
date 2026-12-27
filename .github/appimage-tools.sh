#!/usr/bin/env bash
# Кладёт инструменты для AppImage туда, где их ищет cargo-tauri. Сам он скачал бы их без проверки, а
# среди них runtime — начало каждого AppImage, которое запускается у людей раньше приложения.
set -euo pipefail
to="${XDG_CACHE_HOME:-$HOME/.cache}/tauri"
mkdir -p "$to"

fetch() { # имя, адрес, sha256
  curl -fsSL --retry 3 -o "$to/$1" "https://github.com/$2"
  echo "$3  $to/$1" | sha256sum -c -
  chmod +x "$to/$1"
}

fetch AppRun-x86_64 \
  tauri-apps/binary-releases/releases/download/apprun-old/AppRun-x86_64 \
  f30140a43a0a59e46db21bdefdf749b9e9f2c6946e92afabbacf98b8ae73fb4f
# Номер в имени зависит от версии cargo-tauri: см. prepare_tools в её исходниках.
fetch linuxdeploy-07333c6-x86_64.AppImage \
  tauri-apps/binary-releases/releases/download/linuxdeploy-07333c6/linuxdeploy-x86_64.AppImage \
  36a2d7e274d12e1050d0e9ecfe11d339ed54720b2bec464c286d53f8b07f5c62
fetch linuxdeploy-plugin-appimage.AppImage \
  linuxdeploy/linuxdeploy-plugin-appimage/releases/download/1-alpha-20250213-1/linuxdeploy-plugin-appimage-x86_64.AppImage \
  992d502a248e14ab185448ddf6f6e7d25558cb84d4623c354c3af350c25fccb3
fetch runtime-x86_64 \
  AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 \
  2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
[ -z "${GITHUB_ENV:-}" ] || echo "LDAI_RUNTIME_FILE=$to/runtime-x86_64" >> "$GITHUB_ENV"
