//! Один сжатый кадр на всех зрителей.
//!
//! У каждого зрителя своё соединение, и библиотека сжимает видео для каждого заново: троим
//! Full HD с 60 кадрами процессор уже не тянет. Поэтому кодировщики, которые сжимают одно и то же,
//! садятся за общий стол: первый, кому принесли новый кадр, сжимает его, остальные получают готовое.
//!
//! Чужую картинку за таким столом получить нельзя. О каждом своём крупном кадре приложение заранее
//! сообщает через [`announce`], откуда он, и за одним столом сидят только те, чей собственный кадр
//! — из того же источника. Это проверяется на каждом кадре. Экран в Linux снимает сама библиотека,
//! отдельно для каждого зрителя, и сверить его не с чем. Но других крупных кадров тогда в программе
//! нет ([`Feed::Screen`]), а как только приложение сообщит о своём, общий экран прекратится.
//!
//! Кадры видео опираются на предыдущие, поэтому каждый получает их строго по порядку. Кадры, что
//! библиотека выбросила по дороге, копятся в отставание; отстал сильно или просит начать заново —
//! ждёт ближайший полный кадр. Кто отстаёт то и дело или чей канал намного уже, чем у других,
//! какое-то время сжимает сам.

use std::collections::{HashMap, VecDeque};
use std::ffi::{c_int, c_void};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::{FrameSource, VideoFrame};

use super::{Methods, ORIGINAL, Params, WelsCreateSVCEncoder, WelsDestroySVCEncoder};

/// Мелкой картинке хватает и одного ядра на каждого зрителя.
pub(crate) const LARGE: i64 = 1000 * 700;
/// Сколько последних кадров лежит на столе, то есть насколько можно отстать.
const KEPT: usize = 5;
/// Во сколько раз канал зрителя может быть уже, чем у остальных.
const NARROW: f32 = 0.4;
const WIDE_ENOUGH: f32 = 0.5;
/// Скорость нового соединения нащупывают не сразу, и поначалу она скачет.
const SETTLING: Duration = Duration::from_secs(4);
/// Столько отставаний за [`PATIENCE`] терпим, а потом сажаем отдельно. С каждым разом дольше.
const MISSES: u32 = 8;
const PATIENCE: Duration = Duration::from_secs(10);
const APART: Duration = Duration::from_secs(2);
const LONGEST_APART: Duration = Duration::from_secs(30);
/// После своего крупного кадра столько не считаем чужие кадры экраном.
const OWN_FRAMES: Duration = Duration::from_secs(3);
/// Сколько последних кадров помним. Дольше секунды кадр до кодировщика не идёт.
const ANNOUNCED: usize = 128;

/// `SSourcePicture`
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Picture {
    format: c_int,
    stride: [c_int; 4],
    data: [*mut u8; 4],
    width: c_int,
    height: c_int,
    time: i64,
    psnr: [bool; 3],
}

/// `SLayerBSInfo`
#[repr(C)]
#[derive(Clone, Copy)]
struct Layer {
    ids: [u8; 3],
    kind: c_int,
    layer_type: u8,
    sequence: c_int,
    count: c_int,
    lengths: *mut c_int,
    data: *mut u8,
    psnr: [f32; 3],
}

/// `SFrameBSInfo`
#[repr(C)]
pub(super) struct Output {
    count: c_int,
    layers: [Layer; 128],
    kind: c_int,
    size: c_int,
    time: i64,
}

/// `SBitrateInfo`
#[repr(C)]
struct Bitrate {
    layer: c_int,
    value: c_int,
}

const KEY: c_int = 1;
const SKIPPED: c_int = 4;
const ALL_LAYERS: c_int = 4;
const OPTION_FORMAT: c_int = 0;
const OPTION_FPS: c_int = 4;
const OPTION_BITRATE: c_int = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Feed {
    /// Кадры дало приложение, вот из какого источника.
    Own(FrameSource),
    /// Экран, который снимает библиотека.
    Screen,
}

struct Packet {
    kind: c_int,
    size: c_int,
    layers: Vec<(Layer, Vec<c_int>, Vec<u8>)>,
}

// SAFETY: указатели внутри `Layer` ведут в соседние векторы того же пакета.
unsafe impl Send for Packet {}
unsafe impl Sync for Packet {}

