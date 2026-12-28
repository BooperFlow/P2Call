//! Стрим сжимают один раз, а зрителям уходят готовые кадры. Отдельно от остальных: сжатые кадры
//! считает весь процесс вместе.
#![cfg(not(target_os = "android"))]

mod side;

use std::collections::HashMap;
use std::time::Duration;

use p2c_calls::*;
use tokio::time::{Instant, timeout};

use side::*;

#[tokio::test(flavor = "multi_thread")]
async fn everyone_gets_the_same_ready_frames() {
    let ([a, mut b], _) = sides(Duration::from_millis(5));
    // У Mac на GitHub, в отличие от остальных машин, сжимает видеокарта: проверяем и её.
    let by_card = cfg!(target_os = "macos");
    if !by_card {
        a.engine.set_encoder(Some(PROCESSOR.to_owned()));
    }
    a.engine.share(SHARED, Video::Frames(LARGE)).await.unwrap();
    let film = film(a.engine.clone(), SHARED, false);
    let open = async |link: LinkId, packed| {
        let (a, b) = (&a.engine, &b.engine);
        let tracks = Tracks { stereo: true, video: Some(Video::Shared) };
        b.open(link, &[3; 256], false, Paths::default(), Tracks::default(), packed).await.unwrap();
        a.open(link, &[3; 256], true, Paths::default(), tracks, false).await.unwrap();
    };
    open(11, false).await;
    open(12, true).await;
    let mut seen = HashMap::<LinkId, Vec<Instant>>::new();
    let (start, mut late) = (Instant::now(), false);
    let mut before = None;
    while start.elapsed() < Duration::from_secs(18) {
        if !late && start.elapsed() > Duration::from_secs(4) {
            // Третий приходит в середине показа.
            late = true;
            open(13, false).await;
        }
        if before.is_none() && start.elapsed() > Duration::from_secs(7) {
            before = Some(CallEngine::compressed());
            seen.clear();
        }
        let event = timeout(Duration::from_secs(5), b.events.recv()).await;
        let link = match event.expect("кадры кончились") {
            Some(EngineEvent::Video(frame)) => {
                let FrameSource::Remote(link) = frame.source else { continue };
                assert!(frame.data[1280 * 300 + 640].abs_diff(200) < 12, "зритель {link}");
                link
            }
            Some(EngineEvent::Packet(packet)) => packet.link,
            _ => continue,
        };
        seen.entry(link).or_default().push(Instant::now());
    }
    film.abort();
    // Кадры видеокарты никто не считает: их столько же, сколько снято.
    let compressed = if by_card { 11 * 30 } else { CallEngine::compressed() - before.unwrap() };
    for link in [11, 12, 13] {
        let times = &seen[&link];
        let gap = times.windows(2).map(|two| two[1] - two[0]).max().unwrap();
        println!("зритель {link}: {} из {compressed}, самый долгий перерыв {gap:?}", times.len());
        // Каждый видит всё, что сжато, а сжато при этом не больше, чем снято.
        assert!(times.len() as u64 * 10 > compressed * 8, "{link}: {} кадров", times.len());
        assert!(gap < Duration::from_millis(1500), "{link}: {gap:?}");
    }
    assert!(compressed < 11 * 30 + 30, "сжато {compressed}");
}
