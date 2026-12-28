Копия крейта [ntgcalls-sys 4.0.0-rc03](https://github.com/pytgcalls/ntgcalls) (LGPL-3.0). Изменён только `build.rs`:
на Linux библиотеки, которые лежат внутри готового архива (glib, X11, xcb, drm, gbm), получают собственные имена,
чтобы не подменять системные. Подробности — в комментарии у `own_names`.

Ещё на Linux, macOS и Windows мы решаем за библиотеку, как видеокарте сжимать видео: смотрите `RENAMED` в
`build.rs` и `src/card.rs`.
