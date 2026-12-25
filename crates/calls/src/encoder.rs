//! Программный кодировщик H.264 на всех ядрах.
//!
//! Если видеокарта сжимать не умеет, библиотека берёт OpenH264, но просит у него кадр одним
//! куском, а куски и есть то, что он раздаёт потокам. Одно ядро Full HD с 60 кадрами в секунду
//! не тянет. Настройки этой библиотека наружу не выводит, поэтому поправляем её просьбу на входе в
//! кодировщик: таблица его методов описана в `codec_api.h` и для C, и для C++ одинаково.
//!
//! Прежде чем что-то менять, сверяем устройство параметров по их известным значениям. Не сошлось —
//! всё остаётся как было: стрим работает, только медленнее.

use std::ffi::{c_int, c_void};
use std::sync::Once;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::{ptr, thread};

const LAYERS: usize = 4;
/// Больше потоков OpenH264 не берёт.
const THREADS: usize = 4;
/// Мелкой картинке хватает одного ядра, а деление портит сжатие.
const LARGE: i64 = 1000 * 700;

/// Начало `SEncParamExt`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    usage: c_int,
    width: c_int,
    height: c_int,
    bitrate: c_int,
    rate_control: c_int,
    fps: f32,
    temporal: c_int,
    layers: c_int,
    layer: [Layer; LAYERS],
    complexity: c_int,
    intra_period: u32,
    references: c_int,
    ids: c_int,
    flags: [bool; 3],
    padding: c_int,
    entropy: c_int,
    skip: bool,
    max_bitrate: c_int,
    max_qp: c_int,
    min_qp: c_int,
    max_nal: u32,
    long_term: bool,
    long_term_count: c_int,
    long_term_period: u32,
    threads: u16,
    balanced: bool,
    loop_filter: c_int,
    filter_alpha: c_int,
    filter_beta: c_int,
    denoise: bool,
    background: bool,
    adaptive: bool,
    cropping: bool,
    scene_change: bool,
    /// Запас на поля, которые добавят новые версии: кодировщик заполняет структуру целиком.
    rest: [u8; 256],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Layer {
    width: c_int,
    height: c_int,
    fps: f32,
    bitrate: c_int,
    max_bitrate: c_int,
    profile: c_int,
    level: c_int,
    qp: c_int,
    slice_mode: c_int,
    slices: u32,
    slice_blocks: [u32; 35],
    slice_size: u32,
    colors: [u8; 8],
    aspect: c_int,
    aspect_size: [u16; 2],
}

type Create = unsafe extern "C" fn(*mut *mut *const Methods) -> c_int;
type Initialize = unsafe extern "C" fn(*mut c_void, *mut Params) -> c_int;

unsafe extern "C" {
    fn WelsCreateSVCEncoder(encoder: *mut *mut *const Methods) -> c_int;
    fn WelsDestroySVCEncoder(encoder: *mut *const Methods);
}

/// Начало таблицы методов `ISVCEncoder`.
#[repr(C)]
struct Methods {
    initialize: *const c_void,
    initialize_ext: Initialize,
    defaults: unsafe extern "C" fn(*mut c_void, *mut Params) -> c_int,
}

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

/// Включает сжатие на всех ядрах; повторные вызовы ничего не делают.
pub(crate) fn use_all_cores() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: таблица методов живёт всё время работы программы, а менять её пока некому
        // помешать: кодировщики появляются только вместе с разговорами, то есть позже.
        if !unsafe { install(WelsCreateSVCEncoder) } {
            tracing::warn!("OpenH264 незнакомой версии: сжатие видео пойдёт на одном ядре");
        }
    });
}

unsafe fn install(create: Create) -> bool {
    let mut encoder: *mut *const Methods = ptr::null_mut();
    unsafe {
        if create(&mut encoder) != 0 || encoder.is_null() {
            return false;
        }
        let methods = *encoder;
        let mut params: Params = std::mem::zeroed();
        params.rest.fill(0xA5);
        let known = ((*methods).defaults)(encoder.cast(), &mut params) == 0 && familiar(&params);
        WelsDestroySVCEncoder(encoder);
        if !known {
            return false;
        }
        let slot = (&raw const (*methods).initialize_ext).cast_mut();
        ORIGINAL.store(slot.read() as usize, Relaxed);
        memory::write(slot, split_and_initialize)
    }
}

