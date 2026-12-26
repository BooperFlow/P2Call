fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|kind| kind == "msvc") {
        // Главному потоку Windows даёт в восемь раз меньше места, чем Linux.
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        // По этой карте место из записи о вылете превращается в имя функции. Проверки собирают
        // программу дважды сразу и мешали бы друг другу её писать, а нужна она только выпуску.
        let release = std::env::var("PROFILE").is_ok_and(|kind| kind == "release");
        if let Some(out) = std::env::var("OUT_DIR").ok().filter(|_| release) {
            println!("cargo:rustc-link-arg-bins=/MAP:{out}\\p2call.map");
        }
    }
    tauri_build::build();
}
