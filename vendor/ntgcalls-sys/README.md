Копия крейта [ntgcalls-sys 4.0.0-rc03](https://github.com/pytgcalls/ntgcalls) (LGPL-3.0). Изменён только `build.rs`:
на Linux библиотеки, которые лежат внутри готового архива (glib, X11, xcb, drm, gbm), получают собственные имена,
чтобы не подменять системные. Подробности — в комментарии у `own_names`.

Ещё на Linux, macOS и Windows библиотека выбирает H264 раньше H265: смотрите `prefer_h264`.