/// Совпадает ли устройство параметров с тем, что описано здесь.
fn familiar(params: &Params) -> bool {
    let layers = params.layer.iter().all(|layer| {
        layer.fps == params.fps
            && layer.slice_mode == 0
            && layer.slices == 0
            && layer.slice_size == 1500
    });
    layers
        && (params.layers, params.temporal, params.complexity) == (1, 1, 0)
        && (params.max_qp, params.min_qp, params.long_term_period) == (51, 0, 30)
        && (params.threads, params.balanced, params.loop_filter) == (1, true, 0)
        && [params.background, params.adaptive, params.cropping, params.scene_change] == [true; 4]
        && !params.denoise
        && params.rest.ends_with(&[0xA5; 200])
}

/// Встаёт на место `InitializeExt`: делит крупный кадр на куски по числу потоков.
unsafe extern "C" fn split_and_initialize(encoder: *mut c_void, params: *mut Params) -> c_int {
    // SAFETY: сюда попадает только адрес, который лежал в таблице методов.
    let original: Initialize = unsafe { std::mem::transmute(ORIGINAL.load(Relaxed)) };
    let Some(asked) = (unsafe { params.as_mut() }) else {
        return unsafe { original(encoder, params) };
    };
    let threads = thread::available_parallelism().map_or(1, usize::from).min(THREADS);
    let large = i64::from(asked.width) * i64::from(asked.height) >= LARGE;
    // Режим 1 — заданное число кусков; в других библиотека режет кадр по размеру пакета.
    if large && threads > 1 && asked.threads == 1 && asked.layer[0].slice_mode == 1 {
        asked.threads = threads as u16;
        asked.layer[0].slices = threads as u32;
        // Предварительный разбор кадра идёт в один поток и для движения почти ничего не даёт.
        asked.adaptive = false;
        asked.background = false;
        asked.scene_change = false;
        // Тесно в канале — пусть картинка мутнеет, но кадры не пропадают.
        asked.skip = false;
    }
    unsafe { original(encoder, params) }
}

mod memory {
    use super::Initialize;

    /// Записывает адрес в память, которую система держит только для чтения.
    #[cfg(unix)]
    pub(super) unsafe fn write(slot: *mut Initialize, value: Initialize) -> bool {
        unsafe {
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            // Адрес выровнен, поэтому на границу двух страниц не попадает.
            let start = (slot as usize & !(page - 1)) as *mut libc::c_void;
            if libc::mprotect(start, page, libc::PROT_READ | libc::PROT_WRITE) != 0 {
                return false;
            }
            slot.write(value);
            libc::mprotect(start, page, libc::PROT_READ);
        }
        true
    }

    #[cfg(windows)]
    pub(super) unsafe fn write(slot: *mut Initialize, value: Initialize) -> bool {
        use windows::Win32::System::Memory::{
            PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualProtect,
        };
        let size = size_of::<Initialize>();
        let mut before = PAGE_PROTECTION_FLAGS::default();
        unsafe {
            if VirtualProtect(slot.cast(), size, PAGE_READWRITE, &mut before).is_err() {
                return false;
            }
            slot.write(value);
            let _ = VirtualProtect(slot.cast(), size, before, &mut before);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_is_the_one_we_know() {
        use_all_cores();
        assert_ne!(ORIGINAL.load(Relaxed), 0, "параметры OpenH264 устроены иначе");
        // Второй раз настройку встречает уже наша функция: она на месте.
        let mut encoder: *mut *const Methods = ptr::null_mut();
        unsafe {
            assert_eq!(WelsCreateSVCEncoder(&mut encoder), 0);
            let current = (**encoder).initialize_ext as usize;
            assert_eq!(current, split_and_initialize as *const () as usize);
            WelsDestroySVCEncoder(encoder);
        }
    }
}
