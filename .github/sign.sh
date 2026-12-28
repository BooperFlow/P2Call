#!/usr/bin/env bash
# Подписывает готовые файлы выпуска: пакеты — ключом обновлений, APK — ключом Android, программу
# для Mac — ещё и своим сертификатом. $1 — папка с файлами, дальше — окончания тех, что в ней есть.
# В папке signed оказываются подписанные APK, программа для Mac и подписи пакетов. Каждую подпись
# сразу сверяем с тем ключом, который уже стоит у людей: с чужим обновление у них просто не
# установилось бы.
set -euo pipefail
umask 077
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$1"
shift
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir signed

python3 - "$root/src-tauri/tauri.conf.json" > "$work/update.pub" <<'PY'
import base64, json, sys
key = json.load(open(sys.argv[1]))["plugins"]["updater"]["pubkey"]
print(base64.b64decode(key).decode().strip())
PY

sign_mac() {
  echo "$MAC_SIGNING_PEM" > "$work/mac.pem"
  [ "$(openssl x509 -in "$work/mac.pem" -outform der | sha256sum | cut -d' ' -f1)" = "$(cat "$root/.github/mac-certificate")" ]
  "$root/.github/sign-mac.sh" "$1" signed "$work/mac.pem"
}

sign_update() {
  cargo-tauri signer sign "$1" > /dev/null
  base64 -d < "$1.sig" > "$work/signature"
  minisign -Vqm "$1" -x "$work/signature" -p "$work/update.pub"
}

sign_apk() {
  "$tools/apksigner" sign --ks "$work/android.jks" --ks-key-alias p2call \
    --ks-pass env:KEYSTORE_PASSWORD --key-pass env:KEYSTORE_PASSWORD \
    --out "signed/$1" "$1"
  rm -f "signed/$1.idsig"
  "$tools/apksigner" verify --print-certs "signed/$1" | tee "$work/certificate"
  grep -q "SHA-256 digest: $(cat "$root/.github/android-certificate")" "$work/certificate"
}

for ending in "$@"; do
  case "$ending" in
    .apk)
      echo "$KEYSTORE" | base64 -d > "$work/android.jks"
      tools="$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)"
      [ "$(ls ./*.apk | wc -l)" = 3 ]
      for file in *.apk; do sign_apk "$file"; done
      ;;
    .app.tar.gz)
      file="$(ls ./*"$ending")"
      sign_mac "$file"
      sign_update "signed/$file"
      ;;
    *)
      file="$(ls ./*"$ending")"
      sign_update "$file"
      mv "$file.sig" signed/
      ;;
  esac
done
ls -l signed
