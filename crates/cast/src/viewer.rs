//! Сторона зрителя: собирает кадры из пакетов и просит то, чего не хватает.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use anyhow::Result;
use tokio::sync::oneshot;
use tokio::time::{Instant, sleep_until};

use crate::join::{Found, Reach, Refused, Who, enter, welcomed};
use crate::line::Line;
use crate::opus::Decoder;
use crate::reserve::Reserve;
use crate::wire::*;
use crate::{Lock, Pair, Picture, Ticket};

const ENTER: Duration = Duration::from_secs(10);
/// Стример мог сам ещё не вернуться на сервер: столько стучимся, даже если стрима там пока нет.
const RETURN: Duration = Duration::from_secs(12);
const HELLO_EVERY: Duration = Duration::from_secs(2);
const SILENT: Duration = Duration::from_secs(7);
/// Пакеты могли просто поменяться местами: просим повторить не сразу.
const SWAPPED: Duration = Duration::from_millis(8);
const ASK_AGAIN: Duration = Duration::from_millis(60);
/// Дольше потерянное не ждём: картинка застыла, и быстрее попросить полный кадр.
const GIVE_UP: Duration = Duration::from_millis(1200);
/// Пропажа длиннее — это обрыв, а не потеря.
const HOLE: i32 = 3000;
const KEY_EVERY: Duration = Duration::from_millis(1500);
/// Столько ждём опоздавший звук, потом заполняем пропуск.
const SOUND_WAITS: Duration = Duration::from_millis(90);
const SOUND_HOLE: i32 = 25;
/// В одном пакете звука столько секунд, а играем мы его кусочками вдвое короче.
const SOUND_LASTS: f64 = 0.02;
const PIECE: Duration = Duration::from_millis(10);
/// Показывать нечего уже столько: пора сказать, что стрим загружается.
const EMPTY: Duration = Duration::from_millis(400);
/// В тихом стриме без звука сервер молчит и дольше: он лишь отвечает на приветствия.
const DEAF: Duration = Duration::from_millis(2600);
/// Столько замираний за [`WATCH`] значат, что канал зрителю мал.
const FREEZES: usize = 4;
const WATCH: Duration = Duration::from_secs(20);
/// Кадры закрыты ключом, которого нам не дали.
const LOCKED: Duration = Duration::from_secs(4);

/// Стрим не помещается в канал зрителя.
pub const NARROW: &str = "канал узок";

#[derive(Debug)]
pub enum ViewerEvent {
    /// Сервер впустил.
    Up,
    /// Кадр и время, когда его показать: он может прийти и заранее.
    Picture(Picture, Instant),
    /// Кадры кончились, ждём; потом — снова есть.
    Empty(bool),
    /// 10 мс стерео 48 кГц.
    Sound(Vec<i16>),
    /// Стрим через сервер не идёт: канал узок или сервер пропал.
    Failed(&'static str),
}

type Sink = Box<dyn Fn(ViewerEvent) + Send + Sync>;

/// Просмотр стрима. Заканчивается, когда этот объект исчезает.
pub struct Viewer {
    _stop: oneshot::Sender<()>,
    ask: tokio::sync::mpsc::UnboundedSender<Wish>,
}

enum Wish {
    Key,
    Slow(Duration),
}

impl Viewer {
    /// События приходят из задачи просмотра, и держать её нельзя.
    pub fn start(
        ticket: Ticket,
        pair: Pair,
        reach: Reach,
        sink: impl Fn(ViewerEvent) + Send + Sync + 'static,
    ) -> Result<Self> {
        let (stop, stopped) = oneshot::channel();
        let (ask, asked) = tokio::sync::mpsc::unbounded_channel();
        let (line, decoder) = (Line::new()?, Decoder::new()?);
        let locks = vec![Lock::new(ticket.epoch, &ticket.key)];
        let sink: Sink = Box::new(sink);
        tokio::spawn(async move {
            let work = async {
                let who = Who::Viewer { group: &ticket.group, pass: &ticket.pass };
                let found = match enter(&line, &ticket.at, &who, Some(&reach), ENTER).await {
                    Ok(found) => found,
                    Err(error) => {
                        tracing::info!("стрим через медиасервер: {error:#}");
                        return sink(ViewerEvent::Failed("не соединиться"));
                    }
                };
                sink(ViewerEvent::Up);
                let show = Show::new(&line, &ticket, &reach, &sink, pair, found, locks, decoder);
                let why = show.run(asked).await;
                sink(ViewerEvent::Failed(why));
            };
            tokio::select! {
                () = work => {}
                _ = stopped => {}
            }
        });
        Ok(Self { _stop: stop, ask })
    }

