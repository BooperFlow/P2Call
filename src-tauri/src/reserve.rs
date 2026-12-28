//! Запас процессора и памяти на время разговора: под нагрузкой от игр и других программ голос и
//! стрим не должны заикаться.
//!
//! Просим только то, что система отдаёт без прав администратора. Вне разговора всё возвращается к
//! обычному.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use tauri::async_runtime::JoinHandle;
use tokio::sync::Mutex;

/// Нужен ли запас. Разговор мог кончиться, пока система отвечала.
static WANTED: AtomicBool = AtomicBool::new(false);
/// Пока запас держим, здесь работа, которая расставляет потоки по местам.
static HELD: Mutex<Option<JoinHandle<()>>> = Mutex::const_new(None);
/// Потоки появляются по ходу разговора, поэтому заглядываем время от времени.
const LOOK: Duration = Duration::from_secs(2);

/// Идёт разговор — держим запас, кончился — отпускаем.
pub fn hold(on: bool) {
    if WANTED.swap(on, Relaxed) != on {
        tauri::async_runtime::spawn(settle());
    }
}

async fn settle() {
    let mut held = HELD.lock().await;
    let on = WANTED.load(Relaxed);
    if held.is_some() == on {
        return;
    }
    if let Some(sorting) = held.take() {
        sorting.abort();
        let _ = sorting.await;
    }
    system::set(on).await;
    if on {
        *held = Some(tauri::async_runtime::spawn(async {
            loop {
                system::sort(true).await;
                tokio::time::sleep(LOOK).await;
            }
        }));
    } else {
        system::sort(false).await;
    }
}

/// Кто важнее, если процессора не хватает даже самому приложению.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg(any(target_os = "linux", windows))]
enum Rank {
    /// Звук и связь: без них разговора нет.
    Voice,
    /// Стрим и камера подождут.
    Video,
}

/// Узнаём поток по имени. Linux обрезает имена до пятнадцати букв.
#[cfg(any(target_os = "linux", windows))]
fn rank(name: &str) -> Option<Rank> {
    const VOICE: [&str; 5] = ["audio-", "cpal_", "ntg-net", "ntg-media", "AudioEncoder"];
    const VIDEO: [&str; 6] = [
        "VideoEncoder",
        "VideoDecoder",
        "VideoFrameTrans",
        "VideoPostDecode",
        "IncomingVideo",
        "screen",
    ];
    let is = |known: &[&str]| known.iter().any(|start| name.starts_with(start));
    match () {
        () if is(&VOICE) => Some(Rank::Voice),
        () if is(&VIDEO) => Some(Rank::Video),
        () => None,
    }
}

/// Расставлять потоки в macOS нельзя без прав администратора, зато можно сказать, что идёт
/// разговор: тогда система не замедляет спрятанную программу и не засыпает сама.
#[cfg(target_os = "macos")]
mod system {
    use objc2::rc::Retained;
    use objc2::runtime::{NSObjectProtocol, ProtocolObject};
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
    use parking_lot::Mutex;

    struct Activity(Retained<ProtocolObject<dyn NSObjectProtocol>>);

    // SAFETY: это лишь расписка, её только хранят и возвращают, а делать это можно из любого потока.
    unsafe impl Send for Activity {}

    static HELD: Mutex<Option<Activity>> = Mutex::new(None);

    pub(super) async fn set(on: bool) {
        let info = NSProcessInfo::processInfo();
        let mut held = HELD.lock();
        if let Some(Activity(old)) = held.take() {
            // SAFETY: расписка от этой же системы, и возвращаем мы её один раз.
            unsafe { info.endActivity(&old) };
        }
        if on {
            let wanted = NSActivityOptions::UserInitiated | NSActivityOptions::LatencyCritical;
            let why = NSString::from_str("P2Call: разговор");
            *held = Some(Activity(info.beginActivityWithOptions_reason(wanted, &why)));
        }
    }

    pub(super) async fn sort(_: bool) {}
}

#[cfg(windows)]
mod system {
    use std::ffi::c_void;

