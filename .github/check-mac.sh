#!/usr/bin/env bash
# Запускает программу так, как это сделал бы человек, и смотрит, жива ли она и показала ли окно.
# $1 — папка P2Call.app.
set -euo pipefail
app="$1"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
plist() { /usr/libexec/PlistBuddy -c "Print :$1" "$app/Contents/Info.plist"; }
[ "$(plist CFBundleIdentifier)" = app.p2call ]
[ "$(plist CFBundleShortVersionString)" = "$version" ]
for key in NSMicrophoneUsageDescription NSCameraUsageDescription NSAudioCaptureUsageDescription; do
  [ -n "$(plist $key)" ]
done
codesign --verify --strict "$app"
# Чужих библиотек с машины сборки быть не должно: у людей их нет.
if otool -L "$app/Contents/MacOS/p2call" | tail -n +2 | grep -v '^\s*/\(System\|usr/lib\)/'; then
  echo "Программа ищет чужие библиотеки"
  exit 1
fi

mkdir -p mac-shots
data="$HOME/Library/Application Support/app.p2call"
open -n --stdout log --stderr log "$app"
for _ in $(seq 40); do [ -d "$data" ] && break; sleep 0.5; done
sleep 8
screencapture -x mac-shots/start.png || true
cat log || true
pgrep -x p2call > /dev/null || { ls ~/Library/Logs/DiagnosticReports; echo "Программа закрылась сама"; exit 1; }
[ -d "$data" ] || { echo "Программа не создала свою папку"; exit 1; }
if [ -s "$data/crashes.txt" ]; then cat "$data/crashes.txt"; exit 1; fi
windows="$(osascript -l JavaScript -e 'ObjC.import("CoreGraphics"); ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo($.kCGWindowListOptionOnScreenOnly, 0))).filter((one) => one.kCGWindowOwnerName === "P2Call").length')"
echo "Окон на экране: $windows"
[ "$windows" -gt 0 ]
# Вежливая просьба закрыться, как «Завершить» в меню.
osascript -e 'tell application id "app.p2call" to quit' || pkill -x p2call
for _ in $(seq 20); do pgrep -x p2call > /dev/null || exit 0; sleep 0.5; done
echo "Программа не закрывается"
exit 1