/// Общий кодировщик и то, что он сжал последним.
struct Table {
    size: (c_int, c_int),
    feed: Feed,
    encoder: usize,
    packets: VecDeque<Arc<Packet>>,
    /// Номер кадра, который будет сжат следующим.
    head: u64,
    /// Кто-то ждёт полного кадра.
    renew: bool,
    guests: HashMap<usize, (c_int, f32)>,
    rate: (c_int, f32),
    time: i64,
}

#[derive(Default)]
struct State {
    table: Option<Arc<Mutex<Table>>>,
    /// Какой кадр нужен следующим; `None` — только полный.
    next: Option<u64>,
    /// Просили полный кадр.
    renew: bool,
    /// Свой кодировщик пропустил то, что сжали за общим столом.
    stale: bool,
    /// Отданное должно жить до следующего кадра.
    held: Option<Arc<Packet>>,
    rate: (c_int, f32),
    format: Option<c_int>,
    misses: u32,
    counting: Option<Instant>,
    /// С каких пор канал уже, чем у остальных.
    narrow: Option<Instant>,
    apart: Option<Instant>,
    pause: Duration,
}

struct Seat {
    size: (c_int, c_int),
    shareable: bool,
    params: Params,
    state: Mutex<State>,
}

static SEATS: LazyLock<Mutex<HashMap<usize, Arc<Seat>>>> = LazyLock::new(Default::default);
static TABLES: Mutex<Vec<Arc<Mutex<Table>>>> = Mutex::new(Vec::new());
/// Чем библиотека просит кодировщик молчать: тем же успокоим и общий.
static QUIET: Mutex<Option<(c_int, c_int)>> = Mutex::new(None);
static KNOWN: Mutex<Known> = Mutex::new(Known { frames: VecDeque::new(), last: None });
static COMPRESSED: AtomicU64 = AtomicU64::new(0);
static REUSED: AtomicU64 = AtomicU64::new(0);

/// Отпечатки кадров, которые приложение отправило само.
struct Known {
    frames: VecDeque<(u64, FrameSource)>,
    /// Когда был последний и который это: один кадр уходит всем зрителям по очереди.
    last: Option<(Instant, usize, i64)>,
}

/// Для проверок: сколько кадров сжато и сколько отдано уже готовыми.
pub(crate) fn counters() -> (u64, u64) {
    (COMPRESSED.load(Relaxed), REUSED.load(Relaxed))
}

/// Приложение сейчас само отправит этот кадр. Звать обязательно до отправки.
pub(crate) fn announce(frame: &VideoFrame, time: i64) {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let half = (width.div_ceil(2), height.div_ceil(2));
    let whole = p2c_shared::i420_len(width, height);
    if ((width * height) as i64) < LARGE || frame.data.len() < whole {
        return;
    }
    let mut known = KNOWN.lock();
    let address = frame.data.as_ptr() as usize;
    if known.last.is_some_and(|(_, one, at)| (one, at) == (address, time)) {
        return;
    }
    let start = frame.data.as_ptr().cast_mut();
    let (u, v) = (width * height, width * height + half.0 * half.1);
    let picture = Picture {
        format: 0,
        stride: [width as c_int, half.0 as c_int, half.0 as c_int, 0],
        // SAFETY: длина проверена выше.
        data: unsafe { [start, start.add(u), start.add(v), ptr::null_mut()] },
        width: width as c_int,
        height: height as c_int,
        time: 0,
        psnr: [false; 3],
    };
    // SAFETY: плоскости лежат в `frame.data` вплотную.
    let print = unsafe { print(&picture) };
    known.last = Some((Instant::now(), address, time));
    known.frames.push_back((print, frame.source));
    if known.frames.len() > ANNOUNCED {
        known.frames.pop_front();
    }
}

