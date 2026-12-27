//! Записи о вылетах: что за ошибка и в какой библиотеке, чтобы её можно было найти и исправить.
//!
//! Они лежат в файле рядом с данными и сами никуда не уходят. Имён, адресов и переписки в них нет:
//! только коды, названия библиотек и места в коде.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;

const NAME: &str = "crashes.txt";
/// Старые записи после этого не нужны: в них те же ошибки.
const LONGEST: u64 = 64 * 1024;

static PLACE: OnceLock<PathBuf> = OnceLock::new();
/// Открыт заранее: после вылета просить у системы новую память уже нельзя.
static FILE: OnceLock<File> = OnceLock::new();
/// Чем приложение занималось последним.
static STEP: Mutex<&str> = Mutex::new("запуск");

/// Запоминает, что начали делать: по этому видно, на чём случился вылет.
pub fn step(name: &'static str) {
    *STEP.lock() = name;
}

/// Снимок памяти после вылета система положила бы на диск, а в памяти — ключи и переписка. Для
/// поиска ошибки хватает нашей записи.
#[cfg(target_os = "linux")]
pub fn keep_memory() {
    let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: система только читает переданное.
    if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &none) } != 0 {
        tracing::warn!("снимки памяти не отключились: {}", std::io::Error::last_os_error());
    }
}

/// Начинает записывать вылеты в папку данных.
pub fn watch(dir: &Path) {
    let place = dir.join(NAME);
    let opened = std::fs::create_dir_all(dir).and_then(|()| {
        if std::fs::metadata(&place).is_ok_and(|about| about.len() > LONGEST) {
            std::fs::remove_file(&place)?;
        }
        OpenOptions::new().create(true).append(true).open(&place)
    });
    match opened {
        Ok(file) => {
            let _ = PLACE.set(place);
            if FILE.set(file).is_err() {
                return;
            }
        }
        Err(error) => return tracing::warn!("записывать вылеты некуда: {error}"),
    }
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |about| {
        on_panic(about);
        usual(about);
    }));
    #[cfg(windows)]
    native::watch();
}

/// Все записи; пусто — вылетов не было.
pub fn report() -> String {
    let read = PLACE.get().map(std::fs::read);
    String::from_utf8_lossy(&read.and_then(Result::ok).unwrap_or_default()).into_owned()
}

/// Забывает записи.
pub fn forget() -> std::io::Result<()> {
    let Some(place) = PLACE.get() else { return Ok(()) };
    // Стереть через файл, открытый на дозапись, Windows не даёт.
    OpenOptions::new().write(true).open(place)?.set_len(0)
}

/// Собирает запись без новой памяти: лишнее просто не помещается.
struct Line {
    text: [u8; 2048],
    length: usize,
}

impl Line {
    fn new() -> Self {
        let mut line = Self { text: [0; 2048], length: 0 };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
        let step = STEP.try_lock().map_or("?", |step| *step);
        let _ = write!(line, "{now} P2Call {} [{step}] ", env!("CARGO_PKG_VERSION"));
        line
    }

    fn save(mut self) {
        self.length = self.length.min(self.text.len() - 1);
        self.text[self.length] = b'\n';
        if let Some(mut file) = FILE.get() {
            let _ = file.write_all(&self.text[..=self.length]);
            let _ = file.sync_data();
        }
    }
}

impl Write for Line {
    fn write(&mut self, part: &[u8]) -> std::io::Result<usize> {
        let fits = part.len().min(self.text.len() - self.length);
        self.text[self.length..self.length + fits].copy_from_slice(&part[..fits]);
        self.length += fits;
        Ok(fits)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn on_panic(about: &PanicHookInfo) {
    let mut line = Line::new();
    if let Some(place) = about.location() {
        // Путь к исходникам с машины сборки ни к чему: хватает имени файла.
        let file = place.file().rsplit(['/', '\\']).next().unwrap_or_default();
        let _ = write!(line, "{file}:{}", place.line());
    }
    // Слова, собранные на ходу, могли бы содержать личное, поэтому берём только постоянные.
    if let Some(words) = about.payload().downcast_ref::<&'static str>() {
        let _ = write!(line, " {words}");
    }
    line.save();
}

#[cfg(windows)]
mod native {
    use std::ffi::{c_int, c_void};
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::Diagnostics::Debug::{
        EXCEPTION_POINTERS, RtlCaptureStackBackTrace, SetUnhandledExceptionFilter,
    };
    use windows::Win32::System::ErrorReporting::{WER_FAULT_REPORTING_FLAG_NOHEAP, WerSetFlags};
    use windows::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    use windows::core::PCWSTR;

