//! Звук Mac без самого P2Call: зрители стрима не услышат в нём свои же голоса. Можно захватить и
//! одну программу.
//!
//! Система отдаёт его через «кран»: ему называют программы, которые нужны, или те, что не нужны.
//! Это умеет macOS с версии 14.4, а разрешение она спрашивает сама.

use std::ffi::{CStr, c_void};
use std::path::{Component, Path};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_audio::*;
use objc2_core_audio_types::{AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};

use crate::{FRAME, Resampler, SAMPLE_RATE};

/// Как часто проверять, не появились ли у нужной программы новые процессы.
const LOOK: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_millis(10);

pub struct MacSound {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl MacSound {
    /// `only` — название единственной нужной программы из [`programs`].
    pub fn start(
        only: Option<String>,
        deliver: impl FnMut(&[f32]) + Send + 'static,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (ready, started) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("audio-tap".into())
            .spawn(move || capture(&stopped, &ready, only.as_deref(), deliver))?;
        let sound = Self { stop, thread: Some(thread) };
        started.recv().map_err(|_| anyhow!("поток захвата завершился"))??;
        Ok(sound)
    }
}

impl Drop for MacSound {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

fn check(what: &str, status: i32) -> Result<()> {
    match status {
        0 => Ok(()),
        code => bail!("{what}: ошибка {code}"),
    }
}

fn address(selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

const SYSTEM: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;

/// Читает свойство из простых чисел. Для типа с указателями не годится.
fn read<T: Copy + Default>(object: AudioObjectID, selector: u32) -> Result<T> {
    let (address, mut value, mut size) = (address(selector), T::default(), size_of::<T>() as u32);
    // SAFETY: система пишет не больше `size` байт, а место под них наше.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    check("свойство звука", status)?;
    if size as usize != size_of::<T>() {
        bail!("свойство звука другой длины");
    }
    Ok(value)
}

/// Все процессы, о которых знает звуковая система.
fn processes() -> Result<Vec<AudioObjectID>> {
    let address = address(kAudioHardwarePropertyProcessObjectList);
    let mut size = 0;
    // SAFETY: система пишет не больше `size` байт, а место под них наше.
    unsafe {
        let (at, none) = (NonNull::from(&address), std::ptr::null());
        check(
            "список программ",
            AudioObjectGetPropertyDataSize(SYSTEM, at, 0, none, NonNull::from(&mut size)),
        )?;
        let mut list = vec![0 as AudioObjectID; size as usize / size_of::<AudioObjectID>()];
        let Some(place) = NonNull::new(list.as_mut_ptr()) else { return Ok(list) };
        if list.is_empty() {
            return Ok(list);
        }
        let status =
            AudioObjectGetPropertyData(SYSTEM, at, 0, none, NonNull::from(&mut size), place.cast());
        check("список программ", status)?;
        list.truncate(size as usize / size_of::<AudioObjectID>());
        Ok(list)
    }
}

/// Кто отвечает за процесс: звук Safari, например, играет безымянный помощник.
fn responsible(process: i32) -> i32 {
    type Ask = unsafe extern "C" fn(i32) -> i32;
    let name = c"responsibility_get_pid_responsible_for_pid";
    // SAFETY: функция есть в самой системе, принимает и возвращает номер процесса. Если когда-нибудь
    // её уберут, поиск вернёт пустоту.
    unsafe {
        let found = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr());
        if found.is_null() {
            return process;
        }
        let ask: Ask = std::mem::transmute::<*mut c_void, Ask>(found);
        Some(ask(process)).filter(|main| *main > 0).unwrap_or(process)
    }
}

fn path_of(process: i32) -> Option<String> {
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: размер места передаётся вместе с ним.
    let length =
        unsafe { libc::proc_pidpath(process, path.as_mut_ptr().cast(), path.len() as u32) };
    path.truncate(usize::try_from(length).ok().filter(|length| *length > 0)?);
    String::from_utf8(path).ok()
}

/// Название программы по её месту: у помощников Chrome оно то же, что и у самого Chrome.
fn called(path: &str) -> Option<String> {
    let parts = Path::new(path).components().filter_map(|part| match part {
        Component::Normal(name) => name.to_str(),
        _ => None,
    });
    let parts: Vec<_> = parts.collect();
    let whole = parts.iter().find_map(|part| part.strip_suffix(".app"));
    whole.or(parts.last().copied()).map(str::to_owned)
}

/// Процессы со звуком: номер у звуковой системы, название программы и играет ли она сейчас. Своих
/// здесь нет.
fn sounding() -> Result<Vec<(AudioObjectID, String, bool)>> {
    let own = std::process::id() as i32;
    let mut found = Vec::new();
    for object in processes()? {
        // Процесс мог закончиться, пока мы спрашивали.
        let Ok(process) = read::<i32>(object, kAudioProcessPropertyPID) else { continue };
        let main = responsible(process);
        if process == own || main == own {
            continue;
        }
        let Some(name) = path_of(main).and_then(|path| called(&path)) else { continue };
        let plays = read::<u32>(object, kAudioProcessPropertyIsRunningOutput).unwrap_or(0) != 0;
        found.push((object, name, plays));
    }
    Ok(found)
}

pub fn programs() -> Result<Vec<String>> {
    let mut names: Vec<_> =
        sounding()?.into_iter().filter(|(.., plays)| *plays).map(|(_, name, _)| name).collect();
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup();
    Ok(names)
}

/// О каких процессах сказать системе: о единственном нужном или о себе, чтобы себя не слышать.
fn wanted(only: Option<&str>) -> Result<Vec<AudioObjectID>> {
    let mut list: Vec<_> = match only {
        Some(only) => {
            let ours = sounding()?.into_iter().filter(|(_, name, _)| name == only);
            ours.map(|(object, ..)| object).collect()
        }
        None => {
            let own = std::process::id() as i32;
            let ours = |object: &AudioObjectID| {
                let process = read::<i32>(*object, kAudioProcessPropertyPID);
                process.is_ok_and(|process| process == own || responsible(process) == own)
            };
            processes()?.into_iter().filter(ours).collect()
        }
    };
    list.sort_unstable();
    Ok(list)
}

/// Открытый кран и устройство, через которое из него читают.
struct Tap {
    tap: AudioObjectID,
    device: AudioObjectID,
    reader: AudioDeviceIOProcID,
    rate: u32,
    samples: rtrb::Consumer<f32>,
    /// Отсюда берёт очередь система. Живёт дольше, чем она нас зовёт.
    _feed: Box<Feed>,
}

/// Очередь для потока системы: только он в неё и пишет.
struct Feed(std::cell::UnsafeCell<rtrb::Producer<f32>>);

/// Система зовёт сюда из своего потока реального времени.
unsafe extern "C-unwind" fn take(
    _: AudioObjectID,
    _: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _: NonNull<AudioTimeStamp>,
    _: NonNull<AudioBufferList>,
    _: NonNull<AudioTimeStamp>,
    feed: *mut c_void,
) -> i32 {
    // SAFETY: `feed` — это `Tap::_feed`: его отдают системе при запуске и убирают после остановки, а
    // зовёт она сюда из одного потока. Буфер живёт до конца вызова.
    unsafe {
        let producer = &mut *(*feed.cast::<Feed>()).0.get();
        let list = input.as_ref();
        let buffers = std::slice::from_raw_parts(
            list.mBuffers.as_ptr(),
            usize::try_from(list.mNumberBuffers).unwrap_or(0),
        );
        let Some(buffer) = buffers.first().filter(|buffer| !buffer.mData.is_null()) else {
            return 0;
        };
        let count = buffer.mDataByteSize as usize / size_of::<f32>();
        let samples = std::slice::from_raw_parts(buffer.mData.cast::<f32>(), count);
        // Не успели прочесть — пропускаем парами, чтобы стороны не поменялись местами.
        for pair in samples.as_chunks::<2>().0 {
            if producer.slots() < 2 {
                break;
            }
            let _ = producer.push(pair[0]);
            let _ = producer.push(pair[1]);
        }
    }
    0
}

fn key(name: &CStr) -> Retained<NSString> {
    NSString::from_str(&name.to_string_lossy())
}

/// Словарь настроек, как их ждёт звуковая система.
fn options(pairs: &[(&CStr, &AnyObject)]) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<_> = pairs.iter().map(|(name, _)| key(name)).collect();
    let keys: Vec<&NSString> = keys.iter().map(|key| &**key).collect();
    let values: Vec<&AnyObject> = pairs.iter().map(|(_, value)| *value).collect();
    NSDictionary::from_slices(&keys, &values)
}

impl Tap {
    /// `except` — всё, кроме этих процессов, иначе только они.
    fn open(processes: &[AudioObjectID], except: bool) -> Result<Self> {
        let list: Vec<_> = processes.iter().map(|one| NSNumber::new_u32(*one)).collect();
        let list = NSArray::from_retained_slice(&list);
        // SAFETY: список номеров настоящий, а описание живёт до конца вызова.
        let about = unsafe {
            let about = CATapDescription::alloc();
            let about = match except {
                true => CATapDescription::initStereoGlobalTapButExcludeProcesses(about, &list),
                false => CATapDescription::initStereoMixdownOfProcesses(about, &list),
            };
            about.setName(&NSString::from_str("P2Call"));
            about.setPrivate(true);
            about.setMuteBehavior(CATapMuteBehavior::Unmuted);
            about
        };
        let mut tap = 0;
        // SAFETY: система пишет номер крана в наше место.
        check("звук программ", unsafe {
            AudioHardwareCreateProcessTap(Some(&about), &mut tap)
        })?;
        // С этого места всё, что открыто, закроет `Drop`.
        let (producer, samples) = rtrb::RingBuffer::new(1);
        let feed = Box::new(Feed(producer.into()));
        let mut opened = Self { tap, device: 0, reader: None, rate: 0, samples, _feed: feed };

        let format: Format = read(tap, kAudioTapPropertyFormat)?;
        let format = format.0;
        if format.mChannelsPerFrame != 2 || format.mBitsPerChannel != 32 {
            bail!("звук программ в незнакомом виде");
        }
        opened.rate = format.mSampleRate as u32;
        // Полсекунды запаса: наш поток система может и придержать.
        let (producer, samples) = rtrb::RingBuffer::new((opened.rate as usize).max(2));
        opened.samples = samples;
        opened._feed = Box::new(Feed(producer.into()));

        let yes = NSNumber::new_bool(true);
        // SAFETY: у описания крана всегда есть номер.
        let id = unsafe { about.UUID().UUIDString() };
        let part = options(&[(kAudioSubTapUIDKey, &id), (kAudioSubTapDriftCompensationKey, &yes)]);
        let parts = NSArray::from_slice(&[&*part]);
        let name = NSString::from_str("P2Call");
        // Имя устройства должно быть одно на всю систему.
        let device = NSString::from_str(&format!("app.p2call.sound.{id}"));
        let whole = options(&[
            (kAudioAggregateDeviceNameKey, &name),
            (kAudioAggregateDeviceUIDKey, &device),
            (kAudioAggregateDeviceIsPrivateKey, &yes),
            (kAudioAggregateDeviceTapListKey, &parts),
            (kAudioAggregateDeviceTapAutoStartKey, &yes),
        ]);
        // SAFETY: NSDictionary и CFDictionary — одно и то же. Очередь живёт в `opened`, а его
        // `Drop` сначала останавливает чтение.
        unsafe {
            let whole = &*Retained::as_ptr(&whole).cast::<CFDictionary>();
            let status =
                AudioHardwareCreateAggregateDevice(whole, NonNull::from(&mut opened.device));
            check("устройство для звука программ", status)?;
            let feed = std::ptr::from_ref(&*opened._feed).cast_mut().cast();
            let status = AudioDeviceCreateIOProcID(
                opened.device,
                Some(take),
                feed,
                NonNull::from(&mut opened.reader),
            );
            check("чтение звука программ", status)?;
            check("запуск звука программ", AudioDeviceStart(opened.device, opened.reader))?;
        }
        Ok(opened)
    }
}

/// Описание звука: числа без указателей, но без значения по умолчанию.
#[derive(Clone, Copy)]
#[repr(transparent)]
struct Format(AudioStreamBasicDescription);

impl Default for Format {
    fn default() -> Self {
        // SAFETY: в структуре только числа, и нули для них годятся.
        Self(unsafe { std::mem::zeroed() })
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY: закрываем только то, что открыли сами, и в обратном порядке. После остановки
        // система к очереди уже не обратится.
        unsafe {
            if self.reader.is_some() {
                AudioDeviceStop(self.device, self.reader);
                AudioDeviceDestroyIOProcID(self.device, self.reader);
            }
            if self.device != 0 {
                AudioHardwareDestroyAggregateDevice(self.device);
            }
            AudioHardwareDestroyProcessTap(self.tap);
        }
    }
}

/// Приводит звук к 48 кГц и нарезает по 10 мс.
struct Cutter {
    sides: [(Vec<f32>, Vec<f32>, Resampler); 2],
}

impl Cutter {
    fn new(rate: u32) -> Self {
        let side = || (Vec::new(), Vec::new(), Resampler::new(rate, SAMPLE_RATE));
        Self { sides: [side(), side()] }
    }

