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
    /// Тоже мобильный, но порты раздаёт подряд: проходов тогда находится сразу много.
    Row,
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
    /// Сколько раз провайдер менял адреса домов.
    moves: u8,
    houses: Vec<(Router, Arc<UdpSocket>)>,
    holes: HashMap<SocketAddr, Hole>,
}

type Internet = Arc<Mutex<Net>>;

impl Net {
    fn outside(&mut self, house: usize, inside: SocketAddr, to: SocketAddr) -> SocketAddr {
        let router = self.houses[house].0;
        let only = (router != Router::Home).then_some(to);
        let known = self
            .holes
            .iter_mut()
            .find(|(_, hole)| hole.house == house && hole.inside == inside && hole.only == only);
        if let Some((address, hole)) = known {
            hole.known.insert(to);
            return *address;
        }
        let ip = Ipv4Addr::new(203, 0, 113 + self.moves, 1 + house as u8);
        let mut next = 20_000;
        let port = loop {
            let port = match router {
                Router::Row => next,
                _ => u16::from_le_bytes(p2c_crypto::random().unwrap()),
            };
            next += 1;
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

/// Провайдер выдал всем новые адреса, и роутеры забыли прежние соединения.
fn move_everyone(internet: &Internet) {
    let mut net = internet.lock();
    net.moves += 1;
    net.holes.clear();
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
        loop {
            // Windows отвечает ошибкой, если прошлый пакет ушёл в закрытый порт: стороны как раз
            // закрывают лишние проходы. Роутеру это не помеха.
            let Ok((length, inside)) = gate.recv_from(&mut buffer).await else { continue };
            let head = usize::from(buffer[0]);
            let to = std::str::from_utf8(&buffer[1..=head]).unwrap().parse().unwrap();
            let slow;
            let target = {
                let mut net = internet.lock();
                let from = net.outside(house, inside, to);
                slow = net.houses.iter().any(|(router, _)| *router == Router::Row);
                net.holes
                    .get(&to)
                    .filter(|hole| hole.known.contains(&from))
                    .map(|hole| (net.houses[hole.house].1.clone(), hole.inside, from.to_string()))
            };
            if let Some((gate, inside, from)) = target {
                let data = &buffer[1 + head..length];
                let packet = [&[from.len() as u8][..], from.as_bytes(), data].concat();
                // Мобильный интернет не мгновенный, и пакеты в нём обгоняют друг друга.
                let late = u64::from(p2c_crypto::random::<1>().unwrap()[0]);
                let late = if slow { 40 + late / 3 } else { 0 };
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(late)).await;
                    let _ = gate.send_to(&packet, inside).await;
                });
            }
        }
    });
    (house, address)
}

/// Двери за роутером. Внешний адрес узнали у STUN: у мобильной сети для собеседника он не годится.
async fn doors(internet: &Internet, router: Router) -> Doors {
    let place = house(internet, router).await;
    doors_at(internet, router, place).await
}