/// Откуда этот кадр. `None` — неизвестно, а значит, делить его ни с кем нельзя.
///
/// # Safety
/// См. [`print`].
unsafe fn feed(picture: &Picture, now: Option<Feed>) -> Option<Feed> {
    let quiet = |known: &Known| known.last.is_none_or(|(at, ..)| at.elapsed() > OWN_FRAMES);
    if cfg!(target_os = "linux") && quiet(&KNOWN.lock()) {
        return Some(Feed::Screen);
    }
    let print = unsafe { print(picture) };
    let known = KNOWN.lock();
    let mut sources = known.frames.iter().filter(|one| one.0 == print).map(|one| one.1);
    let first = sources.next()?;
    // Одинаковые кадры бывают и у разных источников, например чёрные. По такому кадру можно
    // остаться там, где уже сидишь, но нельзя выбрать стол.
    if let Some(Feed::Own(source)) = now
        && (first == source || sources.any(|one| one == source))
    {
        return now;
    }
    sources.all(|one| one == first).then_some(Feed::Own(first))
}

/// Отпечаток кадра. Хватает каждой четвёртой строки: он отличает источники друг от друга, а не
/// соседние кадры.
///
/// # Safety
/// Плоскости должны быть такими, как описано в самом кадре.
unsafe fn print(picture: &Picture) -> u64 {
    const MIX: u64 = 0x9E37_79B9_7F4A_7C15;
    let (width, height) = (picture.width as usize, picture.height as usize);
    let mut lanes = [MIX, !MIX, MIX.rotate_left(17), MIX.rotate_left(41)];
    for plane in 0..3 {
        let half = usize::from(plane > 0);
        let (columns, rows) = ((width + half) >> half, (height + half) >> half);
        for row in (0..rows).step_by(4) {
            let offset = row as isize * picture.stride[plane] as isize;
            let line =
                unsafe { std::slice::from_raw_parts(picture.data[plane].offset(offset), columns) };
            let (words, rest) = line.as_chunks::<8>();
            let (blocks, words) = words.as_chunks::<4>();
            for block in blocks {
                for (lane, word) in lanes.iter_mut().zip(block) {
                    *lane = (*lane ^ u64::from_le_bytes(*word)).wrapping_mul(MIX).rotate_left(29);
                }
            }
            for byte in words.as_flattened().iter().chain(rest) {
                lanes[0] = (lanes[0] ^ u64::from(*byte)).wrapping_mul(MIX).rotate_left(29);
            }
        }
    }
    lanes.into_iter().fold(MIX, |all, lane| (all ^ lane).wrapping_mul(MIX).rotate_left(31))
}

/// # Safety
/// `encoder` и `params` только что прошли `InitializeExt`.
pub(super) unsafe fn seat(encoder: *mut c_void, params: *const Params, shareable: bool) {
    let size = unsafe { ((*params).width, (*params).height) };
    let mut own: Params = unsafe { std::mem::zeroed() };
    // Хвост чужой структуры короче нашего: читаем только то, что в ней точно есть.
    let known = std::mem::offset_of!(Params, rest);
    unsafe { ptr::copy_nonoverlapping(params.cast::<u8>(), (&raw mut own).cast(), known) };
    let rate = (own.bitrate, own.fps);
    let state = Mutex::new(State { rate, ..Default::default() });
    let seat = Seat { size, shareable, params: own, state };
    SEATS.lock().insert(encoder as usize, Arc::new(seat));
}

fn seat_of(encoder: *mut c_void) -> Option<Arc<Seat>> {
    SEATS.lock().get(&(encoder as usize)).cloned()
}

pub(super) unsafe extern "C" fn uninitialize(encoder: *mut c_void) -> c_int {
    let seat = SEATS.lock().remove(&(encoder as usize));
    if let Some(seat) = seat {
        seat.state.lock().leave(encoder as usize);
    }
    ORIGINAL.get().map_or(1, |original| unsafe { (original.uninitialize)(encoder) })
}

pub(super) unsafe extern "C" fn force_intra(
    encoder: *mut c_void,
    key: bool,
    layer: c_int,
) -> c_int {
    // Кому достанется просьба, станет ясно, когда принесут кадр.
    if key && let Some(seat) = seat_of(encoder) {
        seat.state.lock().renew = true;
        return 0;
    }
    ORIGINAL.get().map_or(1, |original| unsafe { (original.force_intra)(encoder, key, layer) })
}

