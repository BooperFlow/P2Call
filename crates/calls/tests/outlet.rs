//! Стрим раздаёт медиасервер, а прямых зрителей нет: готовые кадры всё равно должны до него дойти.
#![cfg(not(target_os = "android"))]

mod side;

use std::time::Duration;

use p2c_calls::*;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout};

use side::*;

#[tokio::test(flavor = "multi_thread")]
async fn frames_reach_the_outlet_without_viewers() {
    let ([a, _b], _) = sides(Duration::from_millis(5));
    let (sender, mut frames) = mpsc::unbounded_channel::<VideoPacket>();
    a.engine.set_outlet(SHARED, Some(Box::new(move |packet| drop(sender.send(packet)))));
    a.engine.set_encoder(Some(PROCESSOR.to_owned()));
    a.engine.share(SHARED, Video::Frames(LARGE)).await.unwrap();
    let film = film(a.engine.clone(), SHARED, true);

    let mut next = async || timeout(Duration::from_secs(10), frames.recv()).await.unwrap().unwrap();
    // Начинается всё с полного кадра, и открыть его можно без чужой помощи.
    let first = next().await;
    assert!(first.key && first.plain && first.data.starts_with(&[0, 0, 0, 1, 0x67]));
    for _ in 0..60 {
        next().await;
    }
    // Новому зрителю нужен полный кадр, и ждать его долго нельзя.
    a.engine.want_key(SHARED);
    let start = Instant::now();
    while !next().await.key {
        assert!(start.elapsed() < Duration::from_secs(3), "полного кадра нет");
    }
    println!("полный кадр через {:?}", start.elapsed());
    // Канал узок: сжатие меняется на ходу, поток не рвётся.
    a.engine.set_lean(true);
    let lean = Tracks { stereo: false, video: Some(Video::Frames(LARGE)) };
    a.engine.set_tracks(SHARED, lean).await.unwrap();
    for _ in 0..60 {
        next().await;
    }
    a.engine.set_outlet(SHARED, None);
    film.abort();
    a.engine.stop_sharing(SHARED).await;
}
