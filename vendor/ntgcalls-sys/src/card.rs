//! P2Call: как видеокарте сжимать видео. Библиотека зовёт это вместо того, что решила бы сама; как
//! так вышло, рассказывает `RENAMED` в `build.rs`.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::SeqCst};

type Name = [AtomicU8; 5];

/// Формат, который пробуем первым.
#[cfg_attr(target_env = "msvc", unsafe(export_name = "?kH26xCodecName@webrtc@@3QBDB"))]
#[cfg_attr(not(target_env = "msvc"), unsafe(export_name = "_ZN6webrtc14kH26xCodecNameE"))]
static NAME: Name = [
    AtomicU8::new(b'H'),
    AtomicU8::new(b'2'),
    AtomicU8::new(b'6'),
    AtomicU8::new(b'4'),
    AtomicU8::new(0),
];

/// Действует на дорожки, которые зададут после этого. Если H265 видеокарта не умеет, останется
/// H264.
pub fn prefer_h265(on: bool) {
    NAME[3].store(if on { b'5' } else { b'4' }, SeqCst);
}

unsafe extern "C" {
    fn avcodec_open2(context: *mut Context, codec: *const Codec, options: *mut c_void) -> c_int;
    fn avcodec_send_frame(context: *mut Context, frame: *const c_void) -> c_int;
    fn av_opt_set_int(object: *mut Context, name: *const c_char, value: i64, flags: c_int)
    -> c_int;
    fn av_opt_get_int(
        object: *mut Context,
        name: *const c_char,
        flags: c_int,
        value: *mut i64,
    ) -> c_int;
}

/// Искать и среди настроек самого кодировщика.
const CHILDREN: c_int = 1;

/// Начало `AVCodec` из FFmpeg.
#[repr(C)]
struct Codec {
    name: *const c_char,
}

/// Начало `AVCodecContext` из FFmpeg.
#[repr(C)]
struct Context {
    class: *const c_void,
    log_level: c_int,
    kind: c_int,
    codec: *const Codec,
}

/// Имя кодировщика, например `h264_vaapi`.
unsafe fn name<'a>(codec: *const Codec) -> &'a [u8] {
    // SAFETY: кодировщики FFmpeg и их имена — постоянные.
    unsafe { codec.as_ref() }
        .filter(|codec| !codec.name.is_null())
        .map_or(&[], |codec| unsafe { CStr::from_ptr(codec.name) }.to_bytes())
}

/// Видеокарты Intel сжимают двумя способами: обычным и экономным. На новых есть только второй, а
/// свободный драйвер из Debian и Ubuntu и на прежних оставил только его. Библиотека просит первый,
/// поэтому после отказа просим другой и запоминаем, какой подошёл: для H264 и для H265.
static ECONOMY: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];

/// # Safety
/// Зовёт библиотека, как настоящую `avcodec_open2`.
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
unsafe extern "C" fn avcodec_openP(
    context: *mut Context,
    codec: *const Codec,
    options: *mut c_void,
) -> c_int {
    // SAFETY: всё это дала библиотека, и оно живёт до её вызова.
    unsafe {
        let name = name(codec);
        let economy = match name {
            b"h264_vaapi" => Some(&ECONOMY[0]),
            b"hevc_vaapi" => Some(&ECONOMY[1]),
            _ => None,
        };
        if let Some(economy) = economy {
            av_opt_set_int(context, c"low_power".as_ptr(), economy.load(SeqCst).into(), CHILDREN);
        }
        if is_h265(name) {
            thin_out(context, true);
        }
        let result = avcodec_open2(context, codec, options);
        if let Some(economy) = economy.filter(|_| result < 0) {
            economy.fetch_not(SeqCst);
        }
        result
    }
}

/// # Safety
/// Зовёт библиотека, как настоящую `avcodec_send_frame`.
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
unsafe extern "C" fn avcodec_send_framP(context: *mut Context, frame: *const c_void) -> c_int {
    // SAFETY: как и выше.
    unsafe {
        if is_h265(name((*context).codec)) {
            thin_out(context, false);
        }
        avcodec_send_frame(context, frame)
    }
}

fn is_h265(name: &[u8]) -> bool {
    name.starts_with(b"hevc_")
}

/// Кто сжимает и какую скорость мы ему поставили. Сжатий бывает два-три сразу.
static SPEEDS: Mutex<Vec<(usize, i64)>> = Mutex::new(Vec::new());
const KNOWN: usize = 8;

/// Скорость H265: столько процентов от той, что библиотека отвела бы H264. Картинка та же.
const SHARE: i64 = 60;

/// Библиотека меняет скорость на ходу, а нашу поправку не знает: узнаём своё число.
unsafe fn thin_out(context: *mut Context, fresh: bool) {
    let mut now = 0;
    // SAFETY: настройки `b`, `maxrate` и `bufsize` есть у любого кодировщика.
    if unsafe { av_opt_get_int(context, c"b".as_ptr(), 0, &mut now) } < 0 {
        return;
    }
    let Ok(mut speeds) = SPEEDS.lock() else { return };
    let place = speeds.iter().position(|(known, _)| *known == context as usize);
    if !fresh && place.is_some_and(|place| speeds[place].1 == now) {
        return;
    }
    let speed = now * SHARE / 100;
    if let Some(place) = place {
        speeds.remove(place);
    } else if speeds.len() == KNOWN {
        speeds.remove(0);
    }
    speeds.push((context as usize, speed));
    for name in [c"b", c"maxrate", c"bufsize"] {
        // SAFETY: как и выше.
        unsafe { av_opt_set_int(context, name.as_ptr(), speed, 0) };
    }
}
