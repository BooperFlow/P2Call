//! Стримы, которые распаковывает сама страница: видеокартой, как плеер на сайте. Здесь лежит лишь
//! хвост каждого стрима, пока страница его не заберёт.
//!
//! Кадры опираются на предыдущие, поэтому пропускать их нельзя: начать можно только с полного, а
//! дальше брать все подряд. Полные приходят редко. Кто не успел или пришёл посреди, для того полный
//! кадр просят у собеседника.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use p2c_calls::{LinkId, VideoPacket};
use parking_lot::Mutex;
use tokio::sync::Notify;
use tokio::time::{Instant, timeout_at};

/// Дольше страница не ждёт: стрим мог закончиться.
const PATIENCE: Duration = Duration::from_millis(500);
/// Столько помним зрителя, который больше не просит кадров.
const GONE: Duration = Duration::from_secs(10);
/// Насколько можно отстать: догонять дольше пары секунд незачем, проще начать заново.
const KEPT: usize = 150;
const KEPT_BYTES: usize = 12 << 20;
/// Ответ странице, которой кадров уже не хватает.
const LOST: u8 = 1;
/// Кадры кончились не у страницы, а у нас: стрим загружается.
const EMPTY: u8 = 2;

#[derive(Default)]
pub struct PacketHub {
    streams: Mutex<HashMap<LinkId, Tail>>,
    /// Какой кадр нужен зрителю следующим.
    given: Mutex<HashMap<(String, LinkId), (u64, Instant)>>,
    fresh: Notify,
}

#[derive(Default)]
struct Tail {
    packets: VecDeque<VideoPacket>,
    /// Номер первого из лежащих кадров.
    first: u64,
    bytes: usize,
    /// Сеть встала, и новых кадров пока нет.
    empty: bool,
}

impl PacketHub {
    pub fn store(&self, packet: VideoPacket) {
        let mut streams = self.streams.lock();
        let tail = streams.entry(packet.link).or_default();
        if packet.key {
            // До полного кадра показывать уже нечего: с него картинка начинается заново.
            tail.first += tail.packets.len() as u64;
            tail.packets.clear();
            tail.bytes = 0;
        }
        tail.bytes += packet.data.len();
        tail.packets.push_back(packet);
        while tail.packets.len() > KEPT || (tail.bytes > KEPT_BYTES && tail.packets.len() > 1) {
            tail.bytes -= tail.packets.pop_front().map_or(0, |old| old.data.len());
            tail.first += 1;
        }
        drop(streams);
        self.fresh.notify_waiters();
    }

    pub fn empty(&self, link: LinkId, empty: bool) {
        self.streams.lock().entry(link).or_default().empty = empty;
        self.fresh.notify_waiters();
    }

    pub fn forget(&self, link: LinkId) {
        self.streams.lock().remove(&link);
        self.given.lock().retain(|(_, one), _| *one != link);
    }

    /// Всё, чего у зрителя ещё не было. `None` — часть он упустил, нужен полный кадр.
    pub async fn wait(&self, link: LinkId, viewer: &str) -> Option<Vec<u8>> {
        let end = Instant::now() + PATIENCE;
        loop {
            // Сначала встаём в очередь, потом смотрим: иначе кадр проскочил бы между ними.
            let fresh = self.fresh.notified();
            let packed = self.take(link, viewer)?;
            if !packed.is_empty() {
                return Some(packed);
            }
            if timeout_at(end, fresh).await.is_err() {
                let empty = self.streams.lock().get(&link).is_some_and(|tail| tail.empty);
                return Some(if empty { vec![EMPTY] } else { packed });
            }
        }
    }

