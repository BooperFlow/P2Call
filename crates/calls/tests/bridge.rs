//! Звонок по мосту. Отдельно от остальных: сжатые кадры считает весь процесс вместе.
#![cfg(not(target_os = "android"))]

mod side;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use p2c_calls::*;
use p2c_crypto::CallKey;
use p2c_direct::{Bridge, Doors, Event as LinkEvent, Link, Plan, Tunnel};
use tokio::time::Instant;

use side::*;

/// Напрямую нельзя: звонок идёт по дороге, которую нашло соединение для писем.
#[tokio::test(flavor = "multi_thread")]
async fn call_crosses_the_bridge() {
    let (one, two) = (Bridge::open(true).unwrap(), Bridge::open(false).unwrap());
    let server = |bridge: &Bridge| {
        let (ip, port) = (bridge.address.ip().to_string(), bridge.address.port());
        let login = Some((bridge.user.clone(), bridge.password.clone()));
        let (ipv4, ipv6) = if bridge.address.is_ipv4() { (ip, "") } else { ("".into(), &*ip) };
        [IceServer { ipv4: ipv4.to_string(), ipv6: ipv6.to_owned(), port, login, tcp: false }]
    };
    let servers = [server(&one), server(&two)];
    let plan = Plan::default();
    let (doors_one, doors_two) =
        (Doors::open(&plan).await.unwrap(), Doors::open(&plan).await.unwrap());
    let (to_one, to_two) = (doors_one.way(), doors_two.way());
    let (one, two) = (Arc::new(one), Arc::new(two));
    let link = |bridge: &Arc<Bridge>, doors, first, way| {
        let (frames, count) = (bridge.clone(), Arc::new(AtomicUsize::new(0)));
        let carried = count.clone();
        let tunnel = Tunnel::new(&CallKey::new(vec![6; 256]), first);
        let link = Link::start(doors, tunnel, way, move |event| {
            if let LinkEvent::Frame(frame) = event {
                carried.fetch_add(1, Relaxed);
                frames.deliver(&frame);
            }
        });
        bridge.attach(link.carrier());
        (link, count)
    };
    let (_link_one, count_one) = link(&one, doors_one, true, to_two);
    let (_link_two, count_two) = link(&two, doors_two, false, to_one);

    let ([a, mut b], _) = sides(Duration::from_millis(40));
    let only = |servers| Paths { servers, direct: false };
    let stream = Tracks { stereo: true, video: Some(Video::Frames(SIZE)) };
    let started = Instant::now();
    b.engine
        .open(STREAM, &[5; 256], false, only(&servers[1]), Tracks::default(), false)
        .await
        .unwrap();
    a.engine.open(STREAM, &[5; 256], true, only(&servers[0]), stream, false).await.unwrap();
    connected(&mut b, STREAM).await;
    println!("через мост соединились за {:?}", started.elapsed());
    let play = [hum(a.engine.clone(), STREAM, 2), show(a.engine.clone(), STREAM)];
    sees(&mut b, STREAM).await;
    hears(&mut b, STREAM).await;
    play.iter().for_each(|task| task.abort());
    assert!(count_one.load(Relaxed) > 5 && count_two.load(Relaxed) > 100, "шло не по мосту");
}
