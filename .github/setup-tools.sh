#!/usr/bin/env bash
# Ставит cargo-tauri проверенной версии: файл с чужим хешем не запустится.
set -euo pipefail
bin="${CARGO_HOME:-$HOME/.cargo}/bin"
tmp="$(mktemp -d)"
# На новых машинах macOS этой папки ещё нет.
mkdir -p "$bin"
tauri=https://github.com/tauri-apps/tauri/releases/download/tauri-cli-v2.12.6

fetch() { # адрес, sha256
  curl -fsSL --retry 3 -o "$tmp/file" "$1"
  # В macOS своя программа для контрольных сумм.
  local sum=(sha256sum)
  command -v sha256sum > /dev/null || sum=(shasum -a 256)
  echo "$2  $tmp/file" | "${sum[@]}" -c - >/dev/null
}

case "$(uname -s)" in
  Linux)
    fetch "$tauri/cargo-tauri-x86_64-unknown-linux-gnu.tgz" 057983293b14d88b29331f96b2e57ce9780f887e7a0b76e255844924f83118dc
    tar -xzf "$tmp/file" -C "$bin"
    ;;
  Darwin)
    fetch "$tauri/cargo-tauri-aarch64-apple-darwin.zip" 1c71c48a9aea9616a857c92bab63bc9bce113e348929493ba0bbaa4d3f4ce4c3
    unzip -qo "$tmp/file" -d "$bin"
    ;;
  *)
    fetch "$tauri/cargo-tauri-x86_64-pc-windows-msvc.zip" 39636fa68bc00f13dd610fb57688f292e93742978cc35395f2f1be7c540b88a1
    # В Git Bash на Windows нет unzip, зато на машинах GitHub есть 7-Zip.
    (cd "$bin" && 7z x -y "$(cygpath -w "$tmp/file")" >/dev/null)
    ;;
esac
cargo tauri --version