    use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    use windows::Win32::System::Memory::{
        QUOTA_LIMITS_HARDWS_MAX_DISABLE, QUOTA_LIMITS_HARDWS_MIN_DISABLE,
        QUOTA_LIMITS_HARDWS_MIN_ENABLE, SetProcessWorkingSetSizeEx,
    };
    use windows::Win32::System::Threading::*;
    use windows::core::{Owned, Result};

    use super::Rank;

    /// Столько памяти система не заберёт, даже когда её не хватает другим.
    pub(super) const MEMORY: usize = 192 << 20;
    const MOST_MEMORY: usize = 4 << 30;

    pub(super) async fn set(on: bool) {
        let steps: [(&str, Result<()>); 3] = [
            ("приоритет", priority(on)),
            ("энергосбережение", full_speed(on)),
            ("память", memory(on)),
        ];
        for (name, result) in steps {
            if let Err(error) = result {
                tracing::warn!("запас на разговор, {name}: {error}");
            }
        }
    }

    /// Закреплять за собой долю процессора через группу процессов нельзя: Windows ставит такую
    /// группу в отдельную очередь, и под нагрузкой голос опаздывал на секунды.
    pub(super) fn priority(on: bool) -> Result<()> {
        let class = if on { ABOVE_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS };
        // SAFETY: речь о своём же процессе.
        unsafe { SetPriorityClass(GetCurrentProcess(), class) }
    }