async fn doors_at(
    internet: &Internet,
    router: Router,
    (house, gate): (usize, SocketAddr),
) -> Doors {
    let mut doors = Doors::open(&Plan::default()).await.unwrap();
    doors.wires.retain(|wire| wire.is_v4());
    doors.wires[0].gate = Some(gate);
    let inside = SocketAddr::new([127, 0, 0, 1].into(), doors.wires[0].local().unwrap().port());
    let stun = "198.51.100.1:3478".parse().unwrap();
    let mut net = internet.lock();
    let seen = net.outside(house, inside, stun);
    doors.addresses = vec![seen];
    doors.hard = router != Router::Home;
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
    // Пакеты звонка никто не повторяет: как и настоящий звонок, шлём их один за другим.
    let carrier = two.link.carrier();
    let calling = tokio::spawn(async move {
        loop {
            carrier.carry(vec![8; 1200]);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    loop {
        match timeout(Duration::from_secs(5), two.events.recv()).await.unwrap().unwrap() {
            Event::Message(data, receipt) => {
                assert_eq!(data, [7; 5000]);
                receipt.confirm();
                break;
            }
            Event::Up | Event::Frame(_) | Event::Delivered(_) => {}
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
    calling.abort();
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

/// Адрес сменился, а следом дошёл пакет, отправленный ещё до этого: он не значит, что связь есть.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_packet_does_not_calm_the_doubt() {
    let internet = Internet::default();
    let one = doors(&internet, Router::Home).await;
    let two = doors(&internet, Router::Home).await;
    let (mut one, mut two) = meet(one, two);
    assert_eq!(tokio::join!(found(&mut one), found(&mut two)), (true, true));
    talk(&mut one, &mut two).await;
    let started = Instant::now();
    one.link.check();
    tokio::time::sleep(Duration::from_millis(50)).await;
    two.link.carrier().carry(vec![1]);
    tokio::time::sleep(Duration::from_millis(100)).await;
    move_everyone(&internet);
    while !matches!(one.events.recv().await.unwrap(), Event::Down { reached: true }) {}
    let noticed = started.elapsed();
    assert!(noticed < Duration::from_secs(6), "{noticed:?}");
}

/// Динамические адреса сменились сразу у обоих посреди разговора: каждый замечает это сам, и по
/// новым адресам они встречаются снова.
#[tokio::test(flavor = "multi_thread")]
async fn both_addresses_change_and_friends_meet_again() {
    let internet = Internet::default();
    let homes = [house(&internet, Router::Home).await, house(&internet, Router::Home).await];
    let open = async |home| doors_at(&internet, Router::Home, home).await;
    let (mut one, mut two) = meet(open(homes[0]).await, open(homes[1]).await);
    assert_eq!(tokio::join!(found(&mut one), found(&mut two)), (true, true));
    talk(&mut one, &mut two).await;
    // Пустая тревога целое соединение не рвёт.
    one.link.check();
    tokio::time::sleep(Duration::from_secs(5)).await;
    talk(&mut one, &mut two).await;

    move_everyone(&internet);
    let started = Instant::now();
    // Первый получил повод проверить, а второй замечает только по молчанию.
    one.link.check();
    let gone = async |side: &mut Side| {
        while !matches!(side.events.recv().await.unwrap(), Event::Down { reached: true }) {}
        started.elapsed()
    };
    let (first, second) = tokio::join!(gone(&mut one), gone(&mut two));
    assert!(first < Duration::from_secs(6), "{first:?}");
    assert!(second < Duration::from_secs(22), "{second:?}");

    let (mut one, mut two) = meet(open(homes[0]).await, open(homes[1]).await);
    assert_eq!(tokio::join!(found(&mut one), found(&mut two)), (true, true));
    talk(&mut one, &mut two).await;
    talk(&mut two, &mut one).await;
}

/// Обе мобильные сети прячут порты IPv4, но у обеих есть IPv6: там порт не меняется.
#[tokio::test(flavor = "multi_thread")]
async fn two_mobile_networks_meet_over_ipv6() {
    let mobile = async || {
        let mut doors = Doors::open(&Plan::default()).await.unwrap();
        let port = doors.wires.iter().find(|wire| !wire.is_v4())?.local().unwrap().port();
        doors.addresses =
            vec!["198.51.100.7:40000".parse().unwrap(), format!("[::1]:{port}").parse().unwrap()];
        doors.hard = true;
        Some(doors)
    };
    let (Some(one), Some(two)) = (mobile().await, mobile().await) else {
        eprintln!("пропущено: нет IPv6");
        return;
    };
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

/// Проходов нашлось сразу несколько: оба должны остановиться на одном и том же, иначе один будет
/// говорить в закрытую дверь.
#[tokio::test(flavor = "multi_thread")]
async fn both_sides_settle_on_the_same_hole() {
    for mobile_first in [true, false, true, false] {
        let internet = Internet::default();
        let mobile = doors(&internet, Router::Row).await;
        let home = doors(&internet, Router::Home).await;
        {
            // Главный сокет не закрывают никогда, и с ним ошибку было бы не видно: прячем его.
            let mut net = internet.lock();
            let known = HashSet::from([home.addresses[0]]);
            let inside = mobile.wires[0].local().unwrap().port();
            let inside = SocketAddr::new([127, 0, 0, 1].into(), inside);
            let only = Some(home.addresses[0]);
            net.holes.insert(
                "203.0.113.1:50000".parse().unwrap(),
                Hole { house: 0, inside, known, only },
            );
        }
        let (mut one, mut two) = if mobile_first { meet(mobile, home) } else { meet(home, mobile) };
        assert_eq!(tokio::join!(found(&mut one), found(&mut two)), (true, true));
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
