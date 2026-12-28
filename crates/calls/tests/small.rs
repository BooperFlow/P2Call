//! Рядом с большим стримом живёт маленький: для зрителей, которым мал канал.
#![cfg(not(target_os = "android"))]

mod side;

use std::time::Duration;

use p2c_calls::*;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::time::{Instant, timeout};

use side::*;

const LONG: Duration = Duration::from_secs(5);

async fn next(frames: &mut UnboundedReceiver<VideoPacket>) -> VideoPacket {
    timeout(Duration::from_secs(10), frames.recv()).await.unwrap().unwrap()
}

/// Сколько кадров и байт пришло за [`LONG`].
async fn count(frames: &mut UnboundedReceiver<VideoPacket>) -> (usize, usize) {
    while frames.try_recv().is_ok() {}
    let (end, mut seen) = (Instant::now() + LONG, (0, 0));
    while Instant::now() < end {
        let packet = next(frames).await;
        seen = (seen.0 + 1, seen.1 + packet.data.len());
    }
    seen
}

#[tokio::test(flavor = "multi_thread")]
async fn small_version_goes_along_with_the_big_one() {
    let ([a, _b], _) = sides(Duration::from_millis(5));
    a.engine.set_encoder(Some(PROCESSOR.to_owned()));
    let outlet = |which| {
        let (sender, frames) = mpsc::unbounded_channel::<VideoPacket>();
        a.engine.set_outlet(which, Some(Box::new(move |packet| drop(sender.send(packet)))));
        frames
    };
    let (mut big, mut small) = (outlet(SHARED), outlet(SMALL));
    a.engine.share(SHARED, Video::Frames(LARGE)).await.unwrap();
    let films = [film(a.engine.clone(), SHARED, true), film(a.engine.clone(), SMALL, true)];
    assert!(next(&mut big).await.key);

    // Маленькая включается посреди стрима.
    a.engine.share(SMALL, Video::Frames(LARGE.small().unwrap())).await.unwrap();
    let first = next(&mut small).await;
    assert!(first.key && first.plain && first.link == SMALL);
    assert_eq!((first.width, first.height), (848, 480));
    tokio::time::sleep(LONG).await;
    let (large, little) = tokio::join!(count(&mut big), count(&mut small));
    println!("большая {large:?}, маленькая {little:?}");
    assert!(large.0 > 100 && little.0 > 100, "{large:?}, {little:?}");
    // Картинка в тесте — сплошной шум, тяжелее не бывает. Зрителю хватит канала в 2 Мбит/с с небольшим.
    let speed = little.1 as u64 * 8 / LONG.as_secs();
    assert!(speed < 2_300_000 && little.1 < large.1, "{speed} бит/с");

    // Полный кадр просят у каждой отдельно.
    while small.try_recv().is_ok() {}
    a.engine.want_key(SMALL);
    let start = Instant::now();
    while !next(&mut small).await.key {
        assert!(start.elapsed() < Duration::from_secs(3), "полного кадра нет");
    }
    a.engine.stop_sharing(SMALL).await;
    assert!(count(&mut big).await.0 > 100, "вместе с маленькой остановилась и большая");
    films.iter().for_each(|film| film.abort());
    a.engine.stop_sharing(SHARED).await;
}
