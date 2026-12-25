//! Придуманный интернет с роутерами: проверяем, что дорогу находят и там, где её прячут.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use p2c_crypto::CallKey;
use parking_lot::Mutex;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout};

use crate::{Doors, Event, Link, Plan, Tunnel};

#[derive(Clone, Copy, PartialEq)]
enum Router {
    /// Домашний: порт один для всех, но пускает лишь тех, кому писали.
    Home,
    /// Мобильный: порт свой для каждого адреса, и предсказать его нельзя.
    Mobile,
}

struct Hole {
    house: usize,
    inside: SocketAddr,
    known: HashSet<SocketAddr>,
    /// Кому писали через эту дыру; у домашнего роутера не важно.
    only: Option<SocketAddr>,
}

#[derive(Default)]
struct Net {
    houses: Vec<(Router, Arc<UdpSocket>)>,
    holes: HashMap<SocketAddr, Hole>,
}

type Internet = Arc<Mutex<Net>>;

impl Net {
    fn outside(&mut self, house: usize, inside: SocketAddr, to: SocketAddr) -> SocketAddr {
        let only = (self.houses[house].0 == Router::Mobile).then_some(to);
        let known = self
            .holes
            .iter_mut()
            .find(|(_, hole)| hole.house == house && hole.inside == inside && hole.only == only);
        if let Some((address, hole)) = known {
            hole.known.insert(to);
            return *address;
        }
        let ip = Ipv4Addr::new(203, 0, 113, 1 + house as u8);
        let port = loop {
            let port = u16::from_le_bytes(p2c_crypto::random().unwrap());
            if port >= 1024 && !self.holes.contains_key(&SocketAddr::new(ip.into(), port)) {
                break port;
            }
        };
        let address = SocketAddr::new(ip.into(), port);
        let known = HashSet::from([to]);
        self.holes.insert(address, Hole { house, inside, known, only });
        address
    }
}

/// Дом с роутером; возвращает адрес, на который пишут изнутри.
async fn house(internet: &Internet, router: Router) -> (usize, SocketAddr) {
    let gate = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let house = {
        let mut net = internet.lock();
        net.houses.push((router, gate.clone()));
        net.houses.len() - 1
    };
    let (internet, address) = (internet.clone(), gate.local_addr().unwrap());
    tokio::spawn(async move {
        let mut buffer = [0; 4096];
        while let Ok((length, inside)) = gate.recv_from(&mut buffer).await {
            let head = usize::from(buffer[0]);
            let to = std::str::from_utf8(&buffer[1..=head]).unwrap().parse().unwrap();
            let target = {
                let mut net = internet.lock();
                let from = net.outside(house, inside, to);
                net.holes
                    .get(&to)
                    .filter(|hole| hole.known.contains(&from))
                    .map(|hole| (net.houses[hole.house].1.clone(), hole.inside, from.to_string()))
            };
            if let Some((gate, inside, from)) = target {
                let data = &buffer[1 + head..length];
                let packet = [&[from.len() as u8][..], from.as_bytes(), data].concat();
                let _ = gate.send_to(&packet, inside).await;
            }
        }
    });
    (house, address)
}

/// Двери за роутером. Внешний адрес узнали у STUN: у мобильной сети для собеседника он не годится.
async fn doors(internet: &Internet, router: Router) -> Doors {
    let (house, gate) = house(internet, router).await;
    let mut doors = Doors::open(&Plan::default()).await.unwrap();
    doors.wires.retain(|wire| wire.is_v4());
    doors.wires[0].gate = Some(gate);
    let inside = SocketAddr::new([127, 0, 0, 1].into(), doors.wires[0].local().unwrap().port());
    let stun = "198.51.100.1:3478".parse().unwrap();
    let mut net = internet.lock();
    let seen = net.outside(house, inside, stun);
    doors.addresses = vec![seen];
    doors.hard = router == Router::Mobile;
    doors
}

struct Side {
    link: Link,
    events: mpsc::UnboundedReceiver<Event>,
}

