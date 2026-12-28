use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha2::{Digest, Sha256};

/// P2Call: архив правим один раз, когда скачали. Меняется правка — меняйте и это имя, иначе
/// останется прежний архив: папка сборки переживает и обновления, и кэш на GitHub.
const PATCH: &str = "card";

fn shared_name() -> Option<&'static str> {
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let libc = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    match (os.as_str(), arch.as_str(), libc.as_str()) {
        ("linux", "x86_64", "musl") => Some("muslinux-x86_64"),
        ("linux", "aarch64", "musl") => Some("muslinux-arm64"),
        ("linux", "x86_64", _) => Some("linux-x86_64"),
        ("linux", "aarch64", _) => Some("linux-arm64"),
        ("macos", _, _) => Some("macos-arm64"),
        ("windows", "x86_64", _) => Some("windows-x86_64"),
        _ => None,
    }
}

/// P2Call: архивы выпуска v4.0.0-rc03. Они же названы в подписанном описании его сборки
/// (ntgcalls.intoto.jsonl): подменить библиотеку незаметно не выйдет.
fn checksum(name: &str) -> &'static str {
    match name {
        "linux-x86_64" => "0e0be2642d291d7f60127dcd544e02de3aa73102c973cd1fecc131309ef1b3c6",
        "linux-arm64" => "99ae665c9ed814fc033bb90357e0f348111149caac2f0a5274bc59cfea6c4f8f",
        "macos-arm64" => "5058b83302effe8574c295215e42c9bab01d4d8b24abea44d5568692a03eb518",
        "windows-x86_64" => "0a3e6d747005e4602a70c1e85be636b17af6de2ad27041875594dc43d0c91a31",
        _ => panic!("no known checksum for {name}"),
    }
}

fn download_lib(out: &PathBuf) -> PathBuf {
    let name = shared_name().expect("unsupported target platform");
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let base = env::var("NTGCALLS_RELEASE_BASE")
        .unwrap_or_else(|_| "https://github.com/pytgcalls/ntgcalls/releases/download".into());
    let url = format!("{base}/v{version}/ntgcalls.{name}-static_libs.zip");
    let dir = out.join(format!("ntgcalls-lib-{PATCH}"));
    if !dir.join("lib").exists() {
        let bytes = ureq::get(&url)
            .call()
            .unwrap_or_else(|e| panic!("failed to fetch {url}: {e}"))
            .into_body()
            .into_with_config()
            .limit(u64::MAX)
            .read_to_vec()
            .expect("read release body");
        let sum: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(sum, checksum(name), "{url} is not the file we trust");
        let reader = std::io::Cursor::new(bytes);
        let mut zip = zip::ZipArchive::new(reader).expect("open zip");
        let draft = out.join("ntgcalls-draft");
        let _ = fs::remove_dir_all(&draft);
        zip.extract(&draft).expect("extract zip");
        let windows = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
        let lib = draft.join("lib").join(if windows { "ntgcalls.lib" } else { "libntgcalls.a" });
        let mut archive = fs::read(&lib).expect("read library");
        own_names_inside(&mut archive);
        fs::write(&lib, archive).expect("write library");
        // Готовая папка появляется под своим именем только целиком.
        fs::rename(&draft, &dir).unwrap();
    }
    dir.join("lib")
}

/// P2Call: что библиотека решает сама, а нам надо по-другому. Она собрана заранее, поэтому в одном
/// её файле меняем имя, по которому она что-то берёт, на своё той же длины; за ним стоит `card.rs`.
/// Имена: файл, прежнее, новое.
const RENAMED: [(&str, &[u8], &[u8]); 3] = [
    // Что сжимать в первую очередь: H265 или H264.
    ("outgoing_video_channel.cpp.o", b"kH265CodecName", b"kH26xCodecName"),
    // Как открыть видеокарту и как отдать ей кадр.
    ("hardware_encoder.cpp.o", b"avcodec_open2\0", b"avcodec_openP\0"),
    ("hardware_encoder.cpp.o", b"avcodec_send_frame\0", b"avcodec_send_framP\0"),
];

