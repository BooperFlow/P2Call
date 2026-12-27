#!/usr/bin/env bash
# Проверяет обновление через apt на своём сервере, в отдельной папке и с одноразовым ключом.
# Система при этом не меняется, права администратора не нужны.
set -euo pipefail
cd "$(dirname "$0")/.."
work="$(mktemp -d)"
server=
trap 'kill $server 2>/dev/null || true; rm -rf "$work"' EXIT

fresh_key() { # имя → закрытый ключ в $work/имя.key, открытый в $work/имя.asc
  mkdir -m 700 "$work/$1"
  export GNUPGHOME="$work/$1"
  gpg --batch --quiet --pinentry-mode loopback --passphrase '' --quick-gen-key "$1" ed25519 sign never 2>/dev/null
  gpg --armor --export "$1" > "$work/$1.asc"
  gpg --batch --pinentry-mode loopback --passphrase '' --armor --export-secret-keys "$1" > "$work/$1.key"
  gpgconf --kill all
  unset GNUPGHOME
}
package() { # версия
  rm -rf "$work/files" "$work/build"
  mkdir -p "$work/files" "$work/build/DEBIAN"
  printf 'Package: p2-call\nVersion: %s\nArchitecture: amd64\nMaintainer: p2call\nDescription: check\n' "$1" > "$work/build/DEBIAN/control"
  dpkg-deb --root-owner-group -b "$work/build" "$work/files/P2Call_$1_amd64.deb" >/dev/null
}
fresh_key own
fresh_key stranger

# Как на GitHub: файлы последнего выпуска отдаются перенаправлением.
python3 - "$work" <<'PY' &
import http.server, os, sys
work = sys.argv[1]
class Files(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args): super().__init__(*args, directory=work)
    def log_message(self, *args): pass
    def do_GET(self):
        if self.path.startswith("/latest/"):
            self.send_response(302)
            self.send_header("Location", "/files/" + self.path.split("/")[-1])
            self.send_header("Content-Length", "0")
            self.end_headers()
        else:
            super().do_GET()
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Files)
open(f"{work}/port.new", "w").write(str(server.server_port))
os.rename(f"{work}/port.new", f"{work}/port")
server.serve_forever()
PY
server=$!
until [ -s "$work/port" ]; do sleep 0.1; done

root="$work/root"
mkdir -p "$root"/{sources,state/lists/partial,cache/archives/partial,conf}
# Тот же файл, что в пакете, но с адресом и ключом этой проверки.
{
  sed -e "s|^URIs: .*|URIs: http://127.0.0.1:$(cat "$work/port")/latest/|" -e '/^Signed-By:/q' src-tauri/deb/p2call.sources
  sed -e 's/^$/./' -e 's/^/ /' "$work/own.asc"
} > "$root/sources/p2call.sources"
printf 'Package: p2-call\nStatus: install ok installed\nVersion: 0.12.1\nArchitecture: amd64\nMaintainer: p2call\nDescription: check\n' > "$root/state/status"
# Настройки системы читаются раньше ключей командной строки, поэтому свои — отдельным файлом.
cat > "$root/apt.conf" <<CONF
APT { Architecture "amd64"; Architectures { "amd64"; }; Sandbox::User "$(id -un)"; Update::Error-Mode "any"; }
Dir { State "$root/state"; State::status "$root/state/status"; Cache "$root/cache"; }
Dir::Etc { main "/dev/null"; parts "$root/conf"; sourcelist "/dev/null"; sourceparts "$root/sources"; }
Debug::NoLocking "1";
CONF
export APT_CONFIG="$root/apt.conf"

package 0.12.2
APT_SIGNING_KEY="$(cat "$work/own.key")" .github/apt.sh "$work/files"
apt-get -q update
apt-get -q -s upgrade | grep -q '^Inst p2-call \[0.12.1\] (0.12.2 ' || { echo "apt не предложил обновление"; exit 1; }
got="$work/got"
mkdir "$got"
(cd "$got" && apt-get -q download p2-call >/dev/null)
cmp "$got"/*.deb "$work/files/P2Call_0.12.2_amd64.deb"

# Подменённый пакет и чужая подпись не проходят.
rm -f "$got"/* "$root"/cache/archives/*.deb
printf x >> "$work/files/P2Call_0.12.2_amd64.deb"
if (cd "$got" && apt-get -q download p2-call >/dev/null 2>&1); then echo "apt принял подменённый пакет"; exit 1; fi
package 0.12.3
for key in stranger own; do
  APT_SIGNING_KEY="$(cat "$work/$key.key")" .github/apt.sh "$work/files"
  # Без прежнего списка: иначе сервер ответил бы «не изменилось».
  rm -rf "$root"/state/lists/*
  mkdir -p "$root/state/lists/partial"
  took=yes
  apt-get -q update > "$work/log" 2>&1 || took=no
  case "$key$took" in
    strangeryes) echo "apt принял чужую подпись"; exit 1 ;;
    strangerno) grep -qiE "NO_PUBKEY|not signed|missing key|cannot be verified|Missing key" "$work/log" || { cat "$work/log"; exit 1; } ;;
    ownno) cat "$work/log"; exit 1 ;;
  esac
done
echo "Обновление через apt работает, подмены не проходят"
