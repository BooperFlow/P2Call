#!/usr/bin/env bash
# Делает из папки с .deb источник для apt: список пакетов и его подпись. Папка — это файлы выпуска.
# Закрытый ключ берётся из APT_SIGNING_KEY и живёт только во временной папке.
set -euo pipefail
cd "$1"
GNUPGHOME="$(mktemp -d)"
export GNUPGHOME
trap 'gpgconf --kill all; rm -rf "$GNUPGHOME"' EXIT
gpg --batch --quiet --import <<< "$APT_SIGNING_KEY"
apt-ftparchive packages . > Packages
[ "$(grep -c '^Package: ' Packages)" = 1 ] || { echo "Нужен ровно один пакет"; exit 1; }
apt-ftparchive -o APT::FTPArchive::Release::Origin=P2Call -o APT::FTPArchive::Release::Label=P2Call \
  -o APT::FTPArchive::Release::Suite=stable -o APT::FTPArchive::Release::Architectures=amd64 \
  release . > "$GNUPGHOME/Release"
gpg --batch --yes --clearsign --digest-algo SHA512 -o InRelease "$GNUPGHOME/Release"
