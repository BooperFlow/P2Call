//! Последние кадры видео. Интерфейс сам забирает их, когда готов рисовать, поэтому
//! медленная отрисовка пропускает кадры, а не копит очередь.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Duration;

use p2c_calls::{FrameSource, VideoFrame};
use p2c_shared::{FRAME_HEADER, i420_len};
use parking_lot::Mutex;
use tokio::sync::Notify;
use tokio::time::{Instant, timeout_at};

/// Дольше страница не ждёт: стрим мог закончиться, а картинка — уйти с экрана.
const PATIENCE: Duration = Duration::from_millis(500);
/// Столько помним зрителя, который больше не просит кадров.
const GONE: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct VideoHub {
    frames: Mutex<HashMap<FrameSource, (u32, Arc<VideoFrame>)>>,
    counter: AtomicU32,
    /// Какой кадр каждый зритель получил последним: он просит сразу несколько, и повторы ему
    /// ни к чему.
    given: Mutex<HashMap<String, (u32, Instant)>>,
    fresh: Notify,
}

impl VideoHub {
    pub fn store(&self, frame: Arc<VideoFrame>) {
        let sane = frame.width > 0
            && frame.height > 0
            && frame.data.len() >= i420_len(frame.width as usize, frame.height as usize);
        if sane {
            let number = self.counter.fetch_add(1, Relaxed).wrapping_add(1).max(1);
            self.frames.lock().insert(frame.source, (number, frame));
            self.fresh.notify_waiters();
        }
    }

    pub fn forget(&self, source: FrameSource) {
        self.frames.lock().remove(&source);
    }

    pub fn clear(&self) {
        self.frames.lock().clear();
    }

    /// Кадр, которого у зрителя ещё не было, уменьшенный примерно до `max_width`. Если такого
    /// нет, ждёт недолго и возвращает пустоту.
    pub async fn wait(&self, source: FrameSource, viewer: &str, max_width: u32) -> Vec<u8> {
        let end = Instant::now() + PATIENCE;
        loop {
            // Сначала встаём в очередь, потом смотрим: иначе кадр проскочил бы между ними.
            let fresh = self.fresh.notified();
            if let Some((number, frame)) = self.take(source, viewer) {
                return pack(number, &frame, max_width);
            }
            if timeout_at(end, fresh).await.is_err() {
                return Vec::new();
            }
        }
    }

    fn take(&self, source: FrameSource, viewer: &str) -> Option<(u32, Arc<VideoFrame>)> {
        let mut given = self.given.lock();
        let (number, frame) = self.frames.lock().get(&source).cloned()?;
        if given.get(viewer).is_some_and(|(last, _)| *last == number) {
            return None;
        }
        given.retain(|_, (_, when)| when.elapsed() < GONE);
        given.insert(viewer.to_owned(), (number, Instant::now()));
        Some((number, frame))
    }
}

fn pack(number: u32, frame: &VideoFrame, max_width: u32) -> Vec<u8> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let factor = (width / max_width.max(16) as usize).clamp(1, 8);
    let (out_width, out_height) = (width / factor, height / factor);
    let mut packet = Vec::with_capacity(FRAME_HEADER + i420_len(out_width, out_height));
    for value in [number, out_width as u32, out_height as u32, frame.rotation] {
        packet.extend_from_slice(&value.to_le_bytes());
    }
    let (chroma_width, chroma_height) = (width.div_ceil(2), height.div_ceil(2));
    let (luma, chroma) = frame.data.split_at(width * height);
    let (u, v) = chroma.split_at(chroma_width * chroma_height);
    shrink(luma, width, factor, out_width, out_height, &mut packet);
    let (cw, ch) = (out_width.div_ceil(2), out_height.div_ceil(2));
    shrink(u, chroma_width, factor, cw, ch, &mut packet);
    shrink(v, chroma_width, factor, cw, ch, &mut packet);
    packet
}

