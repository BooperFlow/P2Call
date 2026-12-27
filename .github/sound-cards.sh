#!/usr/bin/env bash
# Отдельный звуковой сервер с поддельными картами: настоящий звук компьютера он не трогает.
#
#   .github/sound-cards.sh cargo test -p p2c-audio --test cards
#
# Звук карт идёт через именованные каналы в $P2CALL_CARDS: микрофоны читают из них, колонки в них
# пишут. Всё — 48 кГц, float32.
set -euo pipefail

home="$(mktemp -d)"
servers=()
finish() {
    for server in "${servers[@]}"; do kill "$server" 2>/dev/null || true; done
    wait 2>/dev/null || true
    rm -rf "$home"
}
trap finish EXIT

mkdir -m 700 "$home/run"
mkdir -p "$home/config/wireplumber/wireplumber.conf.d" "$home/config/pipewire/pipewire-pulse.conf.d" "$home/state" "$home/cards"
cat > "$home/config/wireplumber/wireplumber.conf.d/no-hardware.conf" <<'CONF'
wireplumber.profiles = {
  main = {
    hardware.audio = disabled
    hardware.bluetooth = disabled
    hardware.video-capture = disabled
    support.reserve-device = disabled
    support.portal-permissionstore = disabled
    support.logind = disabled
  }
}
CONF

commands=""
card() { # вид имя каналы раскладка номер_карты описание
    local kind="$1" name="$2"
    commands+="  { cmd = \"load-module\" args = \"module-pipe-$kind ${kind}_name=$name file=$home/cards/$name format=float32le rate=48000 channels=$3 channel_map=$4 ${kind}_properties='alsa.card=$5 device.description=\\\"$6\\\"'\" }"$'\n'
}
card source stereo 2 front-left,front-right 1 "Two inputs"
card source studio 4 aux0,aux1,aux2,aux3 2 "Studio"
card source split.Mic1 1 mono 3 "Input 1"
card source split.Mic2 1 mono 3 "Input 2"
card sink studio-out 4 aux0,aux1,aux2,aux3 2 "Studio out"
card sink stereo-out 2 front-left,front-right 1 "Phones"
card sink mono-out 1 mono 4 "Speaker"
printf 'pulse.cmd = [\n%s]\n' "$commands" > "$home/config/pipewire/pipewire-pulse.conf.d/cards.conf"

export XDG_RUNTIME_DIR="$home/run" XDG_CONFIG_HOME="$home/config" XDG_STATE_HOME="$home/state"
export P2CALL_CARDS="$home/cards"
unset DBUS_SESSION_BUS_ADDRESS PULSE_SERVER PIPEWIRE_REMOTE PIPEWIRE_RUNTIME_DIR PULSE_RUNTIME_PATH PULSE_COOKIE
for server in pipewire wireplumber pipewire-pulse; do
    "$server" > "$home/$server.log" 2>&1 &
    servers+=($!)
    sleep 0.5
done
for _ in $(seq 50); do
    [ -p "$P2CALL_CARDS/mono-out" ] && break
    sleep 0.1
done
if ! [ -p "$P2CALL_CARDS/mono-out" ]; then
    tail -n 20 "$home"/*.log >&2
    exit 1
fi
sleep 0.5
"$@"
