//! Сторона стримера: одна копия каждого кадра уходит на сервер.

use std::collections::{BTreeMap, VecDeque};
use std::net::SocketAddrV4;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use parking_lot::Mutex;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until};

use crate::join::{Found, Place, Reach, Refused, Who, enter};
use crate::line::Line;
use crate::opus::{Encoder, SAMPLES};
use crate::wire::*;
use crate::{Lock, Pair, Picture, Ticket};

const ENTER: Duration = Duration::from_secs(12);
const KEEP_EVERY: Duration = Duration::from_secs(1);
/// Сервер рассказывает о себе четыре раза в секунду. Молчит столько — возвращаемся к нему заново.
const SILENT: Duration = Duration::from_secs(3);
/// Столько отправленного помним: сервер может попросить повторить.
const TAIL: usize = 8192;
/// Полный кадр велик, и разом его в сеть не выпускают. Байт в секунду, не меньше.
const PACE: f64 = 3_500_000.0;
const BURST: f64 = 16_000.0;
/// Сколько наблюдать, прежде чем решить, что канал до сервера узок.
const WATCH: Duration = Duration::from_secs(5);
const LOSSY: f64 = 0.08;
const LATE: u16 = 700;

/// Один из пущенных зрителей.
pub type Guest = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostEvent {
    /// Кому-то нужен полный кадр.
    KeyWanted,
    /// Канал до сервера не успевает.
    Narrow,
    /// Сервера больше нет.
    Gone,
}

enum Order {
    Picture(Picture),
    Sound(Box<[i16; SAMPLES]>),
    /// Кто-то ушёл: дальше другой ключ. Внутри — он же, запечатанный для каждого оставшегося.
    Lock(Lock, Vec<u8>),
    Call(Vec<SocketAddrV4>),
}

struct Shared {
    key: [u8; 32],
    epoch: u32,
    guests: BTreeMap<Guest, Pair>,
    next: Guest,
    found: Found,
    road: bool,
    /// Звук приходит кусочками по 10 мс, а сжимаем по 20.
    sound: Vec<i16>,
}

/// Идущая раздача. Заканчивается, когда этот объект исчезает.
pub struct Host {
    orders: mpsc::UnboundedSender<Order>,
    shared: Arc<Mutex<Shared>>,
    group: [u8; 16],
    pass: [u8; 32],
    alive: Arc<AtomicBool>,
}