/// Уменьшает плоскость усреднением квадратов `factor × factor`.
fn shrink(
    plane: &[u8],
    stride: usize,
    factor: usize,
    out_width: usize,
    out_height: usize,
    out: &mut Vec<u8>,
) {
    if factor == 1 {
        out.extend_from_slice(&plane[..out_width * out_height]);
        return;
    }
    let rows = plane.len() / stride;
    let mut sums = vec![0u32; out_width];
    for y in 0..out_height {
        sums.fill(0);
        let mut count = 0;
        for row in (y * factor..(y + 1) * factor).take_while(|row| *row < rows) {
            count += 1;
            let line = &plane[row * stride..(row + 1) * stride];
            for (x, sum) in sums.iter_mut().enumerate() {
                let from = (x * factor).min(stride - 1);
                let cells = &line[from..(from + factor).min(stride)];
                *sum += cells.iter().map(|c| *c as u32).sum::<u32>() / cells.len() as u32;
            }
        }
        out.extend(sums.iter().map(|sum| (sum / count.max(1)) as u8));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32, height: u32) -> Arc<VideoFrame> {
        Arc::new(picture(width, height))
    }

    fn picture(width: u32, height: u32) -> VideoFrame {
        let (w, h) = (width as usize, height as usize);
        let mut data = vec![100; w * h];
        data.extend(vec![50; w.div_ceil(2) * h.div_ceil(2)]);
        data.extend(vec![200; w.div_ceil(2) * h.div_ceil(2)]);
        VideoFrame { source: FrameSource::Remote(1), width, height, rotation: 90, data }
    }

    #[test]
    fn packets_have_exact_size_for_any_scale() {
        for (width, height) in [(1920, 1080), (853, 479), (17, 3), (2, 2)] {
            for max in [16, 320, 700, 4000] {
                let packet = pack(1, &frame(width, height), max);
                let field = |i: usize| {
                    u32::from_le_bytes(packet[i * 4..i * 4 + 4].try_into().unwrap()) as usize
                };
                let (w, h) = (field(1), field(2));
                assert_eq!(packet.len(), FRAME_HEADER + i420_len(w, h), "{width}x{height}/{max}");
                assert_eq!(field(3), 90);
                assert_eq!(packet[FRAME_HEADER], 100);
                assert_eq!(*packet.last().unwrap(), 200);
            }
        }
    }

    fn number(packet: &[u8]) -> u32 {
        u32::from_le_bytes(packet[..4].try_into().unwrap())
    }

    #[tokio::test]
    async fn waiting_ends_with_the_very_next_frame() {
        let hub = Arc::new(VideoHub::default());
        let source = FrameSource::Remote(1);
        hub.store(frame(64, 64));
        let first = number(&hub.wait(source, "я", 100).await);
        let started = Instant::now();
        let late = hub.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let other = VideoFrame { source: FrameSource::Remote(2), ..picture(64, 64) };
            late.store(Arc::new(other));
            tokio::time::sleep(Duration::from_millis(30)).await;
            late.store(frame(64, 64));
        });
        assert!(number(&hub.wait(source, "я", 100).await) > first);
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(55) && waited < PATIENCE, "{waited:?}");
        assert!(hub.wait(source, "я", 100).await.is_empty(), "нового нет — ожидание кончается");
    }

    #[tokio::test]
    async fn every_viewer_gets_each_frame_once() {
        let hub = Arc::new(VideoHub::default());
        let source = FrameSource::Remote(1);
        let feed = hub.clone();
        tokio::spawn(async move {
            for _ in 0..10 {
                tokio::time::sleep(Duration::from_millis(20)).await;
                feed.store(frame(64, 64));
            }
        });
        // Двое смотрят один стрим, и каждый просит по два кадра разом.
        let ask = |viewer: &'static str| {
            let hub = hub.clone();
            tokio::spawn(async move {
                let mut got = Vec::new();
                loop {
                    let packet = hub.wait(source, viewer, 100).await;
                    if packet.is_empty() {
                        return got;
                    }
                    got.push(number(&packet));
                }
            })
        };
        let asks = ["я", "я", "окно", "окно"].map(ask);
        let mut got = Vec::new();
        for ask in asks {
            got.push(ask.await.unwrap());
        }
        for pair in got.chunks(2) {
            let mut all = pair.concat();
            all.sort();
            assert_eq!(all, (1..=10).collect::<Vec<u32>>());
        }
    }

    #[tokio::test]
    async fn broken_frames_are_skipped() {
        let hub = VideoHub::default();
        let source = FrameSource::Remote(1);
        hub.store(Arc::new(VideoFrame { data: vec![0; 10], ..picture(64, 64) }));
        assert!(hub.wait(source, "я", 100).await.is_empty());
    }
}