fn own_names_inside(archive: &mut [u8]) {
    let number = |bytes: &[u8]| -> usize {
        std::str::from_utf8(bytes).unwrap().trim().parse().expect("number in the archive")
    };
    assert!(archive.starts_with(b"!<arch>\n"), "not a static library");
    let (mut at, mut long_names, mut changed) = (8, 0..0, [0; RENAMED.len()]);
    while at + 60 <= archive.len() {
        let name = String::from_utf8_lossy(&archive[at..at + 16]).trim_end().to_owned();
        let body = at + 60;
        let end = body + number(&archive[at + 48..at + 58]);
        at = end + end % 2;
        // Длинное имя лежит в начале самого файла (Mac) или в общем списке (Linux и Windows).
        let name = if name == "//" {
            long_names = body..end;
            continue;
        } else if let Some(long) = name.strip_prefix("#1/") {
            &archive[body..body + number(long.as_bytes())]
        } else if let Some(from) = name.strip_prefix('/').filter(|from| !from.is_empty()) {
            let names = &archive[long_names.clone()][number(from.as_bytes())..];
            names.split(|byte| matches!(byte, 0 | b'\n')).next().unwrap()
        } else {
            name.as_bytes()
        };
        let name = String::from_utf8_lossy(name).into_owned();
        for ((place, from, to), changed) in RENAMED.iter().zip(&mut changed) {
            if !name.contains(place) {
                continue;
            }
            for start in body..end - from.len() {
                if archive[start..].starts_with(from) {
                    archive[start..start + to.len()].copy_from_slice(to);
                    *changed += 1;
                }
            }
        }
    }
    assert_eq!(changed, [1; RENAMED.len()], "the library inside is not what we expect");
}

fn lib_dir() -> PathBuf {
    if let Ok(dir) = env::var("NTGCALLS_LIB_DIR") {
        return PathBuf::from(dir);
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios") {
        // P2Call: готовой сборки для iPhone у авторов нет.
        println!("cargo:warning=set NTGCALLS_LIB_DIR to the output of vendor/ntgcalls-ios/build.sh");
    }
    let local = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../static-output/lib");
    if local.exists() {
        return local;
    }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let dir = download_lib(&out);
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        return own_names(&dir, &out);
    }
    dir
}

/// P2Call: внутри архива лежат свои копии glib, X11, xcb, drm и gbm. Под обычными именами они
/// подменили бы системные библиотеки у GTK и WebKit, и те падали бы на половине чужих функций:
/// например, при открытии окна выбора файла. Поэтому у копий здесь собственные имена.
fn own_names(dir: &Path, out: &Path) -> PathBuf {
    const LIB: &str = "libntgcalls.a";
    let ours = out.join(format!("own-names-{PATCH}"));
    if ours.join(LIB).exists() {
        return ours;
    }
    let listed = Command::new("nm")
        .args(["--defined-only", "--extern-only", "--format=posix"])
        .arg(dir.join(LIB))
        .stderr(Stdio::null())
        .output()
        .expect("nm from binutils is required");
    let names: BTreeSet<&str> = std::str::from_utf8(&listed.stdout)
        .expect("symbol names")
        .lines()
        .filter_map(|line| line.split(' ').next())
        .filter(|name| is_system(name))
        .collect();
    assert!(names.contains("g_object_new"), "no glib inside {LIB}: is renaming still needed?");
    let map: String = names.iter().map(|name| format!("{name} ntgcalls_{name}\n")).collect();
    fs::create_dir_all(&ours).unwrap();
    fs::write(ours.join("names"), map).unwrap();
    // Готовый архив появляется под своим именем только целиком.
    let draft = ours.join("draft.a");
    let done = Command::new("objcopy")
        .arg(format!("--redefine-syms={}", ours.join("names").display()))
        .args([dir.join(LIB), draft.clone()])
        .status()
        .expect("objcopy from binutils is required");
    assert!(done.success(), "objcopy failed");
    fs::rename(draft, ours.join(LIB)).unwrap();
    ours
}

