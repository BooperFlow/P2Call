//! Драйверы ASIO: у звуковых карт для записи звука (SSL, RME, Focusrite и других) это главный путь,
//! и через него видны сразу все входы карты, а задержка меньше обычной.
//!
//! Драйвер — это COM-объект внутри чужой библиотеки, и правила у него свои. Все вызовы идут из
//! одного потока с очередью сообщений, вход и выход открываются только вместе, а обратные вызовы
//! не говорят, чьи они. Порядок методов и числа взяты из ASIO SDK (GPLv3), его код сюда не входит.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering::*};
use std::sync::{Arc, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use p2c_shared::MAX_CHANNELS;
use parking_lot::Mutex;

/// Так начинаются id устройств ASIO, дальше — название драйвера.
#[cfg(windows)]
pub(crate) const PREFIX: &str = "asio:";
/// Разговору хватает стерео.
const SIDES: usize = 2;
/// Одни драйверы открываются мгновенно, другие сначала будят карту.
const OPENING: Duration = Duration::from_secs(12);
const FIRST_SOUND: Duration = Duration::from_secs(3);
/// Столько драйвер может молчать, прежде чем мы решим, что карту выдернули.
const SILENT: Duration = Duration::from_secs(3);
const CLOSING: Duration = Duration::from_secs(4);
const TICK: Duration = Duration::from_millis(50);

type Listener = Box<dyn FnMut(&[f32]) + Send>;
type Player = Box<dyn FnMut(&mut [f32]) + Send>;

// ---------------------------------------------------------------- вид драйвера в памяти

#[repr(C)]
struct Methods {
    query: unsafe extern "system" fn(*mut Object, *const u8, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut Object) -> u32,
    release: unsafe extern "system" fn(*mut Object) -> u32,
    init: unsafe extern "system" fn(*mut Object, *mut c_void) -> i32,
    driver_name: unsafe extern "system" fn(*mut Object, *mut u8),
    driver_version: unsafe extern "system" fn(*mut Object) -> i32,
    error_message: unsafe extern "system" fn(*mut Object, *mut u8),
    start: unsafe extern "system" fn(*mut Object) -> i32,
    stop: unsafe extern "system" fn(*mut Object) -> i32,
    channels: unsafe extern "system" fn(*mut Object, *mut i32, *mut i32) -> i32,
    latencies: unsafe extern "system" fn(*mut Object, *mut i32, *mut i32) -> i32,
    buffer_size:
        unsafe extern "system" fn(*mut Object, *mut i32, *mut i32, *mut i32, *mut i32) -> i32,
    can_rate: unsafe extern "system" fn(*mut Object, f64) -> i32,
    rate: unsafe extern "system" fn(*mut Object, *mut f64) -> i32,
    set_rate: unsafe extern "system" fn(*mut Object, f64) -> i32,
    clocks: unsafe extern "system" fn(*mut Object, *mut c_void, *mut i32) -> i32,
    set_clock: unsafe extern "system" fn(*mut Object, i32) -> i32,
    position: unsafe extern "system" fn(*mut Object, *mut c_void, *mut c_void) -> i32,
    channel: unsafe extern "system" fn(*mut Object, *mut Channel) -> i32,
    create: unsafe extern "system" fn(*mut Object, *mut Buffers, i32, i32, *mut Callbacks) -> i32,
    dispose: unsafe extern "system" fn(*mut Object) -> i32,
    panel: unsafe extern "system" fn(*mut Object) -> i32,
    future: unsafe extern "system" fn(*mut Object, i32, *mut c_void) -> i32,
    output_ready: unsafe extern "system" fn(*mut Object) -> i32,
}

#[repr(C)]
struct Object {
    methods: *const Methods,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Channel {
    number: i32,
    input: i32,
    active: i32,
    group: i32,
    kind: i32,
    name: [u8; 32],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct Buffers {
    input: i32,
    number: i32,
    halves: [*mut u8; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Callbacks {
    switch: extern "C" fn(i32, i32),
    rate_changed: extern "C" fn(f64),
    message: extern "C" fn(i32, i32, *mut c_void, *mut f64) -> i32,
    switch_with_time: extern "C" fn(*mut c_void, i32, i32) -> *mut c_void,
}

// ---------------------------------------------------------------- отсчёты

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    I16,
    I24,
    /// Целое в четырёх байтах, где значащих битов столько.
    I32(u32),
    F32,
    F64,
}

impl Format {
    /// Обратный порядок байтов бывает только на старых Mac, а DSD — это не разговор.
    fn read(kind: i32) -> Option<Self> {
        Some(match kind {
            16 => Self::I16,
            17 => Self::I24,
            18 => Self::I32(32),
            19 => Self::F32,
            20 => Self::F64,
            24 => Self::I32(16),
            25 => Self::I32(18),
            26 => Self::I32(20),
            27 => Self::I32(24),
            _ => return None,
        })
    }

    const fn size(self) -> usize {
        match self {
            Self::I16 => 2,
            Self::I24 => 3,
            Self::I32(_) | Self::F32 => 4,
            Self::F64 => 8,
        }
    }

    /// `one` — ровно [`Self::size`] байт.
    fn get(self, one: &[u8]) -> f32 {
        match (self, one) {
            (Self::I16, &[a, b]) => f32::from(i16::from_le_bytes([a, b])) / 32_768.0,
            (Self::I24, &[a, b, c]) => (i32::from_le_bytes([0, a, b, c]) >> 8) as f32 / 8_388_608.0,
            (Self::I32(bits), &[a, b, c, d]) => {
                (f64::from(i32::from_le_bytes([a, b, c, d])) / Self::full(bits)) as f32
            }
            (Self::F32, &[a, b, c, d]) => f32::from_le_bytes([a, b, c, d]),
            (Self::F64, one) => one.try_into().map_or(0.0, |one| f64::from_le_bytes(one) as f32),
            _ => 0.0,
        }
    }

    fn put(self, sample: f32, one: &mut [u8]) {
        let sample = if sample.is_finite() { f64::from(sample.clamp(-1.0, 1.0)) } else { 0.0 };
        match self {
            Self::I16 => one.copy_from_slice(&((sample * 32_767.0) as i16).to_le_bytes()),
            Self::I24 => {
                let value = ((sample * 8_388_607.0) as i32).to_le_bytes();
                one.copy_from_slice(&value[..3]);
            }
            Self::I32(bits) => {
                let value = (sample * (Self::full(bits) - 1.0)) as i32;
                one.copy_from_slice(&value.to_le_bytes());
            }
            Self::F32 => one.copy_from_slice(&(sample as f32).to_le_bytes()),
            Self::F64 => one.copy_from_slice(&sample.to_le_bytes()),
        }
    }

    fn full(bits: u32) -> f64 {
        f64::from(1u32 << (bits - 1))
    }
}

/// Один канал карты: две половины буфера, которыми мы меняемся с драйвером.
struct Lane {
    halves: [*mut u8; 2],
    format: Format,
}

// ---------------------------------------------------------------- открытая карта

/// То, с чем работает поток драйвера.
struct Card {
    object: *mut Object,
    /// Драйверу говорят, что вывод готов: так задержка меньше.
    ready: bool,
    frames: usize,
    rate: f64,
    inputs: Vec<Lane>,
    outputs: Vec<Lane>,
    listener: Mutex<(Vec<f32>, Option<Listener>)>,
    player: Mutex<(Vec<f32>, Option<Player>)>,
    beats: AtomicU32,
    /// Драйвер просит открыть его заново.
    trouble: AtomicBool,
}

// SAFETY: буферы живут, пока драйвер их не освободит, а трогает их только его поток под замком.
// Из других потоков у драйвера зовут лишь `output_ready`, которому это положено.
unsafe impl Send for Card {}
// SAFETY: то же самое.
unsafe impl Sync for Card {}

impl Card {
    /// Половина `half` в нашем распоряжении: вход в ней записан, а выход пора заполнить.
    fn switch(&self, half: usize) {
        self.beats.fetch_add(1, Relaxed);
        // Слушателя сейчас меняют — ждать в этом потоке нельзя, пропустим кусок.
        if let Some(mut guard) = self.listener.try_lock()
            && let (block, Some(listener)) = &mut *guard
        {
            for (index, lane) in self.inputs.iter().enumerate() {
                // SAFETY: драйвер выделил `frames` отсчётов этого вида и отдал половину нам.
                let raw = unsafe { lane.raw(half, self.frames) };
                for (frame, one) in raw.chunks_exact(lane.format.size()).enumerate() {
                    block[frame * self.inputs.len() + index] = lane.format.get(one);
                }
            }
            listener(block);
        }
        let mut guard = self.player.try_lock();
        let block = match guard.as_deref_mut() {
            Some((block, Some(player))) => {
                player(block);
                Some(&*block)
            }
            _ => None,
        };
        for (index, lane) in self.outputs.iter().enumerate() {
            // SAFETY: то же, что выше.
            let raw = unsafe { lane.raw(half, self.frames) };
            match block {
                Some(block) => {
                    let samples = block.iter().skip(index).step_by(self.outputs.len());
                    for (one, sample) in raw.chunks_exact_mut(lane.format.size()).zip(samples) {
                        lane.format.put(*sample, one);
                    }
                }
                None => raw.fill(0),
            }
        }
        if self.ready {
            // SAFETY: драйвер ещё работает, раз зовёт нас.
            unsafe { ((*(*self.object).methods).output_ready)(self.object) };
        }
    }
}

impl Lane {
    /// # Safety
    /// Половина `half` сейчас наша, и в ней `frames` отсчётов.
    #[allow(clippy::mut_from_ref)]
    unsafe fn raw(&self, half: usize, frames: usize) -> &mut [u8] {
        // SAFETY: обещано вызывающим; нулевых указателей среди половин нет, это проверено.
        unsafe {
            std::slice::from_raw_parts_mut(self.halves[half & 1], frames * self.format.size())
        }
    }
}

/// Обратные вызовы драйвера не говорят, чьи они, поэтому у каждой открытой карты они свои.
/// Вход и выход могут идти через разные карты, больше двух сразу не бывает.
struct Slot {
    taken: AtomicBool,
    card: AtomicPtr<Card>,
    inside: AtomicU32,
}

static SLOTS: [Slot; 2] = [const {
    Slot {
        taken: AtomicBool::new(false),
        card: AtomicPtr::new(std::ptr::null_mut()),
        inside: AtomicU32::new(0),
    }
}; 2];

fn with(slot: usize, act: impl FnOnce(&Card)) {
    let slot = &SLOTS[slot];
    slot.inside.fetch_add(1, SeqCst);
    // SAFETY: место освобождают, только дождавшись, пока все отсюда выйдут.
    if let Some(card) = unsafe { slot.card.load(SeqCst).as_ref() } {
        // Упасть внутри чужого вызова нельзя: программа закрылась бы целиком.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| act(card)));
    }
    slot.inside.fetch_sub(1, SeqCst);
}

extern "C" fn switch<const SLOT: usize>(half: i32, _direct: i32) {
    with(SLOT, |card| card.switch(half as usize));
}

extern "C" fn switch_with_time<const SLOT: usize>(
    time: *mut c_void,
    half: i32,
    _direct: i32,
) -> *mut c_void {
    with(SLOT, |card| card.switch(half as usize));
    time
}

extern "C" fn rate_changed<const SLOT: usize>(rate: f64) {
    with(SLOT, |card| {
        // Некоторые сообщают и о той частоте, которая уже была.
        if (rate - card.rate).abs() > 1.0 {
            card.trouble.store(true, Relaxed);
        }
    });
}

extern "C" fn message<const SLOT: usize>(
    what: i32,
    value: i32,
    _message: *mut c_void,
    _rate: *mut f64,
) -> i32 {
    const SUPPORTED: i32 = 1;
    const VERSION: i32 = 2;
    const RESET: i32 = 3;
    const RESYNC: i32 = 5;
    const LATENCIES: i32 = 6;
    match what {
        SUPPORTED => i32::from([VERSION, RESET, RESYNC, LATENCIES].contains(&value)),
        VERSION => 2,
        RESET => {
            with(SLOT, |card| card.trouble.store(true, Relaxed));
            1
        }
        RESYNC | LATENCIES => 1,
        _ => 0,
    }
}

const fn callbacks<const SLOT: usize>() -> Callbacks {
    Callbacks {
        switch: switch::<SLOT>,
        rate_changed: rate_changed::<SLOT>,
        message: message::<SLOT>,
        switch_with_time: switch_with_time::<SLOT>,
    }
}

/// Место для обратных вызовов. Освобождается само.
struct Seat(usize);

impl Seat {
    fn take() -> Result<Self> {
        let free = |slot: &Slot| !slot.taken.swap(true, SeqCst);
        SLOTS.iter().position(free).map(Self).context("слишком много карт сразу")
    }

    fn callbacks(&self) -> Callbacks {
        if self.0 == 0 { callbacks::<0>() } else { callbacks::<1>() }
    }

    fn set(&self, card: *const Card) {
        SLOTS[self.0].card.store(card.cast_mut(), SeqCst);
        while card.is_null() && SLOTS[self.0].inside.load(SeqCst) > 0 {
            thread::yield_now();
        }
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.set(std::ptr::null());
        SLOTS[self.0].taken.store(false, SeqCst);
    }
}

/// Драйвер в своём потоке: наружу он не выходит.
struct Raw(*mut Object);

macro_rules! call {
    ($raw:expr, $method:ident $(, $arg:expr)*) => {
        // SAFETY: объект жив, пока жив `Raw`, поток всегда один, а указатели — на наши переменные.
        unsafe { ((*(*$raw.0).methods).$method)($raw.0 $(, $arg)*) }
    };
}

impl Raw {
    fn check(&self, what: &str, code: i32) -> Result<()> {
        if code == 0 {
            return Ok(());
        }
        let why = match code {
            -1000 => "карта не подключена",
            -999 => "карта неисправна",
            -997 => "карта занята другой программой",
            -995 => "нет тактовой частоты",
            _ => "",
        };
        let said = self.said();
        let why = if why.is_empty() { said.as_str() } else { why };
        Err(anyhow!("{what}: {why} ({code})"))
    }

    /// Последняя ошибка словами самого драйвера.
    fn said(&self) -> String {
        // По правилам хватает 124 байт, но не все их соблюдают.
        let mut text = [0u8; 1024];
        call!(self, error_message, text.as_mut_ptr());
        words(&text)
    }

    /// Буферы для `inputs` входов и `outputs` выходов.
    fn buffers(
        &self,
        inputs: i32,
        outputs: i32,
        size: i32,
        callbacks: &mut Callbacks,
    ) -> Result<Vec<Buffers>> {
        let one = |input, number| Buffers { input, number, halves: [std::ptr::null_mut(); 2] };
        let mut all: Vec<_> =
            (0..inputs).map(|n| one(1, n)).chain((0..outputs).map(|n| one(0, n))).collect();
        let count = all.len() as i32;
        let code = call!(self, create, all.as_mut_ptr(), count, size, callbacks);
        self.check("буферы", code)?;
        Ok(all)
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        call!(self, release);
    }
}

fn words(text: &[u8]) -> String {
    let end = text.iter().position(|byte| *byte == 0).unwrap_or(text.len());
    let text = String::from_utf8_lossy(&text[..end]);
    text.chars().filter(|one| !one.is_control()).collect::<String>().trim().to_owned()
}

/// Что стало известно о карте, когда она открылась.
struct Opened {
    card: Arc<Card>,
    names: Vec<String>,
}

/// Всё до запуска. Порядок вызовов задан правилами ASIO.
fn prepare(raw: &Raw, callbacks: &mut Callbacks, window: *mut c_void) -> Result<Opened> {
    if call!(raw, init, window) == 0 {
        bail!(
            "{}",
            Some(raw.said()).filter(|said| !said.is_empty()).unwrap_or("карта не отвечает".into())
        );
    }
    let (mut inputs, mut outputs) = (0, 0);
    raw.check("каналы", call!(raw, channels, &mut inputs, &mut outputs))?;
    let (inputs, outputs) = (inputs.clamp(0, MAX_CHANNELS as i32), outputs.clamp(0, SIDES as i32));
    if inputs + outputs == 0 {
        bail!("карта не подключена");
    }
    let (mut least, mut most, mut best, mut step) = (0, 0, 0, 0);
    raw.check("буфер", call!(raw, buffer_size, &mut least, &mut most, &mut best, &mut step))?;
    let size = [best, least, most].into_iter().find(|size| (1..=65_536).contains(size));
    let size = size.context("карта не сообщила размер буфера")?;
    // Частоту не трогаем: рядом может работать программа для записи.
    let known = |raw: &Raw| {
        let mut rate = 0.0;
        (call!(raw, rate, &mut rate) == 0 && (8_000.0..=768_000.0).contains(&rate)).then_some(rate)
    };
    let rate = known(raw).or_else(|| {
        call!(raw, set_rate, 48_000.0);
        known(raw)
    });
    let rate = rate.context("карта не сообщила частоту")?;

    // Не всякий драйвер отдаёт все входы сразу.
    let all = raw.buffers(inputs, outputs, size, callbacks).or_else(|error| {
        if inputs <= SIDES as i32 {
            return Err(error);
        }
        tracing::debug!("ASIO, все входы сразу: {error:#}");
        raw.buffers(SIDES as i32, outputs, size, callbacks)
    })?;
    lanes(raw, all, size as usize, rate).inspect_err(|_| {
        call!(raw, dispose);
    })
}

/// Разбирается, что за буферы дал драйвер.
fn lanes(raw: &Raw, all: Vec<Buffers>, frames: usize, rate: f64) -> Result<Opened> {
    let mut names = Vec::new();
    let (mut ins, mut outs) = (Vec::new(), Vec::new());
    for one in all {
        let mut about = Channel {
            number: one.number,
            input: one.input,
            active: 0,
            group: 0,
            kind: -1,
            name: [0; 32],
        };
        raw.check("канал", call!(raw, channel, &mut about))?;
        let format = Format::read(about.kind)
            .with_context(|| format!("формат {} не поддерживается", about.kind))?;
        let halves = one.halves;
        if halves.iter().any(|half| half.is_null()) {
            bail!("карта не дала буфер");
        }
        for half in halves {
            // SAFETY: драйвер только что выделил здесь `frames` отсчётов этого вида.
            unsafe { half.write_bytes(0, frames * format.size()) };
        }
        let lane = Lane { halves, format };
        if one.input != 0 {
            names.push(words(&about.name));
            ins.push(lane);
        } else {
            outs.push(lane);
        }
    }
    let card = Card {
        object: raw.0,
        ready: call!(raw, output_ready) == 0,
        frames,
        rate,
        listener: Mutex::new((vec![0.0; frames * ins.len()], None)),
        player: Mutex::new((vec![0.0; frames * outs.len()], None)),
        inputs: ins,
        outputs: outs,
        beats: AtomicU32::new(0),
        trouble: AtomicBool::new(false),
    };
    Ok(Opened { card: Arc::new(card), names: apart(names) })
}

/// Иные драйверы зовут все входы одинаково: тогда добавляем номер.
fn apart(names: Vec<String>) -> Vec<String> {
    let same =
        |name: &String| !name.is_empty() && names.iter().filter(|one| *one == name).count() > 1;
    let numbered = |(index, name): (usize, &String)| match same(name) {
        true => format!("{name} {}", index + 1),
        false => name.clone(),
    };
    names.iter().enumerate().map(numbered).collect()
}

/// Жизнь драйвера от начала до конца, вся в одном потоке.
fn live(
    raw: Raw,
    stop: &AtomicBool,
    told: &mpsc::Sender<Result<Opened>>,
    lost: impl FnOnce(),
) -> Result<()> {
    let seat = Seat::take()?;
    // Драйвер помнит указатель на этот список до самого конца.
    let mut callbacks = Box::new(seat.callbacks());
    let opened = prepare(&raw, &mut callbacks, system::window())?;
    let card = opened.card.clone();
    seat.set(Arc::as_ptr(&card));
    let mut result = raw.check("запуск", call!(raw, start));
    if result.is_ok() {
        let began = Instant::now();
        while card.beats.load(Relaxed) == 0 && began.elapsed() < FIRST_SOUND {
            system::pump(Duration::from_millis(5));
        }
        if card.beats.load(Relaxed) == 0 {
            result = Err(anyhow!("карта не отдаёт звук"));
        }
    }
    if result.is_ok() && told.send(Ok(opened)).is_ok() {
        let (mut beats, mut heard) = (0, Instant::now());
        while !stop.load(Relaxed) {
            system::pump(TICK);
            let now = card.beats.load(Relaxed);
            if now != beats {
                (beats, heard) = (now, Instant::now());
            }
            if card.trouble.load(Relaxed) || heard.elapsed() > SILENT {
                tracing::info!("ASIO: драйвер открываем заново");
                lost();
                break;
            }
        }
        // Дальше драйвер закрывает уже тот, кто его открыл, а до тех пор он молчит.
        while !stop.load(Relaxed) {
            system::pump(TICK);
        }
    }
    call!(raw, stop);
    seat.set(std::ptr::null());
    call!(raw, dispose);
    result
}

/// Работающая карта. Закрывается, когда исчезает последний, кто её слушает или играет в неё.
pub(crate) struct Driver {
    card: Arc<Card>,
    names: Vec<String>,
    stop: Arc<AtomicBool>,
    done: Mutex<mpsc::Receiver<()>>,
}

/// Вход и выход одной карты — это один драйвер: второй раз его не открыть.
static OPEN: Mutex<Vec<(String, Weak<Driver>)>> = Mutex::new(Vec::new());

impl Driver {
    /// `lost` зовут один раз, если карта пропала или просит открыть её заново: тогда надо отпустить
    /// и вход, и выход.
    pub fn open(name: &str, lost: impl FnOnce() + Send + 'static) -> Result<Arc<Self>> {
        let mut open = OPEN.lock();
        open.retain(|(_, one)| one.strong_count() > 0);
        let known = open.iter().find(|(known, _)| known == name);
        if let Some(driver) = known.and_then(|(_, one)| one.upgrade()) {
            return Ok(driver);
        }
        let (tell, told) = mpsc::channel();
        let (finished, done) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (wanted, stopped) = (name.to_owned(), stop.clone());
        thread::Builder::new().name("audio-asio".into()).spawn(move || {
            let result = system::enter(&wanted, |raw| live(raw, &stopped, &tell, lost));
            if let Err(error) = result {
                let _ = tell.send(Err(error));
            }
            let _ = finished.send(());
        })?;
        let answer =
            told.recv_timeout(OPENING).unwrap_or_else(|_| Err(anyhow!("драйвер не отвечает")));
        let Opened { card, names } = answer.inspect_err(|_| {
            // Поток мог ещё ждать драйвер: пусть закроет его, как только дождётся.
            stop.store(true, Relaxed);
            let _ = done.recv_timeout(CLOSING);
        })?;
        let driver = Arc::new(Self { card, names, stop, done: Mutex::new(done) });
        open.push((name.to_owned(), Arc::downgrade(&driver)));
        Ok(driver)
    }

    pub fn rate(&self) -> u32 {
        self.card.rate.round() as u32
    }

    pub fn inputs(&self) -> usize {
        self.card.inputs.len()
    }

    pub fn outputs(&self) -> usize {
        self.card.outputs.len()
    }

    /// Подписи входов, как их назвал драйвер.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Все входы карты по очереди: отсчёт первого, второго и так далее.
    pub fn listen(self: Arc<Self>, listener: impl FnMut(&[f32]) + Send + 'static) -> Attached {
        self.card.listener.lock().1 = Some(Box::new(listener));
        Attached { driver: self, input: true }
    }

    pub fn play(self: Arc<Self>, player: impl FnMut(&mut [f32]) + Send + 'static) -> Attached {
        self.card.player.lock().1 = Some(Box::new(player));
        Attached { driver: self, input: false }
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        // Зависший драйвер не должен повесить и весь остальной звук.
        if self.done.lock().recv_timeout(CLOSING).is_err() {
            tracing::warn!("ASIO: драйвер не закрывается");
        }
    }
}

/// Слушатель или игрок; исчез — карта про него забыла.
pub(crate) struct Attached {
    driver: Arc<Driver>,
    input: bool,
}

impl Drop for Attached {
    fn drop(&mut self) {
        let card = &self.driver.card;
        if self.input {
            card.listener.lock().1 = None;
        } else {
            card.player.lock().1 = None;
        }
    }
}

/// Устройства ASIO для списка: каждый драйвер — это и микрофон, и наушники.
#[cfg(windows)]
pub(crate) fn devices() -> Vec<p2c_shared::AudioDevice> {
    let describe = |name: String| p2c_shared::AudioDevice {
        id: format!("{PREFIX}{name}"),
        // У большинства это слово уже в названии.
        name: if name.contains("ASIO") { name } else { format!("{name} (ASIO)") },
        is_default: false,
    };
    system::drivers().into_iter().map(describe).collect()
}

/// Драйверы в реестре Windows и поток, в котором они согласны работать.
#[cfg(windows)]
mod system {
    use std::path::Path;

    use windows::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyW,
        RegGetValueW, RegOpenKeyW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetDesktopWindow, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx,
        PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage,
    };
    use windows::core::{GUID, HSTRING, PCWSTR};

    use super::*;

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, mode: u32) -> i32;
        fn CoUninitialize();
        fn CLSIDFromString(text: *const u16, id: *mut GUID) -> i32;
        fn CoCreateInstance(
            class: *const GUID,
            outer: *mut c_void,
            context: u32,
            wanted: *const GUID,
            object: *mut *mut c_void,
        ) -> i32;
    }

    fn text(place: &str, name: &str) -> Option<String> {
        let mut found = [0u16; 1024];
        let mut size = std::mem::size_of_val(&found) as u32;
        // SAFETY: размер буфера назван верно, а строки живут до конца вызова.
        let result = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                &HSTRING::from(place),
                &HSTRING::from(name),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                None,
                Some(found.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        result.ok().ok()?;
        let end = found.iter().position(|one| *one == 0).unwrap_or(found.len());
        Some(String::from_utf16_lossy(&found[..end])).filter(|text| !text.is_empty())
    }

    /// Названия установленных драйверов. Сами драйверы при этом не трогаем: иные показывают окна.
    pub(crate) fn drivers() -> Vec<String> {
        let mut key = Default::default();
        // SAFETY: ключ закрывается ниже.
        let opened =
            unsafe { RegOpenKeyW(HKEY_LOCAL_MACHINE, &HSTRING::from("SOFTWARE\\ASIO"), &mut key) };
        if opened.is_err() {
            return Vec::new();
        }
        let mut names = Vec::new();
        for index in 0..64 {
            let mut name = [0u16; 256];
            // SAFETY: ключ открыт, а длину буфера вызов узнаёт из среза.
            if unsafe { RegEnumKeyW(key, index, Some(&mut name)) }.is_err() {
                break;
            }
            let end = name.iter().position(|one| *one == 0).unwrap_or(name.len());
            names.push(String::from_utf16_lossy(&name[..end]));
        }
        // SAFETY: ключ больше не нужен.
        let _ = unsafe { RegCloseKey(key) };
        // От удалённого драйвера в реестре остаётся запись, а файла уже нет.
        names.retain(|name| {
            class(name)
                .and_then(|id| text(&format!("SOFTWARE\\Classes\\CLSID\\{id}\\InprocServer32"), ""))
                .is_some_and(|file| {
                    let file = file.trim_matches('"');
                    !Path::new(file).is_absolute() || Path::new(file).exists()
                })
        });
        names.sort();
        names
    }

    fn class(name: &str) -> Option<String> {
        text(&format!("SOFTWARE\\ASIO\\{name}"), "CLSID")
    }

    pub(super) fn window() -> *mut c_void {
        // SAFETY: вызов ничего не требует.
        unsafe { GetDesktopWindow() }.0
    }

    /// Ждёт не дольше `time` и раздаёт сообщения: у многих драйверов в этом потоке свои окна.
    pub(super) fn pump(time: Duration) {
        // SAFETY: ждём только сообщений, а `MSG` заполняет сама система.
        unsafe {
            MsgWaitForMultipleObjectsEx(
                None,
                time.as_millis() as u32,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            );
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    /// Создаёт драйвер так, как он привык: в однопоточном режиме COM.
    pub(super) fn enter(name: &str, work: impl FnOnce(Raw) -> Result<()>) -> Result<()> {
        const APARTMENT: u32 = 2;
        const IN_PROCESS: u32 = 1;
        #[cfg(test)]
        if let Some(raw) = tests::fake(name) {
            return work(raw);
        }
        let id = class(name).context("драйвер удалён")?;
        // SAFETY: поток наш, и закрываем мы его режим сами, когда драйвера уже нет.
        if unsafe { CoInitializeEx(std::ptr::null_mut(), APARTMENT) } < 0 {
            bail!("система не дала потоку COM");
        }
        let created = (|| {
            let mut guid = GUID::zeroed();
            let id = HSTRING::from(id.as_str());
            let mut object = std::ptr::null_mut();
            // SAFETY: строка и указатели живут до конца вызовов. Вместо номера интерфейса у ASIO
            // номер самого класса, так принято.
            unsafe {
                if CLSIDFromString(PCWSTR(id.as_ptr()).0, &mut guid) < 0 {
                    bail!("у драйвера неверный номер");
                }
                let code =
                    CoCreateInstance(&guid, std::ptr::null_mut(), IN_PROCESS, &guid, &mut object);
                if code < 0 || object.is_null() {
                    bail!("драйвер не загружается ({code:#x})");
                }
            }
            Ok(Raw(object.cast()))
        })();
        let result = created.and_then(work);
        // SAFETY: пара к `CoInitializeEx`; драйвер уже отпущен.
        unsafe { CoUninitialize() };
        result
    }
}

#[cfg(test)]
#[path = "asio_tests.rs"]
mod tests;

/// Вне Windows драйверов ASIO нет, а проверкам хватает поддельного.
#[cfg(not(windows))]
mod system {
    use super::*;

    pub(super) fn window() -> *mut c_void {
        std::ptr::null_mut()
    }

    pub(super) fn pump(time: Duration) {
        thread::sleep(time);
    }

    pub(super) fn enter(name: &str, work: impl FnOnce(Raw) -> Result<()>) -> Result<()> {
        work(tests::fake(name).context("драйвер удалён")?)
    }
}
