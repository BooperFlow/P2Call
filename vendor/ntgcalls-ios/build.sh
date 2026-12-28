#!/usr/bin/env bash
# Собирает NTgCalls для iPhone: готовой сборки у авторов нет, а WebRTC, FFmpeg и Boost для iOS есть.
# Версия та же, что у остальных систем, иначе они не поняли бы друг друга. Нужен Mac с Xcode.
# Вызов: build.sh куда-положить
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
out=$1
commit=8c4a9ccb5a069e1d47486568ca11faf018607ef9 # v4.0.0-rc03

mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
git init -q
git fetch -q --depth 1 https://github.com/pytgcalls/ntgcalls.git "$commit"
git checkout -q FETCH_HEAD
git apply "$here/ios.patch"

cmake -S . -B out -G Ninja \
  -DCMAKE_SYSTEM_NAME=iOS -DCMAKE_OSX_SYSROOT=iphoneos -DCMAKE_OSX_ARCHITECTURES=arm64 \
  -DCMAKE_BUILD_TYPE=Release -DSTATIC_BUILD=ON -DBINDING=c \
  -DCMAKE_TOOLCHAIN_FILE="$PWD/cmake/Toolchain.cmake" -DPython_EXECUTABLE="$(command -v python3)"
cmake --build out -- -k 0

rm -rf "$out/lib" "$out/include"
cp -R static-output/. "$out/"
ls -l "$out/lib"
