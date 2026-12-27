//! Экран в Linux снимает библиотека, отдельно для каждого зрителя, а сжимать его надо один раз.
//! Проверка живёт в своём файле: рядом не должно быть кадров, которые отправляет приложение.
#![cfg(target_os = "linux")]

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use p2c_calls::*;
use tokio::sync::mpsc;
use tokio::time::timeout;

const SIZE: VideoSize = VideoSize { width: 1120, height: 640, fps: 15 };

/// «Экран» на двенадцать секунд: кадры лежат в файле.
fn screen() -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("p2call-screen-{}.yuv", std::process::id()));
    let mut file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
    let (width, height) = (SIZE.width as usize, SIZE.height as usize);
    for number in 0..SIZE.fps as usize * 12 {
        let mut data = vec![180u8; width * height];
        let bar = number * 16 % (width - 64);
        for row in height - 100..height - 20 {
            data[row * width + bar..][..64].fill(60);
        }
        data.resize(data.len() * 3 / 2, 128);
        file.write_all(&data).unwrap();
    }
    path
}

#[tokio::test(flavor = "multi_thread")]
async fn screen_is_compressed_once_for_all_viewers() {
    let (frames, mut seen) = mpsc::unbounded_channel();
    let make = || {
        let (signal, signals) = mpsc::unbounded_channel();
        let frames = frames.clone();
        let engine = CallEngine::new(Box::new(move |event| match event {
            EngineEvent::Signal { link, data } => drop(signal.send((link, data))),
            EngineEvent::Video(frame) => drop(frames.send(frame)),
            _ => {}
        }));
        (Arc::new(engine.unwrap()), signals)
    };
    let ((a, from_a), (b, from_b)) = (make(), make());
    for (target, mut signals) in [(b.clone(), from_a), (a.clone(), from_b)] {
        tokio::spawn(async move {
            while let Some((link, data)) = signals.recv().await {
                let _ = target.signal(link, &data).await;
            }
        });
    }
    a.set_encoder(Some(PROCESSOR.to_owned()));
    let file = screen();
    for link in 1..=3 {
        let input = VideoInput { device: format!("file:{}", file.display()), size: SIZE };
        let tracks = Tracks { stereo: true, video: Some(Video::Screen(input)) };
        b.open(link, &[4; 256], false, Paths::default(), Tracks::default(), false).await.unwrap();
        a.open(link, &[4; 256], true, Paths::default(), tracks, false).await.unwrap();
    }
    let (mut counts, mut before) = ([0; 3], None);
    let watch = async {
        while counts.iter().any(|count| *count < 100) {
            let frame = seen.recv().await.unwrap();
            let FrameSource::Remote(link) = frame.source else { continue };
            let (width, height) = (frame.width as usize, frame.height as usize);
            assert!(frame.data[width * height / 2 + width / 2].abs_diff(180) < 12);
            counts[link as usize - 1] += 1;
            if before.is_none() && counts.iter().all(|count| *count > 45) {
                before = Some(CallEngine::compressed());
            }
        }
    };
    let finished = timeout(Duration::from_secs(40), watch).await;
    std::fs::remove_file(file).unwrap();
    assert!(finished.is_ok(), "кадров дошло мало: {counts:?}");
    let (now, before) = (CallEngine::compressed(), before.unwrap());
    let (compressed, reused) = (now.0 - before.0, now.1 - before.1);
    println!("сжато {compressed}, отдано готовыми {reused}");
    assert!(reused * 10 > compressed * 15, "сжато {compressed}, готовыми {reused}");
}
