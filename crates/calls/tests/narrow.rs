//! У одного зрителя общего стрима узкий канал. Ему библиотека пережимает картинку отдельно, а
//! остальные этого не замечают.
#![cfg(not(target_os = "android"))]

mod side;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use p2c_calls::*;
use p2c_crypto::CallKey;
use p2c_direct::{Bridge, Doors, Event as LinkEvent, Link, Plan, Tunnel};
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout};

use side::*;

/// Столько байт в секунду пропускает узкий канал, а чего не успел за треть секунды — теряет.
const NARROW: usize = 1_000_000 / 8;
const SETTLED: Duration = Duration::from_secs(12);

#[tokio::test(flavor = "multi_thread")]
async fn narrow_viewer_does_not_spoil_the_stream_for_others() {
    let bridges = [true, false].map(|first| Arc::new(Bridge::open(first).unwrap()));
    let servers = bridges.each_ref().map(|bridge| {
        let login = Some((bridge.user.clone(), bridge.password.clone()));
        let (ip, port) = (bridge.address.ip().to_string(), bridge.address.port());
        let v4 = bridge.address.is_ipv4();
        let (ipv4, ipv6) = if v4 { (ip, String::new()) } else { (String::new(), ip) };
        [IceServer { ipv4, ipv6, port, login, tcp: false }]
    });
    let plan = Plan::default();
    let doors = [Doors::open(&plan).await.unwrap(), Doors::open(&plan).await.unwrap()];
    let [to_one, to_two] = doors.each_ref().map(|doors| doors.way());
    let mut links = Vec::new();
    for ((doors, way), (bridge, first)) in
        doors.into_iter().zip([to_two, to_one]).zip(bridges.iter().zip([true, false]))
    {
        let (pipe, mut water) = mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
        let sink = bridge.clone();
        tokio::spawn(async move {
            while let Some((since, frame)) = water.recv().await {
                if since.elapsed() < Duration::from_millis(330) {
                    tokio::time::sleep(Duration::from_secs(1) * frame.len() as u32 / NARROW as u32)
                        .await;
                    sink.deliver(&frame);
                }
            }
        });
        let tunnel = Tunnel::new(&CallKey::new(vec![6; 256]), first);
        let link = Link::start(doors, tunnel, way, move |event| {
            if let LinkEvent::Frame(frame) = event {
                let _ = pipe.send((Instant::now(), frame.to_vec()));
            }
        });
        bridge.attach(link.carrier());
        links.push(link);
    }

    let ([a, mut b], _) = sides(Duration::from_millis(5));
    a.engine.set_encoder(Some(PROCESSOR.to_owned()));
    a.engine.share(SHARED, Video::Frames(LARGE)).await.unwrap();
    let film = film(a.engine.clone(), SHARED, true);
    let shared = Tracks { stereo: true, video: Some(Video::Shared) };
    let narrow = |side: usize| Paths { servers: &servers[side], direct: false };
    let none = Tracks::default;
    b.engine.open(11, &[3; 256], false, Paths::default(), none(), true).await.unwrap();
    a.engine.open(11, &[3; 256], true, Paths::default(), shared.clone(), false).await.unwrap();
    b.engine.open(12, &[3; 256], false, narrow(1), none(), true).await.unwrap();
    a.engine.open(12, &[3; 256], true, narrow(0), shared, false).await.unwrap();

    let mut seen = HashMap::<LinkId, Vec<Instant>>::new();
    let start = Instant::now();
    let watch = async {
        // Узкому каналу нужно время: библиотека не сразу замечает, что всего он не пропустит.
        while seen.get(&12).is_none_or(|times| times.len() < 100 || start.elapsed() < SETTLED) {
            match b.events.recv().await.expect("движок остановлен") {
                EngineEvent::Packet(packet) => {
                    seen.entry(packet.link).or_default().push(Instant::now());
                }
                EngineEvent::Connection { link, state } => {
                    println!("зритель {link}: {state:?} через {:?}", start.elapsed());
                }
                _ => {}
            }
        }
    };
    let finished = timeout(Duration::from_secs(40), watch).await;
    film.abort();
    let count = |link| seen.get(&link).map_or(0, Vec::len);
    println!("за {:?} дошло: {} и {}", start.elapsed(), count(11), count(12));
    assert!(finished.is_ok(), "узкий канал остался без картинки");
    let wide = &seen[&11];
    let lasted = wide[wide.len() - 1] - wide[0];
    let gap = wide.windows(2).map(|two| two[1] - two[0]).max().unwrap();
    assert!(wide.len() as f32 > lasted.as_secs_f32() * 15.0, "{} кадров за {lasted:?}", wide.len());
    assert!(gap < Duration::from_millis(1500), "{gap:?}");
}