fn meet(one: Doors, two: Doors) -> (Side, Side) {
    let (to_one, to_two) = (one.way(), two.way());
    let side = |doors, first, way| {
        let (sender, events) = mpsc::unbounded_channel();
        let tunnel = Tunnel::new(&CallKey::new(vec![4; 256]), first);
        Side { link: Link::start(doors, tunnel, way, move |e| drop(sender.send(e))), events }
    };
    (side(one, true, to_two), side(two, false, to_one))
}

async fn found(side: &mut Side) -> bool {
    match timeout(Duration::from_secs(40), side.events.recv()).await.unwrap().unwrap() {
        Event::Up => true,
        Event::Down { reached: false } => false,
        other => panic!("{other:?}"),
    }
}

async fn talk(one: &mut Side, two: &mut Side) {
    one.link.send(1, vec![7; 5000]).unwrap();
    two.link.carrier().carry(vec![8; 1200]);
    loop {
        match timeout(Duration::from_secs(5), two.events.recv()).await.unwrap().unwrap() {
            Event::Message(data, receipt) => {
                assert_eq!(data, [7; 5000]);
                receipt.confirm();
                break;
            }
            Event::Up => {}
            other => panic!("{other:?}"),
        }
    }
    let (mut frame, mut delivered) = (false, false);
    while !frame || !delivered {
        match timeout(Duration::from_secs(5), one.events.recv()).await.unwrap().unwrap() {
            Event::Frame(data) => frame = data == [8; 1200],
            Event::Delivered(1) => delivered = true,
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn homes_meet_at_once() {
    let internet = Internet::default();
    let one = doors(&internet, Router::Home).await;
    let two = doors(&internet, Router::Home).await;
    let started = Instant::now();
    let (mut one, mut two) = meet(one, two);
    assert_eq!(tokio::join!(found(&mut one), found(&mut two)), (true, true));
    assert!(started.elapsed() < Duration::from_secs(2));
    talk(&mut one, &mut two).await;
}

/// Тот самый друг с мобильным интернетом. Портов перебирается много, поэтому проверяем обе стороны.
#[tokio::test(flavor = "multi_thread")]
async fn mobile_network_is_reached_by_guessing_the_port() {
    for mobile_first in [true, false] {
        let internet = Internet::default();
        let mobile = doors(&internet, Router::Mobile).await;
        let home = doors(&internet, Router::Home).await;
        let started = Instant::now();
        let (mut one, mut two) = if mobile_first { meet(mobile, home) } else { meet(home, mobile) };
        assert_eq!(tokio::join!(found(&mut one), found(&mut two)), (true, true));
        println!("дорога нашлась за {:?}", started.elapsed());
        talk(&mut one, &mut two).await;
        talk(&mut two, &mut one).await;
    }
}

/// Версия до 0.6 подбирать порт не умеет: ради неё придуманный роутер и сделан таким строгим.
#[tokio::test(flavor = "multi_thread")]
async fn mobile_network_hides_from_older_versions() {
    let internet = Internet::default();
    let mobile = doors(&internet, Router::Mobile).await;
    let home = doors(&internet, Router::Home).await;
    let (sender, mut events) = mpsc::unbounded_channel();
    let tunnel = |first| Tunnel::new(&CallKey::new(vec![4; 256]), first);
    let (to_mobile, to_home) = (mobile.addresses.clone(), home.addresses.clone());
    let _mobile = Link::start(mobile, tunnel(true), to_home, |_| {});
    let _home = Link::start(home, tunnel(false), to_mobile, move |e| drop(sender.send(e)));
    assert!(matches!(events.recv().await, Some(Event::Down { reached: false })));
}

/// Здесь помог бы только посредник: поиск должен закончиться, а не длиться вечно.
#[tokio::test(flavor = "multi_thread")]
async fn two_mobile_networks_give_up() {
    let internet = Internet::default();
    let one = doors(&internet, Router::Mobile).await;
    let two = doors(&internet, Router::Mobile).await;
    let started = Instant::now();
    let (mut one, mut two) = meet(one, two);
    assert_eq!(tokio::join!(found(&mut one), found(&mut two)), (false, false));
    assert!(started.elapsed() < Duration::from_secs(16));
}
