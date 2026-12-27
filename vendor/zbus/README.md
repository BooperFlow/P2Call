Копия крейта [zbus 5.19.0](https://github.com/z-galaxy/zbus) (MIT) с исправлением уязвимости
[RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724): одно сообщение с незнакомым
полем в заголовке обрывало приложению связь с рабочим столом Linux.

Авторы исправили её только в zbus 6.9, а Tauri пока требует пятую версию. Поэтому здесь по
стандарту D-Bus пропускается всё незнакомое:

- поля заголовка — `src/message/unknown.rs`, `src/message/fields.rs`;
- флаги — `src/message/header.rs`;
- типы сообщений — `src/connection/socket/mod.rs`.

Проверка — `crates/core/tests/bus.rs`. `cargo audit` смотрит только на крейты из реестра, поэтому о новых
уязвимостях пятой серии эта копия сама не предупредит: сверяйтесь с
[их списком](https://rustsec.org/packages/zbus.html). Копию убрать, когда Tauri перейдёт на zbus 6.9 или новее.
