//! Две стороны разговора и то, чем их проверяют.
#![allow(dead_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use p2c_calls::*;
use tokio::sync::mpsc;
use tokio::time::{Instant, interval, timeout};

pub const VOICE: LinkId = 1;
pub const STREAM: LinkId = 2;
pub const TONE: f32 = 440.0;
pub const GREY: u8 = 180;
pub const SIZE: VideoSize = VideoSize { width: 320, height: 180, fps: 30 };

pub type Events = mpsc::UnboundedReceiver<EngineEvent>;

pub struct Side {
    pub engine: Arc<CallEngine>,
    pub events: Events,
}

/// Два движка, чьи сигналы доходят друг до друга с задержкой, как через настоящий сервер.
pub fn sides(delay: Duration) -> ([Side; 2], Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let make = || {
        let (events, received) = mpsc::unbounded_channel();
        let (signal, signals) = mpsc::unbounded_channel();
        let engine = CallEngine::new(Box::new(move |event| match event {
            EngineEvent::Signal { link, data } => drop(signal.send((link, data))),
            other => drop(events.send(other)),
        }));
        (Side { engine: Arc::new(engine.unwrap()), events: received }, signals)
    };
    let ((a, from_a), (b, from_b)) = (make(), make());
    for (target, mut signals) in [(b.engine.clone(), from_a), (a.engine.clone(), from_b)] {
        let count = count.clone();
        tokio::spawn(async move {
            while let Some((link, data)) = signals.recv().await {
                count.fetch_add(1, Relaxed);
                tokio::time::sleep(delay).await;
                let _ = target.signal(link, &data).await;
            }
        });
    }
    ([a, b], count)
}

pub async fn wait<T>(side: &mut Side, mut check: impl FnMut(EngineEvent) -> Option<T>) -> T {
    let search = async {
        loop {
            if let Some(found) = check(side.events.recv().await.expect("движок остановлен"))
            {
                return found;
            }
        }
    };
    timeout(Duration::from_secs(20), search).await.expect("не дождались")
}

pub async fn connect(a: &mut Side, b: &mut Side, link: LinkId, keys: [u8; 2], tracks: [Tracks; 2]) {
    connect_as(a, b, link, keys, tracks, false).await;
}

/// С `packed` вторая сторона получает видео сжатым.
pub async fn connect_as(
    a: &mut Side,
    b: &mut Side,
    link: LinkId,
    keys: [u8; 2],
    tracks: [Tracks; 2],
    packed: bool,
) {
    let [ours, theirs] = tracks;
    b.engine.open(link, &[keys[1]; 256], false, Paths::default(), theirs, packed).await.unwrap();
    a.engine.open(link, &[keys[0]; 256], true, Paths::default(), ours, false).await.unwrap();
}

pub async fn connected(side: &mut Side, wanted: LinkId) {
    wait(side, |event| {
        let EngineEvent::Connection { link, state } = event else { return None };
        (link == wanted && state == ConnectionState::Connected).then_some(())
    })
    .await;
}

pub fn hum(engine: Arc<CallEngine>, link: LinkId, channels: usize) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = interval(Duration::from_millis(10));
        for start in (0..).step_by(480) {
            tick.tick().await;
            let sound = (start..start + 480).flat_map(|i| {
                let phase = i as f32 * TONE / 48_000.0;
                let sample = ((phase.fract() * std::f32::consts::TAU).sin() * 12_000.0) as i16;
                std::iter::repeat_n(sample, channels)
            });
            let _ = engine.send_audio(link, &sound.collect::<Vec<_>>()).await;
        }
    })
}

/// Доля энергии звука, которая приходится на частоту тона: 1 — чистый тон, 0 — его нет.
pub fn purity(samples: &[f32]) -> f32 {
    let (mut re, mut im, mut energy) = (0.0, 0.0, 0.0);
    for (i, sample) in samples.iter().enumerate() {
        let (sin, cos) = ((i as f32 * TONE / 48_000.0).fract() * std::f32::consts::TAU).sin_cos();
        re += sample * cos;
        im += sample * sin;
        energy += sample * sample;
    }
    2.0 * (re * re + im * im) / (samples.len() as f32 * energy.max(1.0))
}

pub async fn hears(side: &mut Side, wanted: LinkId) {
    let mut heard = Vec::new();
    wait(side, |event| {
        let EngineEvent::Audio(people) = event else { return None };
        for (_, stereo) in people.iter().filter(|(link, _)| *link == wanted) {
            assert_eq!(stereo.len(), 960, "ждём 10 мс стерео");
            heard.extend(stereo.chunks(2).map(|pair| f32::from(pair[0])));
        }
        // Начало искажено подстройкой буферов, поэтому слушаем последние 200 мс.
        let last = &heard[heard.len().saturating_sub(9_600)..];
        let loud = last.iter().fold(0.0f32, |m, s| m.max(s.abs())) > 6_000.0;
        (last.len() == 9_600 && loud && purity(last) > 0.95).then_some(())
    })
    .await;
}

pub fn show(engine: Arc<CallEngine>, link: LinkId) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let (width, height) = (SIZE.width as u32, SIZE.height as u32);
        let mut data = vec![GREY; (width * height) as usize];
        data.resize(data.len() * 3 / 2, 128);
        let source = FrameSource::Own(Capture::Screen);
        let frame = VideoFrame { source, width, height, rotation: 0, data };
        let start = Instant::now();
        let mut tick = interval(Duration::from_millis(33));
        loop {
            tick.tick().await;
            let _ = engine.send_video(link, &frame, start.elapsed().as_millis() as i64).await;
        }
    })
}

pub const LARGE: VideoSize = VideoSize { width: 1280, height: 720, fps: 30 };

/// Крупная картинка, где внизу едет полоса. С `noisy` в ней столько мелочей, что узкому каналу её
/// не передать.
pub fn film(engine: Arc<CallEngine>, link: LinkId, noisy: bool) -> tokio::task::JoinHandle<()> {
    let (width, height) = (LARGE.width as usize, LARGE.height as usize);
    tokio::spawn(async move {
        let mut tick = interval(Duration::from_millis(33));
        let (start, mut seed) = (Instant::now(), 1u32);
        let mut number = 0;
        loop {
            tick.tick().await;
            number += 1;
            let mut data = vec![200; width * height];
            for row in 500..height - 20 {
                let line = &mut data[row * width..][..width];
                if noisy {
                    for point in line {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        *point = 100 + (seed >> 26) as u8;
                    }
                } else {
                    line[number * 16 % (width - 64)..][..64].fill(60);
                }
            }
            data.resize(data.len() * 3 / 2, 128);
            let source = FrameSource::Own(Capture::Screen);
            let (width, height) = (width as u32, height as u32);
            let frame = VideoFrame { source, width, height, rotation: 0, data };
            let _ = engine.send_video(link, &frame, start.elapsed().as_millis() as i64).await;
        }
    })
}

pub async fn sees(side: &mut Side, wanted: LinkId) {
    let frame = wait(side, |event| match event {
        EngineEvent::Video(frame) if frame.source == FrameSource::Remote(wanted) => Some(frame),
        _ => None,
    })
    .await;
    let (width, height) = (frame.width as usize, frame.height as usize);
    assert_eq!(frame.data.len(), width * height * 3 / 2, "{width}×{height}");
    let middle = frame.data[width * height / 2 + width / 2];
    assert!(middle.abs_diff(GREY) < 12, "яркость {middle} вместо {GREY}");
}
