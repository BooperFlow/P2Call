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

#[derive(Default)]
pub struct VideoHub {
    frames: Mutex<HashMap<FrameSource, (u32, Arc<VideoFrame>)>>,
    counter: AtomicU32,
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

    /// То же, что [`Self::packet`], но ждёт кадра, если его ещё нет.
    pub async fn wait(&self, source: FrameSource, after: u32, max_width: u32) -> Vec<u8> {
        let end = Instant::now() + PATIENCE;
        loop {
            // Сначала встаём в очередь, потом смотрим: иначе кадр проскочил бы между ними.
            let fresh = self.fresh.notified();
            let packet = self.packet(source, after, max_width);
            if !packet.is_empty() || timeout_at(end, fresh).await.is_err() {
                return packet;
            }
        }
    }

    /// Кадр новее `after`, уменьшенный примерно до `max_width`; пусто, если нового нет.
    pub fn packet(&self, source: FrameSource, after: u32, max_width: u32) -> Vec<u8> {
        let Some((number, frame)) = self.frames.lock().get(&source).cloned() else {
            return Vec::new();
        };
        if number == after {
            return Vec::new();
        }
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
        let hub = VideoHub::default();
        for (width, height) in [(1920, 1080), (853, 479), (17, 3), (2, 2)] {
            hub.store(frame(width, height));
            for max in [16, 320, 700, 4000] {
                let packet = hub.packet(FrameSource::Remote(1), 0, max);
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

    #[tokio::test]
    async fn waiting_ends_with_the_very_next_frame() {
        let hub = Arc::new(VideoHub::default());
        let source = FrameSource::Remote(1);
        hub.store(frame(64, 64));
        let number = u32::from_le_bytes(hub.packet(source, 0, 100)[..4].try_into().unwrap());
        let started = Instant::now();
        let late = hub.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let other = VideoFrame { source: FrameSource::Remote(2), ..picture(64, 64) };
            late.store(Arc::new(other));
            tokio::time::sleep(Duration::from_millis(30)).await;
            late.store(frame(64, 64));
        });
        let packet = hub.wait(source, number, 100).await;
        assert!(u32::from_le_bytes(packet[..4].try_into().unwrap()) > number);
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(55) && waited < PATIENCE, "{waited:?}");
        let last = u32::from_le_bytes(packet[..4].try_into().unwrap());
        assert!(hub.wait(source, last, 100).await.is_empty(), "нового нет — ожидание кончается");
    }

    #[test]
    fn repeated_and_broken_frames_are_skipped() {
        let hub = VideoHub::default();
        let source = FrameSource::Remote(1);
        assert!(hub.packet(source, 0, 100).is_empty());
        hub.store(frame(64, 64));
        let number = u32::from_le_bytes(hub.packet(source, 0, 100)[..4].try_into().unwrap());
        assert!(hub.packet(source, number, 100).is_empty());
        hub.store(Arc::new(VideoFrame { data: vec![0; 10], ..picture(64, 64) }));
        assert!(hub.packet(source, number, 100).is_empty());
    }
}
