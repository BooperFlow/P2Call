#!/usr/bin/env bash
# Подписывает P2Call.app и складывает в папку архив для автообновления и zip для людей.
# $1 — архив с программой, $2 — папка для готового, $3 — файл с сертификатом и ключом (PEM).
#
# Сертификат свой, а не от Apple, поэтому при первом запуске macOS спросит, доверять ли программе.
# Зато он один и тот же во всех выпусках: после обновления остаются и разрешения на микрофон и
# экран, и доступ к связке ключей.
set -euo pipefail
from="$(realpath "$1")"
to="$(realpath "$2")"
key="$(realpath "$3")"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cd "$work"

site=https://github.com/indygreg/apple-platform-rs/releases/download/apple-codesign%2F0.29.0
case "$(uname -s)" in
  Darwin) name=apple-codesign-0.29.0-aarch64-apple-darwin sum=d1a532150adaf90048260d76359261aa716abafc45c53c5dc18845029184334a ;;
  *) name=apple-codesign-0.29.0-x86_64-unknown-linux-musl sum=dbe85cedd8ee4217b64e9a0e4c2aef92ab8bcaaa41f20bde99781ff02e600002 ;;
esac
curl -fsSL --retry 3 -o tool.tar.gz "$site/$name.tar.gz"
check=(sha256sum)
command -v sha256sum > /dev/null || check=(shasum -a 256)
echo "$sum  tool.tar.gz" | "${check[@]}" -c - > /dev/null
mkdir tool files
tar -xzf tool.tar.gz -C tool

tar -xzf "$from" -C files
[ "$(ls files)" = P2Call.app ]
"tool/$name/rcodesign" sign --pem-file "$key" --timestamp-url none files/P2Call.app > log 2>&1 || { cat log; exit 1; }
name="$(basename "$from" .app.tar.gz)"
tar -czf "$to/$name.app.tar.gz" -C files P2Call.app
(cd files && zip -qry "$to/$name.zip" P2Call.app)
