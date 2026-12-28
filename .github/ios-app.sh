#!/usr/bin/env bash
# Собирает P2Call.app для iPhone без проекта Xcode: программа, Info.plist и значки.
# $1 — phone или simulator, $2 — куда положить P2Call.app. Движок лежит в NTGCALLS_LIB_DIR
# (vendor/ntgcalls-ios/build.sh). Приложение не подписано: это делает тот, кто его ставит.
set -euo pipefail
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
export IPHONEOS_DEPLOYMENT_TARGET=16.4
app="$2/P2Call.app"
rm -rf "$app"
mkdir -p "$app"

if [ "$1" = phone ]; then
  target=aarch64-apple-ios
  rustup target add "$target"
  cargo build --release -p p2call --bin p2call --target "$target" --features custom-protocol
  built="target/$target/release/p2call"
else
  target=aarch64-apple-ios-sim
  rustup target add "$target"
  python3 .github/ios-simulator.py "$NTGCALLS_LIB_DIR" target/ios-simulator
  # Права в симуляторе читают из самой программы; без них не откроется связка ключей.
  rights="$PWD/target/ios-simulator/rights.plist"
  plutil -create xml1 "$rights"
  plutil -insert application-identifier -string P2CALLTEST.app.p2call "$rights"
  NTGCALLS_LIB_DIR="$PWD/target/ios-simulator" \
    cargo rustc -p p2call --bin p2call --target "$target" --features custom-protocol -- \
    -C "link-arg=-Wl,-sectcreate,__TEXT,__entitlements,$rights"
  built="target/$target/debug/p2call"
fi

cp "$built" "$app/p2call"
cp src-tauri/ios/*.png src-tauri/ios/Info.plist "$app/"
for key in CFBundleShortVersionString CFBundleVersion; do
  plutil -replace "$key" -string "$version" "$app/Info.plist"
done
if [ "$1" = simulator ]; then
  plutil -replace CFBundleSupportedPlatforms -json '["iPhoneSimulator"]' "$app/Info.plist"
  codesign --force --sign - "$app"
fi
plutil -lint "$app/Info.plist"
# Чужих библиотек внутри быть не должно: положить их рядом некому.
if otool -L "$app/p2call" | tail -n +2 | grep -v '^\s*/\(System\|usr/lib\)/'; then
  echo "Программа ищет чужие библиотеки"
  exit 1
fi