    /// Свёрнутую программу Windows замедляет ради батареи. В разговоре этого быть не должно.
    pub(super) fn full_speed(on: bool) -> Result<()> {
        let mask = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: if on { mask } else { 0 },
            StateMask: 0,
        };
        let size = size_of_val(&state) as u32;
        let place = (&raw const state).cast::<c_void>();
        // SAFETY: описание живёт дольше вызова, а размер взят у него же.
        unsafe { SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, place, size) }
    }

    pub(super) fn memory(on: bool) -> Result<()> {
        // Обычные для Windows пределы: они ничего не обещают.
        let (least, most, floor) = match on {
            true => (MEMORY, MOST_MEMORY, QUOTA_LIMITS_HARDWS_MIN_ENABLE),
            false => (200 << 10, 1380 << 10, QUOTA_LIMITS_HARDWS_MIN_DISABLE),
        };
        let flags = floor | QUOTA_LIMITS_HARDWS_MAX_DISABLE;
        // SAFETY: речь о своём же процессе.
        unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), least, most, flags) }
    }

    pub(super) async fn sort(on: bool) {
        if let Err(error) = place(on) {
            tracing::debug!("порядок потоков: {error}");
        }
    }

    fn place(on: bool) -> Result<()> {
        for (thread, name) in threads()? {
            let level = match super::rank(&name) {
                None => continue,
                Some(_) if !on => THREAD_PRIORITY_NORMAL,
                Some(Rank::Voice) => THREAD_PRIORITY_HIGHEST,
                Some(Rank::Video) => THREAD_PRIORITY_BELOW_NORMAL,
            };
            // SAFETY: поток держим открытым. Если он уже кончился, система просто откажет.
            unsafe {
                // Библиотека звонков некоторые потоки поднимает ещё выше сама.
                let now = GetThreadPriority(*thread);
                if now != level.0 && now != THREAD_PRIORITY_TIME_CRITICAL.0 {
                    let _ = SetThreadPriority(*thread, level);
                }
            }
        }
        Ok(())
    }

    /// Свои потоки, у которых есть имя.
    pub(super) fn threads() -> Result<Vec<(Owned<HANDLE>, String)>> {
        let mut found = Vec::new();
        let mut entry =
            THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
        // SAFETY: размер записи указан, всё открытое закрывается само, а имя освобождаем мы.
        unsafe {
            let all = Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)?);
            let me = GetCurrentProcessId();
            let mut more = Thread32First(*all, &mut entry);
            while more.is_ok() {
                let access = THREAD_QUERY_LIMITED_INFORMATION | THREAD_SET_LIMITED_INFORMATION;
                if entry.th32OwnerProcessID == me
                    && let Ok(thread) = OpenThread(access, false, entry.th32ThreadID)
                {
                    let thread = Owned::new(thread);
                    if let Ok(name) = GetThreadDescription(*thread) {
                        let text = String::from_utf16_lossy(name.as_wide());
                        LocalFree(Some(HLOCAL(name.0.cast())));
                        if !text.is_empty() {
                            found.push((thread, text));
                        }
                    }
                }
                more = Thread32Next(*all, &mut entry);
            }
        }
        Ok(found)
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::collections::HashMap;

    use anyhow::Result;
    use zbus::Connection;
    use zbus::zvariant::Value;

    use super::Rank;

    /// Обычная программа весит 100: за процессор мы спорим вдесятеро сильнее.
    const WEIGHT: u64 = 1000;
    const USUAL: u64 = 100;
    /// Чем меньше, тем важнее; обычный поток — ноль.
    pub(super) const VOICE: i32 = -11;
    pub(super) const VIDEO: i32 = 5;

    type Properties = Vec<(&'static str, Value<'static>)>;

    pub(super) async fn set(on: bool) {
        if let Err(error) = weigh(on).await {
            tracing::debug!("доля процессора: {error:#}");
        }
    }

    fn scope() -> String {
        format!("app-P2Call-{}.scope", std::process::id())
    }

    /// Доля процессора и запрет выгружать память на диск. Свободный процессор по-прежнему берёт
    /// кто угодно.
    pub(super) async fn weigh(on: bool) -> Result<()> {
        static MOVED: tokio::sync::Mutex<bool> = tokio::sync::Mutex::const_new(false);
        let mut moved = MOVED.lock().await;
        if !on && !*moved {
            return Ok(());
        }
        let bus = Connection::session().await?;
        let (weight, swap) = if on { (WEIGHT, 0u64) } else { (USUAL, u64::MAX) };
        let mut wanted: Properties =
            vec![("CPUWeight", weight.into()), ("MemorySwapMax", swap.into())];
        let (name, path) = ("org.freedesktop.systemd1", "/org/freedesktop/systemd1");
        let manager = Some("org.freedesktop.systemd1.Manager");
        if *moved {
            let body = (scope(), true, wanted);
            bus.call_method(Some(name), path, manager, "SetUnitProperties", &body).await?;
            return Ok(());
        }
        // Своя группа: запущенные из терминала, мы лежим в одной с ним.
        wanted.extend([
            ("Description", Value::from("P2Call")),
            ("Slice", Value::from("app.slice")),
            ("CollectMode", Value::from("inactive-or-failed")),
            ("PIDs", Value::from(family())),
        ]);
        let nothing: Vec<(String, Properties)> = Vec::new();
        let body = (scope(), "fail", wanted, nothing);
        bus.call_method(Some(name), path, manager, "StartTransientUnit", &body).await?;
        *moved = true;
        Ok(())
    }

    /// Мы и процессы, которые рисуют окно. Остальное, что мы запустили — скажем, браузер по
    /// ссылке, — особого места не получает.
    fn family() -> Vec<u32> {
        let mut children: HashMap<u32, Vec<(u32, bool)>> = HashMap::new();
        for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Some(id) = entry.file_name().to_str().and_then(|name| name.parse().ok()) else {
                continue;
            };
            let about = std::fs::read_to_string(entry.path().join("stat")).unwrap_or_default();
            // В имени программы бывают пробелы и скобки, поэтому считаем от последней.
            let Some((name, rest)) = about.rsplit_once(')') else { continue };
            let page = name.split_once('(').is_some_and(|(_, name)| name.starts_with("WebKit"));
            if let Some(parent) = rest.split(' ').nth(2).and_then(|parent| parent.parse().ok()) {
                children.entry(parent).or_default().push((id, page));
            }
        }
        let mut all = vec![std::process::id()];
        let mut look = all.clone();
        while let Some(one) = look.pop() {
            for (id, page) in children.remove(&one).unwrap_or_default() {
                look.push(id);
                all.extend(page.then_some(id));
            }
        }
        all
    }

    pub(super) async fn sort(on: bool) {
        let mut voice = Vec::new();
        for (thread, name) in threads() {
            let wanted = match super::rank(&name) {
                None => continue,
                Some(_) if !on => 0,
                Some(Rank::Voice) => VOICE,
                Some(Rank::Video) => VIDEO,
            };
            match nice(thread) {
                Some(now) if now > wanted => voice.push(thread),
                // Уступать система разрешает всем и без посредников.
                // SAFETY: номер потока свой, а чужой или пропавший система просто отвергнет.
                Some(now) if now < wanted => unsafe {
                    libc::setpriority(libc::PRIO_PROCESS, thread, wanted);
                },
                _ => {}
            }
        }
        if on
            && !voice.is_empty()
            && let Err(error) = lift(voice).await
        {
            tracing::debug!("приоритет голоса: {error:#}");
        }
    }

    /// Поднимать приоритет обычной программе нельзя, это делает служба RealtimeKit. Число просьб
    /// она ограничивает: на первом отказе ждём следующего раза.
    async fn lift(threads: Vec<u32>) -> Result<()> {
        static BUS: tokio::sync::OnceCell<Connection> = tokio::sync::OnceCell::const_new();
        let bus = BUS.get_or_try_init(Connection::system).await?;
        let (name, path) = ("org.freedesktop.RealtimeKit1", "/org/freedesktop/RealtimeKit1");
        for thread in threads {
            let body = (u64::from(thread), VOICE);
            bus.call_method(Some(name), path, Some(name), "MakeThreadHighPriority", &body).await?;
        }
        Ok(())
    }

    pub(super) fn threads() -> Vec<(u32, String)> {
        let all = std::fs::read_dir("/proc/self/task").into_iter().flatten().flatten();
        all.filter_map(|entry| {
            let name = std::fs::read_to_string(entry.path().join("comm")).ok()?;
            Some((entry.file_name().to_str()?.parse().ok()?, name))
        })
        .collect()
    }

    pub(super) fn nice(thread: u32) -> Option<i32> {
        let about = std::fs::read_to_string(format!("/proc/self/task/{thread}/stat")).ok()?;
        about.rsplit_once(')')?.1.split(' ').nth(17)?.parse().ok()
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use std::process::{Child, Command};
    use std::time::{Duration, Instant};

    use super::*;

    const HOGS: &str = "reserve::tests::other_programs";

    fn cores() -> usize {
        std::thread::available_parallelism().map_or(4, usize::from)
    }

    /// Сколько работы за это время успевают столько-то потоков.
    fn work(threads: usize, time: Duration) -> u64 {
        let end = Instant::now() + time;
        let turn = move || {
            let (mut done, mut value) = (0u64, 1u64);
            while Instant::now() < end {
                for step in 0..10_000u64 {
                    value = std::hint::black_box(value.wrapping_mul(step | 1).rotate_left(7));
                }
                done += 1;
            }
            done
        };
        let all: Vec<_> = (0..threads).map(|_| std::thread::spawn(turn)).collect();
        all.into_iter().map(|one| one.join().unwrap()).sum()
    }

    /// Не проверка, а нагрузка: её запускает соседняя проверка отдельной программой.
    #[test]
    #[ignore = "нагрузка для соседней проверки"]
    fn other_programs() {
        work(cores() * 3, Duration::from_secs(25));
    }

    struct Hogs(Child);

    impl Hogs {
        fn start() -> std::io::Result<Self> {
            let me = std::env::current_exe()?;
            let mut command = if cfg!(windows) {
                Command::new(&me)
            } else {
                // Другая программа живёт в другой группе, как и в жизни.
                let mut command = Command::new("systemd-run");
                command.args(["--user", "--scope", "--collect", "--quiet"]).arg(&me);
                command
            };
            command.args(["--ignored", "--exact", HOGS]).spawn().map(Self)
        }
    }

    impl Drop for Hogs {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn voice_and_video_are_told_apart() {
        for name in ["audio-Input", "audio-control", "ntg-net", "AudioEncoderQue"] {
            assert_eq!(rank(name), Some(Rank::Voice), "{name}");
        }
        for name in ["VideoEncoderQueue", "VideoEncoderQue", "IncomingVideoSt", "screen"] {
            assert_eq!(rank(name), Some(Rank::Video), "{name}");
        }
        assert_eq!(rank("tokio-rt-worker"), None);
    }

    /// Голос впереди, стрим позади, а после разговора всё как было.
    #[tokio::test(flavor = "multi_thread")]
    #[cfg_attr(target_os = "linux", ignore = "нужна служба RealtimeKit")]
    async fn voice_goes_first_and_video_waits() {
        let run = |name: &str| {
            // Рядом другая проверка занимает все ядра, и ждать приходится дольше обычного.
            let sleep = || std::thread::sleep(Duration::from_secs(60));
            std::thread::Builder::new().name(name.into()).spawn(sleep).unwrap()
        };
        let _running = [run("audio-Input"), run("VideoEncoderQueue")];
        tokio::time::sleep(Duration::from_millis(200)).await;
        #[cfg(target_os = "linux")]
        let (first, last) = (system::VOICE, system::VIDEO);
        #[cfg(windows)]
        let (first, last) = (2, -1);
        system::sort(true).await;
        assert_eq!(levels(), [(Rank::Voice, first), (Rank::Video, last)]);
        system::sort(false).await;
        assert_eq!(levels()[0], (Rank::Voice, 0));
    }

    fn levels() -> Vec<(Rank, i32)> {
        #[cfg(target_os = "linux")]
        let level = |thread: &u32| system::nice(*thread).unwrap();
        #[cfg(windows)]
        let level = |thread: &windows::core::Owned<windows::Win32::Foundation::HANDLE>| {
            // SAFETY: поток открыт.
            unsafe { windows::Win32::System::Threading::GetThreadPriority(**thread) }
        };
        let threads = system::threads();
        #[cfg(windows)]
        let threads = threads.unwrap();
        let mut all: Vec<_> = threads
            .iter()
            .filter_map(|(thread, name)| Some((rank(name)?, level(thread))))
            .collect();
        all.sort_by_key(|(rank, _)| *rank == Rank::Video);
        all
    }

    /// На сколько миллисекунд в среднем опаздывает голос: каждые 10 мс у него немного работы.
    fn delay() -> f64 {
        let run = || {
            let start = Instant::now();
            let mut late = Vec::new();
            while start.elapsed() < Duration::from_millis(2500) {
                let due = start + Duration::from_millis(10) * (late.len() as u32 + 1);
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                let mut value = 1u64;
                for step in 0..300_000u64 {
                    value = std::hint::black_box(value.wrapping_mul(step | 1));
                }
                late.push(due.elapsed().as_secs_f64() * 1000.0);
            }
            late.iter().sum::<f64>() / late.len() as f64
        };
        std::thread::Builder::new().name("audio-test".into()).spawn(run).unwrap().join().unwrap()
    }

    /// Чужие программы заняли весь процессор, а разговору его хватает.
    #[tokio::test(flavor = "multi_thread")]
    #[cfg_attr(target_os = "linux", ignore = "нужен настоящий сеанс, а машина на это время занята")]
    async fn a_call_keeps_its_share_under_load() {
        let hogs = Hogs::start().unwrap();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let measure = || {
            let threads = (cores() / 2).max(1);
            tokio::task::spawn_blocking(move || work(threads, Duration::from_secs(2)))
        };
        let usual = measure().await.unwrap();
        let late = tokio::task::spawn_blocking(delay).await.unwrap();
        system::set(true).await;
        #[cfg(target_os = "linux")]
        system::weigh(true).await.unwrap();
        #[cfg(windows)]
        for (name, result) in [
            ("приоритет", system::priority(true)),
            ("энергосбережение", system::full_speed(true)),
            ("память", system::memory(true)),
        ] {
            assert!(result.is_ok(), "{name}: {result:?}");
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let held = measure().await.unwrap();
        let voice = tokio::task::spawn_blocking(delay);
        tokio::time::sleep(Duration::from_millis(100)).await;
        system::sort(true).await;
        let voice = voice.await.unwrap();
        system::set(false).await;
        drop(hogs);
        println!("под нагрузкой: обычно {usual}, с запасом {held}");
        println!("голос опаздывал на {late:.1} мс, с запасом на {voice:.1} мс");
        // Linux и сам пропускает вперёд тех, кому нужно немного.
        #[cfg(windows)]
        assert!(voice * 4.0 < late, "голос опаздывает: было {late:.1} мс, стало {voice:.1} мс");
        assert!(held * 10 > usual * 14, "запас не помог: было {usual}, стало {held}");
    }
}