impl Host {
    /// Начинает раздачу. События приходят из задачи раздачи, и держать её нельзя.
    pub async fn open(
        place: Place,
        reach: Option<Reach>,
        events: impl Fn(HostEvent) + Send + Sync + 'static,
    ) -> Result<Self> {
        let group = p2c_crypto::random()?;
        let line = Line::new()?;
        let who = Who::Host { place: &place, group: &group };
        let found = enter(&line, &place.at, &who, reach.as_ref(), ENTER).await?;
        let shared = Arc::new(Mutex::new(Shared {
            key: p2c_crypto::random()?,
            epoch: 1,
            guests: BTreeMap::new(),
            next: 1,
            found,
            road: place.road,
            sound: Vec::new(),
        }));
        let lock = Lock::new(1, &shared.lock().key);
        let pass = viewer_key(&place.password, &group);
        let (orders, inbox) = mpsc::unbounded_channel();
        let alive = Arc::new(AtomicBool::new(true));
        let work = Work {
            line,
            place,
            reach,
            group,
            found,
            shared: shared.clone(),
            events: Box::new(events),
            lock,
            encoder: Encoder::new()?,
            queue: VecDeque::new(),
            tail: VecDeque::new(),
            next: 0,
            frames: 0,
            sounds: 0,
            began: Instant::now(),
            credit: BURST,
            counted: Instant::now(),
            heard: Instant::now(),
            kept: Instant::now(),
            health: Health::default(),
        };
        let living = alive.clone();
        tokio::spawn(async move {
            work.run(inbox).await;
            living.store(false, Ordering::Relaxed);
        });
        Ok(Self { orders, shared, group, pass, alive })
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    pub fn found(&self) -> Found {
        self.shared.lock().found
    }

    pub fn picture(&self, picture: Picture) {
        if !self.shared.lock().guests.is_empty() {
            let _ = self.orders.send(Order::Picture(picture));
        }
    }

    /// Стереозвук 48 кГц любыми кусочками.
    pub fn sound(&self, samples: &[i16]) {
        let mut shared = self.shared.lock();
        if shared.guests.is_empty() {
            shared.sound.clear();
            return;
        }
        shared.sound.extend_from_slice(samples);
        while let Some(piece) = shared.sound.first_chunk::<SAMPLES>().copied() {
            shared.sound.drain(..SAMPLES);
            let _ = self.orders.send(Order::Sound(Box::new(piece)));
        }
    }

    /// Пускает зрителя.
    pub fn admit(&self, pair: Pair) -> (Guest, Ticket) {
        let mut shared = self.shared.lock();
        let guest = shared.next;
        shared.next += 1;
        shared.guests.insert(guest, pair);
        let Found { at, external, local, .. } = shared.found;
        // Домашний адрес впереди: кто рядом с сервером, тому незачем ходить через интернет.
        let mut places: Vec<_> = local.into_iter().chain(external).collect();
        if !shared.road && !places.contains(&at) && !at.ip().is_loopback() {
            places.push(at);
        }
        if places.is_empty() || !shared.road && at.ip().is_loopback() {
            places = vec![at];
        }
        let ticket = Ticket {
            at: places,
            group: self.group,
            pass: self.pass,
            key: shared.key,
            epoch: shared.epoch,
        };
        (guest, ticket)
    }

    /// Зритель ушёл: всё, что пойдёт дальше, он уже не откроет.
    pub fn dismiss(&self, guest: Guest) {
        let mut shared = self.shared.lock();
        if shared.guests.remove(&guest).is_none() || shared.guests.is_empty() {
            return;
        }
        let Ok(key) = p2c_crypto::random() else { return };
        shared.key = key;
        shared.epoch += 1;
        let label = format!("lock/{}", shared.epoch);
        let sealed = shared.guests.values().filter_map(|pair| pair.0.seal(&label, &key).ok());
        let list = sealed.collect::<Vec<_>>().concat();
        let _ = self.orders.send(Order::Lock(Lock::new(shared.epoch, &key), list));
    }

    /// Просит сервер пойти навстречу зрителю, который иначе к нему не достучится.
    pub fn call(&self, addresses: Vec<SocketAddrV4>) {
        let _ = self.orders.send(Order::Call(addresses));
    }
}

/// Кусочек, который ждёт отправки. Номер он получит, когда уйдёт.
struct Waiting {
    frame: u32,
    part: u16,
    parts: u16,
    flags: u8,
    data: Vec<u8>,
}

struct Work {
    line: Line,
    place: Place,
    reach: Option<Reach>,
    group: [u8; 16],
    found: Found,
    shared: Arc<Mutex<Shared>>,
    events: Box<dyn Fn(HostEvent) + Send + Sync>,
    lock: Lock,
    encoder: Encoder,
    queue: VecDeque<Waiting>,
    /// Последние отправленные пакеты; у последнего номер `next - 1`.
    tail: VecDeque<Vec<u8>>,
    next: u32,
    frames: u32,
    sounds: u32,
    began: Instant,
    credit: f64,
    counted: Instant,
    heard: Instant,
    kept: Instant,
    health: Health,
}

impl Work {
    async fn run(mut self, mut inbox: mpsc::UnboundedReceiver<Order>) {
        let mut buffer = [0; 2048];
        loop {
            self.release().await;
            let now = Instant::now();
            if now - self.kept >= KEEP_EVERY {
                self.kept = now;
                self.line.send(&packet(KEEP, &[&self.found.session]), self.found.at).await;
            }
            if now - self.heard > SILENT && !self.come_back(&mut inbox).await {
                (self.events)(HostEvent::Gone);
                return;
            }
            let pause = if self.queue.is_empty() { 50 } else { 1 };
            let wake = Instant::now() + Duration::from_millis(pause);
            tokio::select! {
                order = inbox.recv() => match order {
                    Some(order) => self.on_order(order).await,
                    None => {
                        self.line.send(&packet(END, &[&self.found.session]), self.found.at).await;
                        return;
                    }
                },
                (data, from) = self.line.recv(&mut buffer) => {
                    if from == self.found.at {
                        self.on_packet(data).await;
                    }
                }
                () = sleep_until(wake) => {}
            }
        }
    }

    async fn on_order(&mut self, order: Order) {
        match order {
            Order::Picture(picture) => {
                let mut plain = Vec::with_capacity(picture.data.len() + 12);
                plain.extend_from_slice(&(picture.width as u16).to_be_bytes());
                plain.extend_from_slice(&(picture.height as u16).to_be_bytes());
                plain.extend_from_slice(&picture.time.to_be_bytes());
                plain.extend_from_slice(&picture.data);
                self.frames = self.frames.wrapping_add(1);
                let flags = if picture.key { KEY } else { 0 };
                self.cut(self.frames, flags, &plain);
            }
            Order::Sound(samples) => {
                self.sounds = self.sounds.wrapping_add(1);
                let Some(data) = self.encoder.encode(&samples) else { return };
                let Ok(data) = self.lock.close(SOUND, self.sounds, &data) else { return };
                // Звук не стоит в очереди за большим кадром.
                let piece = Waiting { frame: self.sounds, part: 0, parts: 1, flags: SOUND, data };
                self.send(piece).await;
            }
            Order::Lock(lock, list) => {
                let plain = [&lock.epoch.to_be_bytes()[..], &list].concat();
                self.pieces(lock.epoch, LOCK, &plain);
                self.lock = lock;
            }
            Order::Call(list) => {
                let list = addresses(&list);
                self.line.send(&packet(CALL, &[&self.found.session, &list]), self.found.at).await;
            }
        }
    }

    fn cut(&mut self, frame: u32, flags: u8, plain: &[u8]) {
        // Полный ли кадр, сервер видит, но подменить эту метку не может.
        match self.lock.close(flags, frame, plain) {
            Ok(sealed) => self.pieces(frame, flags, &sealed),
            Err(error) => tracing::warn!("кадр стрима: {error:#}"),
        }
    }