pub(super) unsafe extern "C" fn set_option(
    encoder: *mut c_void,
    option: c_int,
    value: *mut c_void,
) -> c_int {
    let seat = seat_of(encoder);
    if !value.is_null() {
        // SAFETY: у этих настроек значение именно такое, а до запуска библиотека задаёт одну —
        // уровень записей, и это целое число.
        unsafe {
            match (&seat, option) {
                (None, _) => *QUIET.lock() = Some((option, *value.cast())),
                (Some(seat), OPTION_FORMAT) => seat.state.lock().format = Some(*value.cast()),
                (Some(seat), OPTION_FPS) => seat.state.lock().rate.1 = *value.cast(),
                (Some(seat), OPTION_BITRATE) => {
                    seat.state.lock().rate.0 = (*value.cast::<Bitrate>()).value;
                }
                _ => {}
            }
        }
    }
    ORIGINAL.get().map_or(1, |original| unsafe { (original.set_option)(encoder, option, value) })
}

pub(super) unsafe extern "C" fn encode(
    encoder: *mut c_void,
    picture: *const Picture,
    output: *mut Output,
) -> c_int {
    let Some(original) = ORIGINAL.get() else { return 1 };
    let seat = seat_of(encoder);
    let (Some(seat), Some(shown)) = (seat, unsafe { picture.as_ref() }) else {
        return unsafe { (original.encode)(encoder, picture, output) };
    };
    let mut state = seat.state.lock();
    if seat.has_company() && !state.is_apart() && !output.is_null() {
        match unsafe { state.share(encoder as usize, &seat, original, shown) } {
            Some(packet) => {
                unsafe { packet.hand_over(output, shown.time) };
                state.held = Some(packet);
                return 0;
            }
            None => {
                state.pause = (state.pause * 2).clamp(APART, LONGEST_APART);
                state.apart = Some(Instant::now() + state.pause);
            }
        }
    }
    state.leave(encoder as usize);
    if std::mem::take(&mut state.renew) | std::mem::take(&mut state.stale) {
        unsafe { (original.force_intra)(encoder, true, -1) };
    }
    COMPRESSED.fetch_add(1, Relaxed);
    unsafe { (original.encode)(encoder, picture, output) }
}

impl Seat {
    /// Есть ли ещё кто-то, кто может сжимать то же самое.
    fn has_company(&self) -> bool {
        let alike = |seat: &&Arc<Seat>| seat.shareable && seat.size == self.size;
        self.shareable && SEATS.lock().values().filter(alike).nth(1).is_some()
    }
}

impl State {
    fn is_apart(&mut self) -> bool {
        if self.apart.is_some_and(|until| until <= Instant::now()) {
            self.apart = None;
        }
        self.apart.is_some()
    }

    fn leave(&mut self, me: usize) {
        self.held = None;
        self.next = None;
        let Some(table) = self.table.take() else { return };
        self.stale = true;
        let mut tables = TABLES.lock();
        let mut left = table.lock();
        left.guests.remove(&me);
        if left.guests.is_empty() {
            tables.retain(|other| !Arc::ptr_eq(other, &table));
        }
    }

    /// Отставание. Возвращает `false`, если их слишком много.
    fn miss(&mut self) -> bool {
        if self.counting.is_none_or(|since| since.elapsed() > PATIENCE) {
            self.counting = Some(Instant::now());
            self.misses = 0;
        }
        self.misses += 1;
        self.misses <= MISSES
    }

    /// Кадр с общего стола. `None` — дальше лучше сжимать самому.
    unsafe fn share(
        &mut self,
        me: usize,
        seat: &Seat,
        original: &Methods,
        picture: &Picture,
    ) -> Option<Arc<Packet>> {
        let now = self.table.as_ref().map(|table| table.lock().feed);
        let feed = unsafe { feed(picture, now) }?;
        if now != Some(feed) {
            self.leave(me);
            self.sit_down(me, seat, original, feed)?;
        }
        let table = self.table.clone()?;
        let mut table = table.lock();
        if table.fits(self.rate.0, NARROW, me) {
            self.narrow = None;
        } else if self.narrow.get_or_insert_with(Instant::now).elapsed() > SETTLING {
            self.narrow = None;
            return None;
        }
        table.guests.insert(me, self.rate);
        unsafe { table.follow_rates(original) };

        if self.next.is_some_and(|next| next < table.oldest()) {
            self.next = None;
            if !self.miss() {
                return None;
            }
        }
        let renew = std::mem::take(&mut self.renew);
        let ready = match self.next {
            Some(next) => (next < table.head).then_some(next),
            None => table.last_key(),
        };
        let packet = match ready {
            Some(number) => {
                let packet = table.packet(number)?;
                if renew && packet.kind != KEY {
                    return Some(self.wait_for_key(&mut table));
                }
                self.next = Some(number + 1);
                REUSED.fetch_add(1, Relaxed);
                packet
            }
            // Полный кадр вне очереди сбил бы остальных со счёта: сначала пусть попробует тот,
            // кому и так сжимать следующий.
            None if self.next.is_none() && table.guests.len() > 1 && !table.renew => {
                self.wait_for_key(&mut table)
            }
            None => {
                table.renew |= renew || self.next.is_none();
                let packet = unsafe { table.compress(original, picture) }?;
                self.next = Some(table.head);
                packet
            }
        };
        Some(packet)
    }

