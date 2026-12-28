"""Помечает библиотеки, собранные для iPhone, как собранные для его симулятора на Mac.

Процессор у них один, отличается только пометка в каждом файле, а WebRTC для симулятора никто готовым
не выкладывает. Нужно это лишь для проверки, что приложение запускается. Людям такое не попадает.
Вызов: ios-simulator.py папка-с-библиотеками куда-положить
"""

import struct
import sys
from pathlib import Path

MAGIC, OBJECT = b"!<arch>\n", 0xFEEDFACF
BUILD_VERSION, PHONE, SIMULATOR = 0x32, 2, 7
# Прежняя пометка короче новой и бывает только у iPhone. На её место ставим номер исходников, на
# который компоновщик не смотрит: файл без пометки он принимает.
OLD_VERSION, SOURCE_VERSION = 0x25, 0x2A


def mark(data: bytearray, start: int) -> int:
    """Правит один объектный файл и говорит, сколько пометок нашлось."""
    if struct.unpack_from("<I", data, start)[0] != OBJECT:
        return 0
    commands, at, found = struct.unpack_from("<I", data, start + 16)[0], start + 32, 0
    for _ in range(commands):
        kind, size, platform = struct.unpack_from("<III", data, at)
        if kind == BUILD_VERSION and platform == PHONE:
            struct.pack_into("<I", data, at + 8, SIMULATOR)
            found += 1
        elif kind == OLD_VERSION and size == 16:
            struct.pack_into("<IIQ", data, at, SOURCE_VERSION, 16, 0)
            found += 1
        at += size
    return found


source, target = map(Path, sys.argv[1:])
target.mkdir(parents=True, exist_ok=True)
for library in sorted(source.glob("*.a")):
    data = bytearray(library.read_bytes())
    # Библиотека бывает завёрнута в общий файл для разных процессоров, хотя процессор там один.
    if data.startswith(b"\xca\xfe\xba\xbe") and data[4:8] == b"\0\0\0\1":
        start, size = struct.unpack_from(">II", data, 16)
        data = data[start : start + size]
    if not data.startswith(MAGIC):
        sys.exit(f"{library.name}: это не библиотека")
    at, found = len(MAGIC), 0
    while at + 60 <= len(data):
        name, size = data[at : at + 16].decode().strip(), int(data[at + 48 : at + 58])
        body = at + 60
        # Длинное имя лежит перед самим файлом.
        skip = int(name[3:]) if name.startswith("#1/") else 0
        if size - skip >= 32:
            found += mark(data, body + skip)
        at = body + size + size % 2
    (target / library.name).write_bytes(data)
    print(library.name, found)