    fn pieces(&mut self, frame: u32, flags: u8, data: &[u8]) {
        let parts = data.len().div_ceil(PIECE);
        let Ok(parts) = u16::try_from(parts) else { return };
        for (part, data) in (0..).zip(data.chunks(PIECE)) {
            self.queue.push_back(Waiting { frame, part, parts, flags, data: data.to_vec() });
        }
    }

    fn time(&self) -> u32 {
        self.began.elapsed().as_millis() as u32
    }

    async fn send(&mut self, piece: Waiting) {
        let Waiting { frame, part, parts, flags, data } = piece;
        // Время ставим только сейчас: по нему сервер судит, не копятся ли пакеты по дороге.
        let time = self.time();
        let piece = Piece { number: self.next, frame, part, parts, flags, time, data: &data };
        let ready = piece.write(&self.found.session);
        self.next = self.next.wrapping_add(1);
        self.line.send(&ready, self.found.at).await;
        self.health.sent += 1;
        self.credit -= ready.len() as f64;
        self.tail.push_back(ready);
        if self.tail.len() > TAIL {
            self.tail.pop_front();
        }
    }

    /// Выпускает из очереди, сколько можно сейчас.
    async fn release(&mut self) {
        let now = Instant::now();
        let passed = (now - self.counted).as_secs_f64();
        self.counted = now;
        // Система будит нас неточно, поэтому долг за это время отдаём сразу.
        let most = BURST.max(passed * PACE);
        self.credit = (self.credit + passed * PACE).min(most);
        while self.credit > 0.0
            && let Some(piece) = self.queue.pop_front()
        {
            self.send(piece).await;
        }
    }

    async fn on_packet(&mut self, data: &[u8]) {
        let Some((&[MARK, kind], body)) = data.split_first_chunk::<2>() else { return };
        let Some(body) = body.strip_prefix(&self.found.session) else { return };
        match kind {
            MISS => {
                let oldest = self.next.wrapping_sub(self.tail.len() as u32);
                for number in numbers(body).take(ASK) {
                    let place = number.wrapping_sub(oldest) as usize;
                    if let Some(ready) = self.tail.get(place) {
                        self.line.send(ready, self.found.at).await;
                        self.health.repeated += 1;
                    }
                }
            }
            REPORT if body.len() >= 17 => {
                self.heard = Instant::now();
                if body[16] & 1 != 0 {
                    (self.events)(HostEvent::KeyWanted);
                }
                let late = u16::from_be_bytes([body[14], body[15]]);
                if self.health.look(self.heard, late) {
                    (self.events)(HostEvent::Narrow);
                }
            }
            // Сервер нас забыл: его перезапускали или у нас сменился адрес.
            END => self.heard = self.heard.checked_sub(2 * SILENT).unwrap_or(self.heard),
            _ => {}
        }
    }

    /// Возвращается на сервер после обрыва. Зрители при этом остаются.
    async fn come_back(&mut self, inbox: &mut mpsc::UnboundedReceiver<Order>) -> bool {
        tracing::info!("стрим: медиасервер замолчал, возвращаемся");
        let end = Instant::now() + ENTER;
        // Адрес мог смениться: пробуем все известные.
        let mut places = vec![self.found.at];
        places.extend(self.place.at.iter().filter(|at| **at != self.found.at));
        let found = loop {
            let who = Who::Host { place: &self.place, group: &self.group };
            let left = end.saturating_duration_since(Instant::now());
            match enter(&self.line, &places, &who, self.reach.as_ref(), left).await {
                Ok(found) => break found,
                Err(error) if error.is::<Refused>() || Instant::now() >= end => {
                    tracing::info!("стрим: {error:#}");
                    return false;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        };
        self.found = found;
        self.shared.lock().found = found;
        self.heard = Instant::now();
        self.queue.clear();
        self.tail.clear();
        self.health = Health::default();
        // Накопившиеся за это время кадры уже никому не нужны, а смену ключа терять нельзя.
        while let Ok(order) = inbox.try_recv() {
            if !matches!(order, Order::Picture(_) | Order::Sound(_)) {
                self.on_order(order).await;
            }
        }
        (self.events)(HostEvent::KeyWanted);
        true
    }
}

/// Успевает ли канал до сервера.
#[derive(Default)]
struct Health {
    since: Option<Instant>,
    sent: u64,
    repeated: u64,
    /// Сколько отчётов подряд пакеты опаздывали.
    late: u32,
    reports: u32,
}

impl Health {
    /// `true` — уже несколько секунд не успевает.
    fn look(&mut self, now: Instant, late: u16) -> bool {
        let since = *self.since.get_or_insert(now);
        self.reports += 1;
        self.late += u32::from(late > LATE);
        if now - since < WATCH {
            return false;
        }
        let lossy = self.sent > 200 && self.repeated as f64 > self.sent as f64 * LOSSY;
        let slow = self.late * 3 > self.reports * 2;
        *self = Self::default();
        lossy || slow
    }
}
