#!/usr/bin/env bash
# Ставит APK на эмулятор, открывает и проверяет, что приложение живо, а хранилище запечатано.
set -euo pipefail
apk="$1"
package=app.p2call.debug
tools="$ANDROID_HOME"
image="system-images;android-34;google_apis;x86_64"
mkdir -p android-shots "$HOME/.android/avd"
# Иначе эмулятор и avdmanager ищут устройство в разных папках.
export ANDROID_AVD_HOME="$HOME/.android/avd"
sdk="$tools/cmdline-tools/latest/bin/sdkmanager"
# `yes` обрывается, как только установщик дочитал ответы, и это не ошибка.
(yes || true) | "$sdk" --licenses >/dev/null || true
"$sdk" --install "$image" emulator platform-tools >/dev/null
echo no | "$tools/cmdline-tools/latest/bin/avdmanager" create avd -n test -k "$image" --force >/dev/null
"$tools/emulator/emulator" -avd test -no-window -no-audio -no-boot-anim -gpu swiftshader_indirect -memory 3072 >android-shots/emulator.txt 2>&1 &
trap 'code=$?; [ $code = 0 ] || tail -40 android-shots/emulator.txt; adb emu kill >/dev/null 2>&1 || true' EXIT
PATH="$tools/platform-tools:$PATH"
timeout 240 adb wait-for-device
timeout 240 bash -c 'until [ "$(adb shell getprop sys.boot_completed | tr -d "\r")" = 1 ]; do sleep 2; done'
# Падение самого приложения: у служебных программ эмулятора оно тоже бывает, но нас не касается.
crashed() { grep -A2 "FATAL EXCEPTION" "$1" | grep "Process: $package" || grep ">>> $package" "$1"; }
adb install -g "$apk"
adb logcat -c
adb shell am start -W -n "$package/app.p2call.MainActivity"
sleep 25
adb exec-out screencap -p > android-shots/start.png
adb logcat -d > android-shots/log.txt
adb shell pidof "$package" || { grep -E 'FATAL|AndroidRuntime|DEBUG  ' android-shots/log.txt | head -60; echo "Приложение закрылось"; exit 1; }
if crashed android-shots/log.txt || grep -E "запуск без окна|ещё не готов" android-shots/log.txt; then exit 1; fi
# Ключ хранилища создан и защищён Android Keystore, а не лежит открытым.
key="$(adb shell run-as "$package" cat key.json)"
echo "$key" | grep -o '"guard":"[a-z]*"'
echo "$key" | grep -q '"guard":"system"'
# Страница нарисовалась: на ней есть поле для кода подключения.
sees() {
  for _ in $(seq 20); do
    adb shell uiautomator dump /sdcard/ui.xml >/dev/null 2>&1 || true
    adb shell cat /sdcard/ui.xml > android-shots/ui.xml || true
    if grep -q "$1" android-shots/ui.xml; then return; fi
    sleep 2
  done
  echo "На экране нет текста «$1»"
  return 1
}
sees "Подключение к базе"
# Закрыли и открыли снова: хранилище читается.
adb shell am force-stop "$package"
adb shell am start -W -n "$package/app.p2call.MainActivity"
sees "Подключение к базе"
alive="$(adb shell pidof "$package")"
# Вызов приходит на заблокированный телефон с погашенным экраном и занимает весь экран.
ring() { adb shell am broadcast -n "$package/app.p2call.RehearsalReceiver" --ez on "$1" >/dev/null; }
top() { adb shell dumpsys activity activities | grep -E 'topResumedActivity|ResumedActivity:' | head -1; }
adb shell locksettings set-pin 1234
adb shell input keyevent KEYCODE_SLEEP
sleep 3
ring true
sees "Звонит вам в P2Call"
sees "Ответить"
adb exec-out screencap -p > android-shots/ring.png
top | grep -q RingActivity
if grep -q "Подключение к базе" android-shots/ui.xml; then echo "Поверх блокировки видно приложение"; exit 1; fi
# Звонить перестали — окно ушло само.
ring false
for _ in $(seq 10); do top | grep -q RingActivity || break; sleep 1; done
if top | grep -q RingActivity; then echo "Окно вызова осталось"; exit 1; fi
adb logcat -d > android-shots/log.txt
if crashed android-shots/log.txt; then grep -A20 "FATAL EXCEPTION" android-shots/log.txt; exit 1; fi
[ "$(adb shell pidof "$package")" = "$alive" ] || { echo "Приложение перезапускалось"; exit 1; }
echo "Приложение работает"
