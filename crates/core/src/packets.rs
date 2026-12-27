//! Стримы, которые распаковывает сама страница: видеокартой, как плеер на сайте. Здесь лежит лишь
//! хвост каждого стрима, пока страница его не заберёт.
//!
//! Кадры опираются на предыдущие, поэтому пропускать их нельзя: начать можно только с полного, а
//! дальше брать все подряд. Полные приходят редко, раз в минуту. Кто не успел или пришёл посреди,
//! тому нужно новое соединение: оно с полного кадра и начинается.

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

    pub fn forget(&self, link: LinkId) {
        self.streams.lock().remove(&link);
        self.given.lock().retain(|(_, one), _| *one != link);
    }

    /// Всё, чего у зрителя ещё не было. `None` — часть он упустил, нужно новое соединение.
    pub async fn wait(&self, link: LinkId, viewer: &str) -> Option<Vec<u8>> {
        let end = Instant::now() + PATIENCE;
        loop {
            // Сначала встаём в очередь, потом смотрим: иначе кадр проскочил бы между ними.
            let fresh = self.fresh.notified();
            let packed = self.take(link, viewer)?;
            if !packed.is_empty() || timeout_at(end, fresh).await.is_err() {
                return Some(packed);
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
        VideoPacket { link, width: 640, height: 360, key, time, plain: true, data }
    }

    /// Номера кадров в ответе.
    fn numbers(packed: &[u8]) -> Vec<u8> {
        let mut rest = packed;
        let mut found = Vec::new();
        while !rest.is_empty() {
            let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            assert_eq!(f64::from_le_bytes(rest[16..24].try_into().unwrap()) as i64 / 16, {
                i64::from(rest[24])
            });
            found.push(rest[24]);
            rest = &rest[24 + size..];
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