    /// Плееру не хватает кадров: нужен полный.
    pub fn refresh(&self) {
        let _ = self.ask.send(Wish::Key);
    }

    /// Компьютер зрителя не успел показать кадр на столько.
    pub fn slow(&self, late: Duration) {
        let _ = self.ask.send(Wish::Slow(late));
    }
}

struct Partial {
    parts: Vec<Option<Vec<u8>>>,
    missing: u16,
    flags: u8,
    since: Instant,
}

struct Gap {
    since: Instant,
    asked: Option<Instant>,
}

struct Show<'a> {
    line: &'a Line,
    ticket: &'a Ticket,
    reach: &'a Reach,
    sink: &'a Sink,
    pair: Pair,
    found: Found,
    locks: Vec<Lock>,
    decoder: Decoder,

    nonce: Nonce,
    greeted: Instant,
    heard: Instant,
    /// Старший из пришедших номеров.
    high: Option<u32>,
    gaps: BTreeMap<u32, Gap>,

    pictures: BTreeMap<u32, Partial>,
    /// Какой кадр показывать следующим; пусто — ждём полного.
    next: Option<u32>,
    /// Старше этого уже показали или бросили.
    passed: Option<u32>,
    key_asked: Option<Instant>,
    freezes: Vec<Instant>,
    locked: Option<Instant>,

    sounds: BTreeMap<u32, (Vec<u8>, Instant)>,
    sound: Option<u32>,
    /// От какого номера считаем время звука.
    sound_from: Option<u32>,
    /// Насколько отстаёт звук, который уже отдан; запас тает — его надо нагонять.
    sound_hold: Duration,
    /// Кусочек, который склеится со следующим.
    spare: Option<Vec<i16>>,
    reserve: Reserve,
    empty: bool,
}

