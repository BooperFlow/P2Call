Исправлена ошибка, из-за которой в окне звонка копились одинаковые плитки участников: каждый раз, когда вы уходили в другой чат и возвращались, добавлялись новые.

Если вы обновляетесь с 0.1.0, прочитайте и [что нового в 0.2.0](https://github.com/BooperFlow/P2Call/releases/tag/v0.2.0): владельцу базы нужно ещё раз выполнить в Supabase [файл базы](https://github.com/BooperFlow/P2Call/blob/main/supabase/migrations/20261225000000_p2call.sql). Если это уже сделано для 0.2.0, повторять не нужно.

Проект новый, возможны ошибки: о них можно написать в [Issues](https://github.com/BooperFlow/P2Call/issues).

### Что скачать

| Система | Файл |
| --- | --- |
| Windows 10 и 11 | `…-setup.exe` |
| Debian, Ubuntu | `.deb` |
| Fedora | `.rpm` |
| Другой Linux | `.AppImage` |
| Android 8 и новее | `…android-arm64.apk`, для старых телефонов `…android-armv7.apk` |

При первом запуске понадобится код подключения от владельца сервера. Как поднять свой сервер, написано в [README](https://github.com/BooperFlow/P2Call#первый-запуск).

`SHA256SUMS` содержит контрольные суммы, `latest.json` нужен автообновлению.
