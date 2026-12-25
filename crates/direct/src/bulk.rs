//! Файлы любого размера: получатель сам просит куски и сам решает, сколько их просить сразу.
//!
//! Отправитель ничего не помнит, он лишь отвечает на просьбы, поэтому продолжить можно с любого
//! места. Скорость подбирается по задержке, как в LEDBAT (RFC 6817): как только пакеты начинают
//! копиться в очереди роутера, просим меньше. Так файл не мешает идущему разговору.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::Instant;

/// Столько данных в одном куске: вместе с заголовками пакет проходит через любую сеть.
pub const PIECE: usize = 1100;
/// Сколько кусков просят одним пакетом.
const BATCH: u64 = 64;
/// Насколько первый нужный кусок может отстать от последнего запрошенного.
const AHEAD: u64 = 8192;
/// Какую очередь в сети мы вправе создать.
const TARGET: f64 = 0.05;
const FIRST_WINDOW: f64 = 32.0;
const LEAST_WINDOW: f64 = 4.0;
/// Плохая связь теряет пакеты и без очередей, и замедляться из-за этого незачем. Но если теряется
/// больше такой доли, мы просим больше, чем сеть готова пропустить.
const HEAVY: f64 = 0.35;
/// Пакеты в сети обгоняют друг друга, и это ещё не потеря.
const OVERTAKEN: u64 = 48;
const LEAST_WAIT: Duration = Duration::from_millis(300);
const LONGEST_WAIT: Duration = Duration::from_secs(3);
/// Как долго помнить наименьшую задержку: дорога могла смениться.
const MEMORY: Duration = Duration::from_secs(30);

/// Имя файла для обеих сторон.
pub type FileId = [u8; 16];

/// Кусок по порядку или известие, что файла у собеседника больше нет.
pub type Portion = Result<Vec<u8>, Gone>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gone;

#[derive(Debug)]
pub(crate) struct Request {
    pub file: FileId,
    pub size: u64,
    /// С какого куска продолжать.
    pub from: u64,
    pub sink: mpsc::Sender<Portion>,
}

struct Asked {
    since: Instant,
    turn: u64,
}

/// Один файл, который мы сейчас получаем.
pub(crate) struct Fetch {
    pub file: FileId,
    sink: mpsc::Sender<Portion>,
    /// Всего кусков и размер последнего.
    count: u64,
    tail: usize,
    /// Первый, которого ещё нет; всё до него уже отдано.
    base: u64,
    /// Первый, о котором ещё не просили.
    next: u64,
    got: BTreeMap<u64, Vec<u8>>,
    asked: BTreeMap<u64, Asked>,
    lost: BTreeSet<u64>,
    turn: u64,
    newest: u64,
    window: f64,
    /// До первой заминки разгоняемся быстро.
    racing: bool,
    smooth: f64,
    /// Наименьшая задержка за прошлый и за этот отрезок времени.
    least: [f64; 2],
    least_since: Instant,
    slowed: Instant,
    /// Сколько кусков с тех пор пришло и потерялось.
    came: f64,
    missed: f64,
}

impl Fetch {
    pub fn new(request: Request, now: Instant) -> Self {
        let Request { file, size, from, sink } = request;
        let count = size.div_ceil(PIECE as u64);
        let tail = match (size % PIECE as u64) as usize {
            0 => PIECE,
            rest => rest,
        };
        Self {
            file,
            sink,
            count,
            tail,
            base: from,
            next: from,
            got: BTreeMap::new(),
            asked: BTreeMap::new(),
            lost: BTreeSet::new(),
            turn: 0,
            newest: 0,
            window: FIRST_WINDOW,
            racing: true,
            smooth: 0.0,
            least: [f64::INFINITY; 2],
            least_since: now,
            slowed: now,
            came: 0.0,
            missed: 0.0,
        }
    }

    /// Всё получено, или файл больше никому не нужен.
    pub fn is_over(&self) -> bool {
        self.base >= self.count || self.sink.is_closed()
    }

    pub fn fail(&self) {
        let _ = self.sink.try_send(Err(Gone));
    }

    /// Что просить сейчас: первый кусок и отметки о нём и следующих за ним.
    pub fn ask(&mut self, now: Instant) -> Vec<(u64, u64)> {
        let mut asks: Vec<(u64, u64)> = Vec::new();
        // Просьбы по одному куску съели бы обратный канал, поэтому копим их.
        let free = self.window - self.asked.len() as f64;
        if free < (self.window / 4.0).min(16.0) && !self.asked.is_empty() {
            return asks;
        }
        // Диск не успевает — не просим лишнего: принятое ждёт в памяти.
        let limit = (self.base + AHEAD).min(self.count);
        while (self.asked.len() as f64) < self.window {
            let index = match self.lost.pop_first() {
                Some(index) => index,
                None if self.next < limit => {
                    self.next += 1;
                    self.next - 1
                }
                None => break,
            };
            self.turn += 1;
            self.asked.insert(index, Asked { since: now, turn: self.turn });
            match asks.last_mut() {
                Some((first, bits)) if index > *first && index - *first < BATCH => {
                    *bits |= 1 << (index - *first);
                }
                _ => asks.push((index, 1)),
            }
        }
        asks
    }

    /// Принимает кусок. Чужие, лишние и не того размера отбрасываются.
    pub fn take(&mut self, index: u64, data: &[u8], now: Instant) {
        let fits = if index + 1 == self.count { self.tail } else { PIECE };
        if index < self.base || index >= self.next || data.len() != fits {
            return;
        }
        if let Some(asked) = self.asked.remove(&index) {
            self.newest = self.newest.max(asked.turn);
            self.measure((now - asked.since).as_secs_f64(), now);
        }
        self.lost.remove(&index);
        self.got.entry(index).or_insert_with(|| data.to_vec());
        // Просили раньше, чем этот, а он уже здесь: наверное, потерялся.
        let newest = self.newest;
        self.give_up(now, |asked| asked.turn + OVERTAKEN < newest);
        self.hand_over();
    }