impl<'a> Show<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        line: &'a Line,
        ticket: &'a Ticket,
        reach: &'a Reach,
        sink: &'a Sink,
        pair: Pair,
        found: Found,
        locks: Vec<Lock>,
        decoder: Decoder,
    ) -> Self {
        let now = Instant::now();
        Self {
            line,
            ticket,
            reach,
            sink,
            pair,
            found,
            locks,
            decoder,
            nonce: [0; 8],
            greeted: now,
            heard: now,
            high: None,
            gaps: BTreeMap::new(),
            pictures: BTreeMap::new(),
            next: None,
            passed: None,
            key_asked: None,
            freezes: Vec::new(),
            locked: None,
            sounds: BTreeMap::new(),
            sound: None,
            sound_from: None,
            sound_hold: Duration::ZERO,
            spare: None,
            reserve: Reserve::new(now),
            empty: false,
        }
    }

    /// Показывает стрим, пока может. Отвечает, почему перестал.
    async fn run(mut self, mut asked: tokio::sync::mpsc::UnboundedReceiver<Wish>) -> &'static str {
        // Прощаемся, даже если просмотр прервали: иначе сервер ещё долго слал бы нам пакеты.
        let _bye = Bye { line: self.line, found: self.found };
        let mut buffer = [0; 2048];
        loop {
            let now = Instant::now();
            if now - self.greeted >= HELLO_EVERY {
                self.greeted = now;
                self.nonce = p2c_crypto::random().unwrap_or_default();
                self.tell(KEEP, &[]).await;
                self.line.send(&hello(&self.nonce), self.found.at).await;
            }
            if now - self.heard > SILENT && !self.come_back().await {
                return "медиасервер пропал";
            }
            self.mend(now).await;
            self.reserve.calm(now);
            self.tell_empty(now);
            // С запасом и сдаёмся не сразу: каждое замирание тогда дольше.
            let watch = WATCH + self.reserve.hold() * FREEZES as u32;
            self.freezes.retain(|at| now - *at < watch);
            if self.freezes.len() >= FREEZES {
                return NARROW;
            }
            if self.locked.is_some_and(|since| now - since > LOCKED) {
                return "сменился ключ";
            }
            let busy = !self.gaps.is_empty() || !self.sounds.is_empty();
            let wake = now + Duration::from_millis(if busy { 5 } else { 100 });
            tokio::select! {
                (data, from) = self.line.recv(&mut buffer) => {
                    if from == self.found.at {
                        self.on_packet(data).await;
                    }
                }
                Some(wish) = asked.recv() => match wish {
                    Wish::Key => self.want_key().await,
                    Wish::Slow(late) => {
                        let now = Instant::now();
                        self.reserve.jerk(self.reserve.hold() + late, now);
                    }
                },
                () = sleep_until(wake) => {}
            }
        }
    }

    async fn tell(&self, kind: u8, more: &[u8]) {
        self.line.send(&packet(kind, &[&self.found.session, more]), self.found.at).await;
    }

    async fn on_packet(&mut self, data: &[u8]) {
        if welcomed(data, &self.nonce).is_some() {
            self.heard = Instant::now();
            return;
        }
        let Some((&[MARK, kind], body)) = data.split_first_chunk::<2>() else { return };
        match kind {
            CAST => {
                self.heard = Instant::now();
                if let Some(piece) = Piece::read(body) {
                    self.on_piece(piece).await;
                }
            }
            END if body == self.found.session => {
                self.heard = self.heard.checked_sub(2 * SILENT).unwrap_or(self.heard);
            }
            _ => {}
        }
    }

    async fn on_piece(&mut self, piece: Piece<'_>) {
        let now = Instant::now();
        let step = self.high.map_or(1, |high| ahead(piece.number, high));
        if step.abs() > HOLE {
            // Стример начал счёт заново.
            self.forget();
            self.high = Some(piece.number);
        } else if step > 0 {
            for lost in 1..step {
                let number = piece.number.wrapping_sub(lost as u32);
                self.gaps.insert(number, Gap { since: now, asked: None });
            }
            self.high = Some(piece.number);
        } else if self.gaps.remove(&piece.number).is_none() {
            return;
        }
        match piece.flags {
            SOUND if piece.parts == 1 => self.on_sound(piece.frame, piece.data, now),
            LOCK => {
                if let Some(data) = self.gather(LOCK, &piece, now) {
                    self.on_lock(&data);
                }
            }
            0 | KEY => {
                let old = |line: Option<u32>| line.is_some_and(|one| ahead(piece.frame, one) <= 0);
                if !old(self.passed) {
                    self.gather(0, &piece, now);
                    self.show(now).await;
                }
            }
            _ => {}
        }
    }

    /// Кладёт кусочек на место. Собранное целиком отдаёт сразу, а картинки — по очереди, в `show`.
    fn gather(&mut self, kind: u8, piece: &Piece, now: Instant) -> Option<Vec<u8>> {
        // Ключи лежат отдельно от кадров: счёт у них свой.
        let place = if kind == LOCK { u32::MAX - piece.frame } else { piece.frame };
        let partial = self.pictures.entry(place).or_insert_with(|| Partial {
            parts: vec![None; piece.parts.into()],
            missing: piece.parts,
            flags: piece.flags,
            since: now,
        });
        let part = partial.parts.get_mut(usize::from(piece.part))?;
        if part.is_none() {
            *part = Some(piece.data.to_vec());
            partial.missing -= 1;
        }
        if kind != LOCK || partial.missing > 0 {
            return None;
        }
        let whole = self.pictures.remove(&place)?;
        Some(whole.parts.into_iter().flatten().flatten().collect())
    }

    fn on_lock(&mut self, data: &[u8]) {
        let Some((epoch, list)) = data.split_first_chunk::<4>() else { return };
        let epoch = u32::from_be_bytes(*epoch);
        let label = format!("lock/{epoch}");
        // Номер, ключ и печать: 24 + 32 + 16.
        let own = list.as_chunks::<72>().0.iter().find_map(|sealed| {
            let key = self.pair.0.open(&label, sealed).ok()?;
            <[u8; 32]>::try_from(key).ok()
        });
        if let Some(key) = own {
            self.locks.push(Lock::new(epoch, &key));
            // Прежний ещё пригодится опоздавшим кадрам.
            if self.locks.len() > 3 {
                self.locks.remove(0);
            }
        }
    }

    fn open(&mut self, kind: u8, frame: u32, data: &[u8], now: Instant) -> Option<Vec<u8>> {
        let plain = self.locks.iter().rev().find_map(|lock| lock.open(kind, frame, data));
        match plain {
            Some(_) => self.locked = None,
            None => drop(self.locked.get_or_insert(now)),
        }
        plain
    }

    /// Показывает всё, что готово, строго по порядку.
    async fn show(&mut self, now: Instant) {
        loop {
            let ready = |partial: &Partial| partial.missing == 0;
            let next = match self.next {
                Some(next) => next,
                None => {
                    let whole = self.pictures.iter().rev().filter(|(_, p)| p.flags == KEY);
                    match whole.filter(|(_, p)| ready(p)).map(|(frame, _)| *frame).next() {
                        Some(frame) => frame,
                        None => return,
                    }
                }
            };
            if !self.pictures.get(&next).is_some_and(ready) {
                return;
            }
            let Some(partial) = self.pictures.remove(&next) else { return };
            self.next = Some(next.wrapping_add(1));
            self.passed = Some(next);
            self.pictures.retain(|frame, partial| partial.flags == LOCK || ahead(*frame, next) > 0);
            let data: Vec<u8> = partial.parts.into_iter().flatten().flatten().collect();
            let Some(plain) = self.open(partial.flags, next, &data, now) else {
                // Следующие кадры опираются на этот.
                self.next = None;
                self.want_key().await;
                continue;
            };
            let Some((head, data)) = plain.split_first_chunk::<12>() else { continue };
            let short = |at: usize| u32::from(u16::from_be_bytes([head[at], head[at + 1]]));
            let time = head[4..].first_chunk::<8>().map_or(0, |time| i64::from_be_bytes(*time));
            let picture = Picture {
                width: short(0),
                height: short(2),
                key: partial.flags == KEY,
                time,
                data: data.to_vec(),
            };
            let due = self.reserve.picture(time, now);
            (self.sink)(ViewerEvent::Picture(picture, due));
        }
    }

    fn on_sound(&mut self, number: u32, data: &[u8], now: Instant) {
        if let Some(next) = self.sound {
            let step = ahead(number, next);
            if step < 0 && step > -SOUND_HOLE * 4 - self.held_sounds() {
                return;
            }
            if step.abs() > SOUND_HOLE * 4 + self.held_sounds() {
                self.sounds.clear();
                self.sound = Some(number);
            }
        } else {
            self.sound = Some(number);
        }
        let stamp = self.sound_time(number);
        self.reserve.sound(stamp, now);
        self.sounds.insert(number, (data.to_vec(), now));
        self.play(now);
    }

    fn play(&mut self, now: Instant) {
        while let Some(next) = self.sound {
            if self.sounds.is_empty() {
                return;
            }
            let stamp = self.sound_time(next);
            let due = self.reserve.sound_due(stamp);
            if !self.reserve.hold().is_zero() && due.is_some_and(|due| due > now) {
                return;
            }
            let data = match self.sounds.remove(&next) {
                Some((data, _)) => self.open(SOUND, next, &data, now),
                None => {
                    // Пропуск заполняем, только когда ждать уже поздно.
                    let late = self.sounds.values().any(|(_, at)| now - *at >= SOUND_WAITS);
                    if !late {
                        return;
                    }
                    #[cfg(test)]
                    crate::tests::sound_filled();
                    None
                }
            };
            self.sound = Some(next.wrapping_add(1));
            if let Some(samples) = self.decoder.decode(data.as_deref()) {
                for piece in samples.chunks(960) {
                    self.give(piece.to_vec());
                }
            }
        }
    }

    fn sound_time(&mut self, number: u32) -> f64 {
        let from = *self.sound_from.get_or_insert(number);
        f64::from(ahead(number, from)) * SOUND_LASTS
    }

    /// Сколько пакетов звука лежит в запасе.
    fn held_sounds(&self) -> i32 {
        (self.reserve.hold().as_secs_f64() / SOUND_LASTS) as i32
    }

    /// Отдаёт кусочек звука. Если запас тает, время от времени два соседних склеиваются в один: так
    /// звук идёт чуть быстрее, а щелчка не слышно.
    fn give(&mut self, piece: Vec<i16>) {
        let hold = self.reserve.hold();
        if hold >= self.sound_hold {
            self.sound_hold = hold;
        }
        let piece = match self.spare.take() {
            Some(first) => blend(&first, &piece),
            None if self.sound_hold - hold >= PIECE => {
                self.sound_hold -= PIECE;
                self.spare = Some(piece);
                return;
            }
            None => piece,
        };
        (self.sink)(ViewerEvent::Sound(piece));
    }

    /// Говорит, когда показывать стало нечего и когда кадры пошли снова.
    fn tell_empty(&mut self, now: Instant) {
        let first = self.pictures.values().filter(|p| p.flags != LOCK).map(|p| p.since).min();
        let wait = EMPTY + self.reserve.hold();
        let stuck = first.is_some_and(|since| now - since > wait);
        let empty = self.high.is_some() && (stuck || now - self.heard > DEAF + self.reserve.hold());
        if empty != self.empty {
            self.empty = empty;
            (self.sink)(ViewerEvent::Empty(empty));
        }
    }

    /// Просит потерянное, а безнадёжное бросает.
    async fn mend(&mut self, now: Instant) {
        self.play(now);
        let mut wanted = Vec::new();
        // Пока есть запас, потерянное ещё успеет прийти.
        let give_up = GIVE_UP + self.reserve.hold();
        self.gaps.retain(|_, gap| now - gap.since < give_up);
        for (number, gap) in &mut self.gaps {
            let due = gap.asked.is_none_or(|asked| now - asked >= ASK_AGAIN);
            if now - gap.since >= SWAPPED && due && wanted.len() < ASK {
                gap.asked = Some(now);
                wanted.push(*number);
            }
        }
        if !wanted.is_empty() {
            self.line.send(&list(WANT, &self.found.session, &wanted), self.found.at).await;
        }
        // Кадр не собрать: дальше только с полного.
        let first = self.pictures.values().filter(|p| p.flags != LOCK).map(|p| p.since).min();
        if self.next.is_some() && first.is_some_and(|since| now - since > give_up) {
            self.next = None;
            self.freezes.push(now);
            self.reserve.jerk(give_up, now);
            self.show(now).await;
        }
        if self.next.is_none() && self.high.is_some() {
            let newest: BTreeSet<u32> =
                self.pictures.iter().filter(|(_, p)| p.flags == KEY).map(|(f, _)| *f).collect();
            // Начало кадра, до которого полного не было, показать уже не выйдет.
            let from = newest.last().copied();
            self.pictures.retain(|frame, partial| {
                partial.flags == LOCK
                    || from.is_some_and(|from| ahead(*frame, from) >= 0)
                    || now - partial.since < give_up
            });
            self.want_key().await;
        }
    }

    async fn want_key(&mut self) {
        if self.key_asked.is_none_or(|asked| asked.elapsed() >= KEY_EVERY) {
            self.key_asked = Some(Instant::now());
            self.tell(KEYASK, &[]).await;
        }
    }

    fn forget(&mut self) {
        self.gaps.clear();
        self.pictures.clear();
        self.sounds.clear();
        (self.high, self.next, self.passed, self.sound) = (None, None, None, None);
        (self.sound_from, self.spare) = (None, None);
        self.reserve.restart();
    }

    async fn come_back(&mut self) -> bool {
        let end = Instant::now() + RETURN;
        let who = Who::Viewer { group: &self.ticket.group, pass: &self.ticket.pass };
        while Instant::now() < end {
            let left = end.saturating_duration_since(Instant::now());
            match enter(self.line, &self.ticket.at, &who, Some(self.reach), left).await {
                Ok(found) => {
                    self.found = found;
                    self.heard = Instant::now();
                    self.forget();
                    return true;
                }
                Err(error) if matches!(error.downcast_ref(), Some(Refused::Full)) => return false,
                Err(_) => tokio::time::sleep(Duration::from_millis(400)).await,
            }
        }
        false
    }
}

/// Два кусочка стерео звука в одном: первый плавно переходит во второй.
fn blend(first: &[i16], second: &[i16]) -> Vec<i16> {
    let long = first.len().max(1) as f32;
    let mix = |(at, (a, b)): (usize, (&i16, &i16))| {
        let share = (at / 2 * 2) as f32 / long;
        (f32::from(*a) * (1.0 - share) + f32::from(*b) * share) as i16
    };
    first.iter().zip(second).enumerate().map(mix).collect()
}

struct Bye<'a> {
    line: &'a Line,
    found: Found,
}

impl Drop for Bye<'_> {
    fn drop(&mut self) {
        self.line.send_now(&packet(END, &[&self.found.session]), self.found.at);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn two_pieces_of_sound_become_one_without_a_click() {
        let (first, second) = ([1000; 960], [-1000; 960]);
        let one = super::blend(&first, &second);
        assert_eq!((one.len(), one[0], one[1]), (960, 1000, 1000));
        assert!(one[959] <= -990);
        assert!(one.windows(2).all(|two| (0..=5).contains(&(two[0] - two[1]))));
    }
}