fn is_system(name: &str) -> bool {
    let bare = name.trim_start_matches('_');
    let x11 = bare.strip_prefix('X').and_then(|rest| rest.chars().next());
    ["g_", "gio_", "glib_", "gobject_", "gxdp_", "xcb_", "gbm_", "drm"]
        .iter()
        .any(|prefix| bare.starts_with(prefix))
        // X509_… и X25519 — это шифрование, а не X11.
        || x11.is_some_and(|next| next.is_ascii_alphabetic())
}

#[cfg(target_env = "gnu")]
fn host_glibc_ge_234() -> bool {
    use std::ffi::CStr;
    use std::os::raw::c_char;
    unsafe extern "C" {
        fn gnu_get_libc_version() -> *const c_char;
    }
    let raw = unsafe { CStr::from_ptr(gnu_get_libc_version()) };
    let ver = raw.to_string_lossy();
    let mut parts = ver.split('.');
    let major: u32 = parts.next().and_then(|x| x.trim().parse().ok()).unwrap_or(0);
    let minor: u32 = parts.next().and_then(|x| x.trim().parse().ok()).unwrap_or(0);
    major > 2 || (major == 2 && minor >= 34)
}

#[cfg(not(target_env = "gnu"))]
fn host_glibc_ge_234() -> bool {
    false
}

fn main() {
    println!("cargo:rustc-check-cfg=cfg(glibc_resolv_compat)");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux")
        && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu")
        && host_glibc_ge_234()
    {
        println!("cargo:rustc-cfg=glibc_resolv_compat");
    }

    let dir = lib_dir();
    println!("cargo:rerun-if-env-changed=NTGCALLS_LIB_DIR");
    println!("cargo:rerun-if-env-changed=NTGCALLS_DYLIB");
    println!("cargo:rustc-link-search=native={}", dir.display());

    if env::var("NTGCALLS_DYLIB").is_ok() {
        println!("cargo:rustc-link-lib=dylib=ntgcalls");
        println!("cargo:rustc-link-arg=-Wl,-rpath,{}", dir.display());
        println!("cargo:rustc-link-arg=-Wl,--allow-shlib-undefined");
        return;
    }

    println!("cargo:rustc-link-lib=static=ntgcalls");

    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("linux") => {
            for lib in ["stdc++", "m", "z", "resolv"] {
                println!("cargo:rustc-link-lib=dylib={lib}");
            }
        }
        Ok("macos") => {
            println!("cargo:rustc-link-lib=dylib=c++");
            println!("cargo:rustc-link-lib=dylib=z");
            println!("cargo:rustc-link-lib=dylib=bz2");
            for framework in [
                "Foundation", "CoreFoundation", "AppKit", "AudioToolbox", "AVFoundation",
                "CoreAudio", "CoreGraphics", "CoreImage", "CoreMedia", "CoreVideo",
                "IOSurface", "ScreenCaptureKit", "VideoToolbox",
            ] {
                println!("cargo:rustc-link-lib=framework={framework}");
            }
        }
        Ok("ios") => {
            for lib in ["c++", "z", "bz2", "iconv"] {
                println!("cargo:rustc-link-lib=dylib={lib}");
            }
            for framework in [
                "Foundation", "CoreFoundation", "UIKit", "AudioToolbox", "AVFoundation",
                "CoreAudio", "CoreGraphics", "CoreImage", "CoreMedia", "CoreVideo",
                "IOSurface", "Metal", "QuartzCore", "VideoToolbox",
            ] {
                println!("cargo:rustc-link-lib=framework={framework}");
            }
        }
        Ok("windows") => {
            for lib in [
                "winmm", "ws2_32", "strmiids", "dmoguids", "iphlpapi", "msdmo",
                "secur32", "wmcodecdspuuid", "d3d11", "dxgi", "dwmapi", "shcore",
                "bcrypt", "ntdll", "crypt32", "userenv", "gdi32", "user32",
                "shell32", "shlwapi",
            ] {
                println!("cargo:rustc-link-lib=dylib={lib}");
            }
        }
        _ => {}
    }
}