    fn take(&self, link: LinkId, viewer: &str) -> Option<Vec<u8>> {
        let streams = self.streams.lock();
        let Some(tail) = streams.get(&link).filter(|tail| !tail.packets.is_empty()) else {
            return Some(Vec::new());
        };
        let mut given = self.given.lock();
        let who = (viewer.to_owned(), link);
        let starts = tail.packets[0].key;
        let next = match given.get(&who) {
            Some((next, _)) if *next >= tail.first => *next,
            _ if starts => tail.first,
            _ => return None,
        };
        given.retain(|_, (_, when)| when.elapsed() < GONE);
        given.insert(who, (tail.first + tail.packets.len() as u64, Instant::now()));
        let mut packed = Vec::new();
        for packet in tail.packets.range((next - tail.first) as usize..) {
            for value in [packet.data.len() as u32, packet.key.into(), packet.width, packet.height]
            {
                packed.extend_from_slice(&value.to_le_bytes());
            }
            packed.extend_from_slice(&(packet.time as f64).to_le_bytes());
            // Через сколько миллисекунд показать; не число — сразу.
            let wait = packet.due.map_or(f64::NAN, |due| {
                let now = std::time::Instant::now();
                (due.saturating_duration_since(now).as_secs_f64()
                    - now.saturating_duration_since(due).as_secs_f64())
                    * 1000.0
            });
            packed.extend_from_slice(&wait.to_le_bytes());
            packed.extend_from_slice(&packet.data);
        }
        Some(packed)
    }
}

/// Что ответить странице.
pub fn reply(packed: Option<Vec<u8>>) -> Vec<u8> {
    packed.unwrap_or_else(|| vec![LOST])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(link: LinkId, number: u8, key: bool) -> VideoPacket {
        let (time, data) = (i64::from(number) * 16, vec![number; 3]);
        VideoPacket { link, width: 640, height: 360, key, time, plain: true, due: None, data }
    }

    /// Номера кадров в ответе.
    fn numbers(packed: &[u8]) -> Vec<u8> {
        let mut rest = packed;
        let mut found = Vec::new();
        while !rest.is_empty() {
            let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            assert_eq!(f64::from_le_bytes(rest[16..24].try_into().unwrap()) as i64 / 16, {
                i64::from(rest[32])
            });
            found.push(rest[32]);
            rest = &rest[32 + size..];
        }
        found
    }

    #[tokio::test]
    async fn every_viewer_gets_all_frames_in_order_from_a_whole_one() {
        let hub = PacketHub::default();
        assert_eq!(hub.wait(1, "а").await, Some(Vec::new()), "стрима ещё нет");
        for number in 0..5 {
            hub.store(packet(1, number, number == 0));
        }
        hub.store(packet(2, 77, true));
        assert_eq!(numbers(&hub.wait(1, "а").await.unwrap()), [0, 1, 2, 3, 4]);
        hub.store(packet(1, 5, false));
        assert_eq!(numbers(&hub.wait(1, "а").await.unwrap()), [5]);
        assert_eq!(numbers(&hub.wait(1, "б").await.unwrap()), [0, 1, 2, 3, 4, 5]);
        hub.store(packet(1, 6, false));
        hub.store(packet(1, 7, true));
        hub.store(packet(1, 8, false));
        assert_eq!(numbers(&hub.wait(1, "а").await.unwrap()), [7, 8], "полный кадр всё обновил");
    }

    #[tokio::test]
    async fn frames_say_when_to_show_them_and_silence_says_why() {
        let hub = PacketHub::default();
        let due = Some(std::time::Instant::now() + Duration::from_secs(2));
        hub.store(VideoPacket { due, ..packet(1, 0, true) });
        hub.store(packet(1, 1, false));
        let packed = hub.wait(1, "а").await.unwrap();
        let wait = |at: usize| f64::from_le_bytes(packed[at + 24..at + 32].try_into().unwrap());
        assert!((1500.0..=2000.0).contains(&wait(0)) && wait(35).is_nan());
        hub.empty(1, true);
        assert_eq!(hub.wait(1, "а").await, Some(vec![EMPTY]));
        hub.empty(1, false);
        assert_eq!(hub.wait(1, "а").await, Some(Vec::new()));
    }

    #[tokio::test]
    async fn who_missed_a_frame_is_told_so() {
        let hub = PacketHub::default();
        hub.store(packet(1, 0, true));
        hub.wait(1, "а").await.unwrap();
        for _ in 0..=KEPT {
            hub.store(packet(1, 1, false));
        }
        assert_eq!(hub.wait(1, "а").await, None, "отстал");
        assert_eq!(hub.wait(1, "б").await, None, "пришёл посреди стрима");
        assert_eq!(reply(None), [LOST]);
        hub.store(packet(1, 2, true));
        assert_eq!(numbers(&hub.wait(1, "а").await.unwrap()), [2]);
        assert_eq!(numbers(&hub.wait(1, "б").await.unwrap()), [2]);
    }
}