    fn wait_for_key(&mut self, table: &mut Table) -> Arc<Packet> {
        table.renew = true;
        self.next = None;
        Packet::nothing()
    }

    /// Находит стол, где сжимают то же самое, или накрывает новый.
    fn sit_down(&mut self, me: usize, seat: &Seat, original: &Methods, feed: Feed) -> Option<()> {
        let mut tables = TABLES.lock();
        let found = tables.iter().find(|table| {
            let table = table.lock();
            table.size == seat.size && table.feed == feed
        });
        let table = match found.cloned() {
            Some(table) => table,
            None => {
                let table = Table::new(seat, original, feed, self.rate, self.format)?;
                let table = Arc::new(Mutex::new(table));
                tables.push(table.clone());
                table
            }
        };
        let mut place = table.lock();
        if !place.fits(self.rate.0, WIDE_ENOUGH, me) {
            return None;
        }
        place.guests.insert(me, self.rate);
        drop(place);
        self.table = Some(table);
        Some(())
    }
}

impl Table {
    fn new(
        seat: &Seat,
        original: &Methods,
        feed: Feed,
        rate: (c_int, f32),
        format: Option<c_int>,
    ) -> Option<Self> {
        let mut encoder: *mut *const Methods = ptr::null_mut();
        // SAFETY: все указатели ведут на живые локальные значения, методы — самого кодировщика.
        unsafe {
            if WelsCreateSVCEncoder(&mut encoder) != 0 || encoder.is_null() {
                return None;
            }
            let object = encoder.cast::<c_void>();
            if let Some((option, mut value)) = *QUIET.lock() {
                (original.set_option)(object, option, (&raw mut value).cast());
            }
            let mut params: Params = std::mem::zeroed();
            (original.defaults)(object, &mut params);
            let known = std::mem::offset_of!(Params, rest);
            ptr::copy_nonoverlapping(
                (&raw const seat.params).cast::<u8>(),
                (&raw mut params).cast(),
                known,
            );
            if (original.initialize_ext)(object, &mut params) != 0 {
                WelsDestroySVCEncoder(encoder);
                return None;
            }
            if let Some(mut format) = format {
                (original.set_option)(object, OPTION_FORMAT, (&raw mut format).cast());
            }
        }
        Some(Self {
            size: seat.size,
            feed,
            encoder: encoder as usize,
            packets: VecDeque::new(),
            head: 0,
            renew: false,
            guests: HashMap::new(),
            rate: (seat.params.bitrate.min(rate.0), 0.0),
            time: 0,
        })
    }

    /// Не слишком ли узок канал рядом с каналами остальных.
    fn fits(&self, bitrate: c_int, share: f32, me: usize) -> bool {
        let others = self.guests.iter().filter(|(guest, _)| **guest != me);
        let best = others.map(|(_, (rate, _))| *rate).max().unwrap_or(0);
        bitrate as f32 >= best as f32 * share
    }

