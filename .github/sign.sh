#!/usr/bin/env bash
# Подписывает готовые файлы выпуска: пакеты — ключом обновлений, APK — ключом Android. В папке
# signed оказываются подписанные APK и подписи пакетов. Каждую подпись сразу сверяем с тем ключом,
# который уже стоит у людей: с чужим обновление у них просто не установилось бы.
set -euo pipefail
umask 077
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$1"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir signed

python3 - "$root/src-tauri/tauri.conf.json" > "$work/update.pub" <<'PY'
import base64, json, sys
key = json.load(open(sys.argv[1]))["plugins"]["updater"]["pubkey"]
print(base64.b64decode(key).decode().strip())
PY
for ending in .AppImage .deb .rpm -setup.exe; do
  file="$(ls ./*"$ending")"
  cargo-tauri signer sign "$file" > /dev/null
  base64 -d < "$file.sig" > "$work/signature"
  minisign -Vqm "$file" -x "$work/signature" -p "$work/update.pub"
  mv "$file.sig" signed/
done

echo "$KEYSTORE" | base64 -d > "$work/android.jks"
tools="$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)"
for file in ./*.apk; do
  "$tools/apksigner" sign --ks "$work/android.jks" --ks-key-alias p2call \
    --ks-pass env:KEYSTORE_PASSWORD --key-pass env:KEYSTORE_PASSWORD \
    --out "signed/$file" "$file"
  rm -f "signed/$file.idsig"
  "$tools/apksigner" verify --print-certs "signed/$file" | tee "$work/certificate"
  grep -q "SHA-256 digest: $(cat "$root/.github/android-certificate")" "$work/certificate"
done
[ "$(ls signed | wc -l)" = 7 ] || { ls signed; echo "Подписано не всё"; exit 1; }