    fn cut(&mut self, samples: &mut rtrb::Consumer<f32>, deliver: &mut impl FnMut(&[f32])) {
        while samples.slots() >= 2 {
            for (raw, ..) in &mut self.sides {
                raw.push(samples.pop().unwrap_or(0.0));
            }
        }
        for (raw, ready, resampler) in &mut self.sides {
            resampler.process(raw, ready);
            raw.clear();
        }
        while self.sides.iter().all(|(_, ready, _)| ready.len() >= FRAME) {
            let mut frame = [0.0; FRAME * 2];
            for (side, (_, ready, _)) in self.sides.iter_mut().enumerate() {
                for (at, sample) in ready.drain(..FRAME).enumerate() {
                    frame[at * 2 + side] = sample;
                }
            }
            deliver(&frame);
        }
    }
}

fn capture(
    stop: &AtomicBool,
    ready: &mpsc::Sender<Result<()>>,
    only: Option<&str>,
    mut deliver: impl FnMut(&[f32]),
) {
    let mut held: Option<(Vec<AudioObjectID>, Tap, Cutter)> = None;
    let mut looked: Option<Instant> = None;
    while !stop.load(Relaxed) {
        if looked.is_none_or(|at| at.elapsed() >= LOOK) {
            let first = looked.replace(Instant::now()).is_none();
            let settled = wanted(only).and_then(|list| {
                if held.as_ref().is_some_and(|(known, ..)| *known == list) {
                    return Ok(());
                }
                held = None;
                // Программа ещё молчит или закрылась: подождём её.
                if only.is_none() || !list.is_empty() {
                    let tap = Tap::open(&list, only.is_none())?;
                    let cutter = Cutter::new(tap.rate);
                    held = Some((list, tap, cutter));
                }
                Ok(())
            });
            if let Err(error) = &settled {
                tracing::warn!("звук программ: {error:#}");
            }
            if first {
                let failed = settled.is_err();
                let _ = ready.send(settled.context("Не захватить звук для стрима"));
                if failed {
                    return;
                }
            }
        }
        if let Some((_, tap, cutter)) = &mut held {
            cutter.cut(&mut tap.samples, &mut deliver);
        }
        thread::park_timeout(TICK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_are_named_after_their_program() {
        let chrome = "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome \
                      Framework.framework/Helpers/Google Chrome Helper.app/Contents/MacOS/Helper";
        assert_eq!(called(chrome).as_deref(), Some("Google Chrome"));
        assert_eq!(called("/usr/bin/afplay").as_deref(), Some("afplay"));
        assert_eq!(called("/"), None);
    }

    /// Себя процесс узнаёт, а звуковая система на вопросы отвечает.
    #[test]
    fn the_system_tells_about_programs() {
        let own = std::process::id() as i32;
        assert!(path_of(own).and_then(|path| called(&path)).is_some());
        assert!(responsible(own) > 0);
        println!("звучат: {:?}", programs().unwrap());
    }
}