    use super::Line;

    /// Закончить на этом. Иначе Windows сняла бы копию памяти, а в ней ключи и переписка, и
    /// предложила отправить её в Microsoft.
    const FINISH: i32 = 1;
    const ABORT: c_int = 22;

    unsafe extern "C" {
        fn signal(number: c_int, handler: extern "C" fn(c_int)) -> usize;
    }

    pub(super) fn watch() {
        // SAFETY: обе функции живут всё время программы.
        unsafe {
            SetUnhandledExceptionFilter(Some(on_crash));
            signal(ABORT, on_abort);
            // Бывают вылеты, которые до нас не доходят: пусть хотя бы копия памяти в отчёт не войдёт.
            if let Err(error) = WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP) {
                tracing::warn!("отчёты Windows: {error}");
            }
        }
    }

    /// Вылет один, а поводов записать его бывает два.
    fn first() -> bool {
        static SEEN: AtomicBool = AtomicBool::new(false);
        !SEEN.swap(true, Relaxed)
    }

    unsafe extern "system" fn on_crash(about: *const EXCEPTION_POINTERS) -> i32 {
        if first() {
            let mut line = Line::new();
            // SAFETY: система передаёт описание ошибки, которое живёт до конца вызова.
            let record = unsafe { about.as_ref().and_then(|about| about.ExceptionRecord.as_ref()) };
            if let Some(record) = record {
                let _ = write!(line, "{:08X} ", record.ExceptionCode.0);
                name(&mut line, record.ExceptionAddress);
            }
            trail(&mut line);
            line.save();
        }
        FINISH
    }

    extern "C" fn on_abort(_: c_int) {
        if first() {
            let mut line = Line::new();
            let _ = write!(line, "abort");
            trail(&mut line);
            line.save();
        }
        // SAFETY: программа всё равно закрывается; так она минует отчёт Windows.
        let _ = unsafe { TerminateProcess(GetCurrentProcess(), ABORT as u32) };
    }

    /// Откуда сюда пришли: по порядку, от места ошибки.
    fn trail(line: &mut Line) {
        let mut places = [std::ptr::null_mut(); 24];
        // SAFETY: размер списка передаётся вместе с ним.
        let count = unsafe { RtlCaptureStackBackTrace(1, &mut places, None) };
        for place in &places[..usize::from(count)] {
            let _ = write!(line, " <");
            name(line, *place);
        }
    }

    /// Библиотека и место в ней: «ntdll.dll+1f2a3».
    fn name(line: &mut Line, place: *mut c_void) {
        let mut module = HMODULE::default();
        let mut path = [0u16; 300];
        let flags =
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        // SAFETY: адрес может быть любым; неизвестный вернёт ошибку.
        let length = unsafe {
            match GetModuleHandleExW(flags, PCWSTR(place.cast()), &mut module) {
                Ok(()) => GetModuleFileNameW(Some(module), &mut path) as usize,
                Err(_) => 0,
            }
        };
        // Папки не пишем: в них бывает имя человека.
        let path = &path[..length.min(path.len())];
        let start =
            path.iter().rposition(|letter| *letter == u16::from(b'\\')).map_or(0, |at| at + 1);
        for letter in char::decode_utf16(path[start..].iter().copied()).flatten() {
            let _ = write!(line, "{letter}");
        }
        let _ = write!(line, "+{:x}", (place as usize).wrapping_sub(module.0 as usize));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crashes_are_written_without_personal_words() {
        let dir = std::env::temp_dir().join(format!("p2call-crash-{}", std::process::id()));
        watch(&dir);
        assert_eq!(report(), "");
        step("проверка");
        let secret = String::from("секрет");
        let _ = std::thread::spawn(move || panic!("{secret}")).join();
        let _ = std::thread::spawn(|| panic!("просто слова")).join();
        let text = report();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(lines.iter().all(|line| line.contains("[проверка] crash.rs:")), "{text}");
        assert!(!text.contains("секрет") && lines[1].ends_with("просто слова"), "{text}");
        // Длинная запись обрезается, а не ломается.
        let mut line = Line::new();
        let _ = line.write_all(&[b'a'; 5000]);
        line.save();
        assert!(report().lines().last().unwrap().len() < 2048);
        forget().unwrap();
        assert_eq!(report(), "");
        // После этого запись продолжается с начала.
        let _ = std::thread::spawn(|| panic!("ещё раз")).join();
        assert_eq!(report().lines().count(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
