"""Собирает latest.json, по которому приложение узнаёт о новой версии."""

import json
import os
import sys
from datetime import datetime, timezone
from pathlib import Path

files = Path(sys.argv[1])
tag = os.environ["GITHUB_REF_NAME"]
base = f"https://github.com/{os.environ['GITHUB_REPOSITORY']}/releases/download/{tag}"

# Ключ платформы → окончание файла. Первое слово ключа читает приложение, остальное — тип пакета.
PACKAGES = {
    "linux-x86_64-appimage": ".AppImage",
    "linux-x86_64-deb": ".deb",
    "linux-x86_64-rpm": ".rpm",
    "windows-x86_64-nsis": "-setup.exe",
    "darwin-aarch64": ".app.tar.gz",
}
APKS = {
    "android-aarch64": "_android-arm64.apk",
    "android-arm": "_android-armv7.apk",
    "android-x86_64": "_android-x86_64.apk",
}


def one(ending: str) -> Path:
    found = [path for path in files.iterdir() if path.name.endswith(ending)]
    if len(found) != 1:
        sys.exit(f"ожидался один файл *{ending}, а нашлось: {[p.name for p in found]}")
    return found[0]


platforms = {}
for key, ending in PACKAGES.items():
    package = one(ending)
    signature = package.with_name(package.name + ".sig").read_text().strip()
    platforms[key] = {"url": f"{base}/{package.name}", "signature": signature}
for key, ending in APKS.items():
    # Подпись APK проверяет сам Android, но пустое поле обязано быть: описание читают все.
    platforms[key] = {"url": f"{base}/{one(ending).name}", "signature": ""}

manifest = {
    "version": tag.removeprefix("v"),
    "notes": "",
    "pub_date": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "platforms": platforms,
}
(files / "latest.json").write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n")