    /// Отдаёт куски по порядку, пока есть куда.
    pub fn hand_over(&mut self) {
        while let Some(data) = self.got.remove(&self.base) {
            match self.sink.try_send(Ok(data)) {
                Ok(()) => self.base += 1,
                Err(error) => {
                    if let mpsc::error::TrySendError::Full(Ok(data)) = error {
                        self.got.insert(self.base, data);
                    }
                    return;
                }
            }
        }
    }

    pub fn beat(&mut self, now: Instant) {
        let wait = Duration::from_secs_f64(self.smooth * 2.0 + TARGET).max(LEAST_WAIT);
        let wait = wait.min(LONGEST_WAIT);
        self.give_up(now, |asked| now - asked.since > wait);
        self.hand_over();
    }

    fn give_up(&mut self, now: Instant, late: impl Fn(&Asked) -> bool) {
        let late = self.asked.iter().filter(|(_, asked)| late(asked)).map(|(index, _)| *index);
        let late: Vec<u64> = late.collect();
        if late.is_empty() {
            return;
        }
        self.missed += late.len() as f64;
        for index in late {
            self.asked.remove(&index);
            self.lost.insert(index);
        }
        if self.queue() > TARGET / 2.0 || self.missed > HEAVY * (self.came + self.missed) {
            self.slow_down(now, 0.7);
        }
    }

    /// Сколько времени пакеты стоят в очереди.
    fn queue(&self) -> f64 {
        self.smooth - self.least[0].min(self.least[1])
    }

    /// За один оборот пакета замедляемся один раз: потери обычно идут пачкой.
    fn slow_down(&mut self, now: Instant, share: f64) {
        self.racing = false;
        if (now - self.slowed).as_secs_f64() > self.smooth {
            self.slowed = now;
            self.window = (self.window * share).max(LEAST_WINDOW);
            (self.came, self.missed) = (0.0, 0.0);
        }
    }

    fn measure(&mut self, delay: f64, now: Instant) {
        self.smooth = if self.smooth == 0.0 { delay } else { self.smooth * 0.9 + delay * 0.1 };
        if now - self.least_since > MEMORY {
            self.least = [self.least[1], f64::INFINITY];
            self.least_since = now;
        }
        self.least[1] = self.least[1].min(delay);
        let queue = self.queue();
        self.came += 1.0;
        if self.came + self.missed > 1000.0 {
            (self.came, self.missed) = (self.came / 2.0, self.missed / 2.0);
        }
        if self.racing {
            self.window += 1.0;
            if queue > TARGET {
                self.slow_down(now, 0.7);
            }
        } else {
            let step = ((TARGET - queue) / TARGET).clamp(-1.0, 1.0);
            self.window += step * 4.0 / self.window.max(1.0).sqrt();
        }
        self.window = self.window.clamp(LEAST_WINDOW, AHEAD as f64);
    }
}

/// Просьба собеседника о кусках файла.
#[derive(Debug)]
pub struct Wish {
    pub file: FileId,
    pub(crate) token: u32,
    pub(crate) first: u64,
    pub(crate) bits: u64,
}

impl Wish {
    /// Номера кусков: каждый начинается с байта `номер * PIECE`.
    pub fn pieces(&self) -> impl Iterator<Item = u64> + use<> {
        let (first, bits) = (self.first, self.bits);
        (0..BATCH).filter(move |bit| bits >> bit & 1 == 1).filter_map(move |b| first.checked_add(b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fetch(size: u64, from: u64, room: usize) -> (Fetch, mpsc::Receiver<Portion>) {
        let (sink, got) = mpsc::channel(room);
        (Fetch::new(Request { file: [1; 16], size, from, sink }, Instant::now()), got)
    }

    fn wishes(asks: &[(u64, u64)]) -> Vec<u64> {
        let wish = |&(first, bits): &(u64, u64)| Wish { file: [1; 16], token: 0, first, bits };
        asks.iter().flat_map(|ask| wish(ask).pieces()).collect()
    }

    #[test]
    fn pieces_are_handed_over_in_order() {
        let (mut fetch, mut got) = fetch(PIECE as u64 * 3 + 5, 1, 99);
        let now = Instant::now();
        assert_eq!(wishes(&fetch.ask(now)), [1, 2, 3], "начали не с того места");
        fetch.take(3, &[3; 5], now);
        fetch.take(2, &[2; PIECE], now);
        assert!(got.try_recv().is_err());
        fetch.take(0, &[9; PIECE], now);
        fetch.take(1, &[9; 7], now);
        fetch.take(4, &[9; PIECE], now);
        assert!(got.try_recv().is_err(), "приняли лишнее");
        fetch.take(1, &[1; PIECE], now);
        fetch.take(1, &[8; PIECE], now);
        assert!(fetch.is_over());
        let all: Vec<_> = std::iter::from_fn(|| got.try_recv().ok()).flatten().collect();
        assert_eq!(all, [vec![1; PIECE], vec![2; PIECE], vec![3; 5]]);
    }

    #[test]
    fn slow_disk_stops_the_asking() {
        let (mut fetch, _got) = fetch(u64::MAX, 0, 1);
        let now = Instant::now();
        let mut asked = 0;
        for _ in 0..10_000 {
            for index in wishes(&fetch.ask(now)) {
                asked = asked.max(index);
                fetch.take(index, &[0; PIECE], now);
            }
        }
        assert!(asked <= AHEAD, "в памяти копится весь файл: {asked}");
    }
}
