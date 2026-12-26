fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|kind| kind == "msvc") {
        // Главному потоку Windows даёт в восемь раз меньше места, чем Linux.
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        // По этой карте место из записи о вылете превращается в имя функции.
        if let Ok(out) = std::env::var("OUT_DIR") {
            println!("cargo:rustc-link-arg-bins=/MAP:{out}\\p2call.map");
        }
    }
    tauri_build::build();
}
