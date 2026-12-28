#!/usr/bin/env bash
# Запускает приложение в симуляторе iPhone и смотрит, живо ли оно и что на экране.
# $1 — P2Call.app для симулятора.
set -euo pipefail
mkdir -p ios-shots
device="$(xcrun simctl list devices available -j | jq -r '[.devices | to_entries[] | select(.key | test("iOS")) | .value[] | select(.name | test("^iPhone"))] | last | .udid')"
echo "Симулятор: $device"
xcrun simctl boot "$device"
trap 'xcrun simctl shutdown "$device" || true' EXIT
xcrun simctl bootstatus "$device" -b > /dev/null
xcrun simctl install "$device" "$1"
xcrun simctl launch --stdout="$PWD/ios-log" --stderr="$PWD/ios-log" "$device" app.p2call
sleep 20
xcrun simctl io "$device" screenshot ios-shots/start.png
cat ios-log || true
alive() { xcrun simctl spawn "$device" launchctl list | grep -q 'UIKitApplication:app.p2call'; }
if ! alive; then
  cat ~/Library/Logs/DiagnosticReports/p2call* | head -c 20000 || true
  echo "Приложение закрылось само"
  exit 1
fi
data="$(xcrun simctl get_app_container "$device" app.p2call data)"
find "$data" -maxdepth 5 | head -40
[ -d "$data/Library/Application Support/app.p2call" ] || { echo "Приложение не создало свою папку"; exit 1; }
# Свернули и вернулись: приложение должно пережить и это.
xcrun simctl launch "$device" com.apple.Preferences
sleep 4
xcrun simctl launch "$device" app.p2call
sleep 6
xcrun simctl io "$device" screenshot ios-shots/back.png
alive || { echo "Приложение не пережило сворачивания"; exit 1; }