    /// Общий кадр должен пройти в самый узкий из каналов, но слишком узкий остальных не тянет.
    unsafe fn follow_rates(&mut self, original: &Methods) {
        let rates = || self.guests.values().map(|(rate, _)| *rate);
        let least = (rates().max().unwrap_or(0) as f32 * NARROW) as c_int;
        let bitrate = rates().min().unwrap_or(0).max(least);
        let fps = self.guests.values().fold(0.0f32, |most, (_, fps)| most.max(*fps));
        let encoder = self.encoder as *mut c_void;
        if bitrate > 0 && bitrate != self.rate.0 {
            let mut value = Bitrate { layer: ALL_LAYERS, value: bitrate };
            unsafe { (original.set_option)(encoder, OPTION_BITRATE, (&raw mut value).cast()) };
            self.rate.0 = bitrate;
        }
        if fps > 0.0 && fps != self.rate.1 {
            let mut value = fps;
            unsafe { (original.set_option)(encoder, OPTION_FPS, (&raw mut value).cast()) };
            self.rate.1 = fps;
        }
    }

    fn oldest(&self) -> u64 {
        self.head - self.packets.len() as u64
    }

    fn packet(&self, number: u64) -> Option<Arc<Packet>> {
        self.packets.get(number.checked_sub(self.oldest())? as usize).cloned()
    }

    /// Последний полный кадр, если он только что сжат.
    fn last_key(&self) -> Option<u64> {
        let last = self.head.checked_sub(1)?;
        (self.packet(last)?.kind == KEY).then_some(last)
    }

    unsafe fn compress(&mut self, original: &Methods, picture: &Picture) -> Option<Arc<Packet>> {
        let encoder = self.encoder as *mut c_void;
        // Кадры приносят разные соединения, а время обязано идти вперёд.
        self.time = picture.time.max(self.time + 1);
        let picture = Picture { time: self.time, psnr: [false; 3], ..*picture };
        // SAFETY: нули — пустой ответ, а указатели в нём живы до следующего кадра.
        let packet = unsafe {
            if std::mem::take(&mut self.renew) {
                (original.force_intra)(encoder, true, -1);
            }
            let mut output: Box<Output> = Box::new(std::mem::zeroed());
            if (original.encode)(encoder, &picture, &mut *output) != 0 {
                return None;
            }
            Packet::copy(&output)
        };
        COMPRESSED.fetch_add(1, Relaxed);
        let packet = Arc::new(packet);
        self.packets.push_back(packet.clone());
        self.head += 1;
        if self.packets.len() > KEPT {
            self.packets.pop_front();
        }
        Some(packet)
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        let Some(original) = ORIGINAL.get() else { return };
        // SAFETY: кодировщик создан в `new`, и больше о нём никто не знает.
        unsafe {
            (original.uninitialize)(self.encoder as *mut c_void);
            WelsDestroySVCEncoder(self.encoder as *mut *const Methods);
        }
    }
}

impl Packet {
    /// Кадр пропущен: библиотека просто ничего не отправит.
    fn nothing() -> Arc<Self> {
        Arc::new(Self { kind: SKIPPED, size: 0, layers: Vec::new() })
    }

    /// # Safety
    /// Ответ должен быть от кодировщика, который после этого ещё ничего не сжимал.
    unsafe fn copy(output: &Output) -> Self {
        let layers = &output.layers[..output.count.clamp(0, 128) as usize];
        let layers = layers.iter().map(|layer| unsafe {
            let lengths = match layer.count {
                1.. => std::slice::from_raw_parts(layer.lengths, layer.count as usize).to_vec(),
                _ => Vec::new(),
            };
            let size = lengths.iter().map(|length| *length as usize).sum();
            let data = match size {
                0 => Vec::new(),
                _ => std::slice::from_raw_parts(layer.data, size).to_vec(),
            };
            (*layer, lengths, data)
        });
        Self { kind: output.kind, size: output.size, layers: layers.collect() }
    }

    /// # Safety
    /// `output` принадлежит вызвавшему, а пакет переживёт то, как тот его прочитает.
    unsafe fn hand_over(&self, output: *mut Output, time: i64) {
        unsafe {
            for (slot, (layer, lengths, data)) in self.layers.iter().enumerate() {
                (&raw mut (*output).layers[slot]).write(Layer {
                    lengths: lengths.as_ptr().cast_mut(),
                    data: data.as_ptr().cast_mut(),
                    ..*layer
                });
            }
            (*output).count = self.layers.len() as c_int;
            (*output).kind = self.kind;
            (*output).size = self.size;
            (*output).time = time;
        }
    }
}
