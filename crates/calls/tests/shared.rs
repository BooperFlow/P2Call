//! Одно сжатие на всех зрителей. Отдельно от остальных: сжатые кадры считает весь процесс вместе.
#![cfg(not(target_os = "android"))]

mod side;

use std::time::Duration;

use p2c_calls::*;
use tokio::time::{Instant, interval, timeout};

use side::*;

/// Троим зрителям экрана видео сжимают один раз, а рядом идёт другая картинка того же размера.
/// Перепутать их нельзя ни в одном кадре.
#[tokio::test(flavor = "multi_thread")]
async fn viewers_share_one_compression_but_never_a_foreign_picture() {
    const SCREEN: [LinkId; 3] = [11, 12, 13];
    const CAMERA: [LinkId; 2] = [21, 22];
    const LARGE: VideoSize = VideoSize { width: 1280, height: 720, fps: 15 };
    let ([a, mut b], _) = sides(Duration::from_millis(5));
    a.engine.set_encoder(Some(PROCESSOR.to_owned()));
    let video = Tracks { stereo: true, video: Some(Video::Frames(LARGE)) };
    for link in SCREEN.into_iter().chain(CAMERA) {
        b.engine
            .open(link, &[3; 256], false, Paths::default(), Tracks::default(), false)
            .await
            .unwrap();
        a.engine.open(link, &[3; 256], true, Paths::default(), video.clone(), false).await.unwrap();
    }
    let feeds = [(Capture::Screen, SCREEN.to_vec(), 200u8), (Capture::Camera, CAMERA.to_vec(), 60)];
    let feeds = feeds.map(|(capture, links, light)| {
        let engine = a.engine.clone();
        tokio::spawn(async move {
            let (width, height) = (LARGE.width as u32, LARGE.height as u32);
            let mut tick = interval(Duration::from_millis(66));
            let start = Instant::now();
            for number in 0..u32::MAX {
                tick.tick().await;
                // Полоса внизу движется, чтобы кадры отличались, а середина остаётся ровной.
                let mut data = vec![light; (width * height) as usize];
                let bar = (number * 16 % (width - 64)) as usize;
                for row in 600..700 {
                    data[row * width as usize + bar..][..64].fill(120);
                }
                data.resize(data.len() * 3 / 2, 128);
                let source = FrameSource::Own(capture);
                let frame = VideoFrame { source, width, height, rotation: 0, data };
                let time = start.elapsed().as_millis() as i64;
                for link in &links {
                    let _ = engine.send_video(*link, &frame, time).await;
                }
            }
        })
    });
    let mut seen = std::collections::HashMap::<LinkId, usize>::new();
    let mut before = None;
    let watch = async {
        while seen.len() < 5 || seen.values().any(|count| *count < 90) {
            // Первые секунды соединения только нащупывают свою скорость.
            if before.is_none() && seen.len() == 5 && seen.values().all(|count| *count > 40) {
                before = Some(CallEngine::compressed());
            }
            let Some(EngineEvent::Video(frame)) = b.events.recv().await else { continue };
            let FrameSource::Remote(link) = frame.source else { continue };
            let (width, height) = (frame.width as usize, frame.height as usize);
            let middle = frame.data[width * height / 2 + width / 2];
            let light = if SCREEN.contains(&link) { 200u8 } else { 60 };
            assert!(middle.abs_diff(light) < 12, "зритель {link} увидел чужое: {middle}");
            *seen.entry(link).or_default() += 1;
        }
    };
    let finished = timeout(Duration::from_secs(40), watch).await;
    feeds.iter().for_each(|feed| feed.abort());
    assert!(finished.is_ok(), "кадров дошло мало: {seen:?}");
    let (now, before) = (CallEngine::compressed(), before.unwrap());
    let (compressed, reused) = (now.0 - before.0, now.1 - before.1);
    println!("сжато {compressed}, отдано готовыми {reused}");
    // На двух зрителей экрана и одного камеры, которым кадр достаётся готовым, — два сжатия.
    assert!(reused * 10 > compressed * 12, "сжато {compressed}, готовыми {reused}");
}
