#!/usr/bin/env bash
# Ставит APK на эмулятор, открывает и проверяет, что приложение живо, а хранилище запечатано.
set -euo pipefail
apk="$1"
package=app.p2call.debug
tools="$ANDROID_HOME"
# Без служб Google: они после первой загрузки обновляют сами себя, и вместе с ними система
# закрывает всякое приложение, где есть WebView.
image="system-images;android-34;default;x86_64"
mkdir -p android-shots "$HOME/.android/avd"
# Иначе эмулятор и avdmanager ищут устройство в разных папках.
export ANDROID_AVD_HOME="$HOME/.android/avd"
sdk="$tools/cmdline-tools/latest/bin/sdkmanager"
# `yes` обрывается, как только установщик дочитал ответы, и это не ошибка.
(yes || true) | "$sdk" --licenses >/dev/null || true
"$sdk" --install "$image" emulator platform-tools >/dev/null
echo no | "$tools/cmdline-tools/latest/bin/avdmanager" create avd -n test -k "$image" --force >/dev/null
"$tools/emulator/emulator" -avd test -no-window -no-audio -no-boot-anim -gpu swiftshader_indirect -memory 3072 >android-shots/emulator.txt 2>&1 &
finish() {
  code=$?
  # Журнал нужен именно тогда, когда что-то пошло не так.
  if [ $code != 0 ]; then
    tail -20 android-shots/emulator.txt
    timeout 20 adb logcat -d > android-shots/log.txt || true
    timeout 20 adb exec-out screencap -p > android-shots/failed.png || true
    echo "Остановились на строке $1. Что было с процессом приложения:"
    grep -E "(Start proc|Killing) [0-9]+:$package|$package.*(died|DEATH)|Process: $package|>>> $package" android-shots/log.txt | cut -c1-200 || true
  fi
  adb emu kill >/dev/null 2>&1 || true
}
trap 'finish $LINENO' EXIT
trap 'echo "Не прошло: строка $LINENO"' ERR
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
    # Прошлый снимок не должен сойти за новый.
    adb shell rm -f /sdcard/ui.xml || true
    adb shell uiautomator dump /sdcard/ui.xml >/dev/null 2>&1 || true
    adb shell cat /sdcard/ui.xml > android-shots/ui.xml || true
    if grep -q "$1" android-shots/ui.xml; then return; fi
    sleep 2
  done
  echo "На экране нет текста «$1»"
  return 1
}
# Система эмулятора английская, и язык при первом запуске взят из неё.
sees "Connect to a database"
[ "$(adb shell run-as "$package" cat language | tr -d '\r')" = en ] || { echo "Язык системы не запомнился"; exit 1; }
# Дальше по-русски: выбранный язык главнее системного и на странице, и в окне вызова.
adb shell am force-stop "$package"
adb shell "run-as $package sh -c 'printf ru > language'"
# Закрыли и открыли снова: хранилище читается.
adb shell am start -W -n "$package/app.p2call.MainActivity"
sees "Подключение к базе"
alive="$(adb shell pidof "$package" || true)"
[ -n "$alive" ] || { echo "После повторного запуска приложения нет среди процессов"; exit 1; }
# Жизнь без аккаунта. Сети нет нарочно: проверка не должна трогать чужие публичные узлы.
adb shell cmd connectivity airplane-mode enable
tap() {
  sees "$1"
  # Нужен сам элемент с таким текстом, а не тот, где он встречается среди прочего.
  local place
  place="$(grep -oE "(text|content-desc)=\"$1\"[^>]*bounds=\"\[[0-9]+,[0-9]+\]\[[0-9]+,[0-9]+\]\"" android-shots/ui.xml | tail -1 | grep -oE '[0-9]+,[0-9]+\]\[[0-9]+,[0-9]+' | tr '][' ',,')"
  [ -n "$place" ] || { echo "Не нашли, куда нажать: «$1»"; return 1; }
  local x1 y1 x2 y2
  IFS=, read -r x1 y1 _ x2 y2 <<<"$place"
  adb shell input tap $(((x1 + x2) / 2)) $(((y1 + y2) / 2))
}
tap "Без аккаунта"
sees "Нужно только имя: его увидят друзья"
tap "Как вас зовут"
sleep 2
adb shell input text Sasha
adb shell input keyevent KEYCODE_ENTER
sees "Друзья без аккаунта"
adb exec-out screencap -p > android-shots/open.png
# Ссылка друга открывает приложение, но сама никого не добавляет.
adb shell am start -W -a android.intent.action.VIEW -d "p2call:proverka" "$package"
sees "Прийти по ссылке друга"
sees "p2call:proverka"
adb exec-out screencap -p > android-shots/invite.png
tap "Сканировать QR-код"
sees "Наведите на QR-код"
sleep 3
adb exec-out screencap -p > android-shots/scan.png
# Имя и ключ на месте и после перезапуска.
adb shell am force-stop "$package"
adb shell am start -W -n "$package/app.p2call.MainActivity"
sees "Друзья без аккаунта"
sees "Sasha"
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
if grep -q "Друзья без аккаунта" android-shots/ui.xml; then echo "Поверх блокировки видно приложение"; exit 1; fi
# Звонить перестали — окно ушло само.
ring false
for _ in $(seq 10); do top | grep -q RingActivity || break; sleep 1; done
if top | grep -q RingActivity; then echo "Окно вызова осталось"; exit 1; fi
adb logcat -d > android-shots/log.txt
if crashed android-shots/log.txt; then grep -A20 "FATAL EXCEPTION" android-shots/log.txt; exit 1; fi
started="$(grep -cE "Start proc [0-9]+:$package/" android-shots/log.txt)"
[ "$started" = 3 ] || { echo "Приложение запускалось $started раза вместо трёх"; exit 1; }
echo "Приложение работает"
