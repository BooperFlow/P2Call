//! Весь путь стрима через маленький сервер в этой же программе. С настоящим сервером то же самое
//! проверяется, если задать `P2CALL_MEDIA=адрес:порт`, логин и пароль — `p2call` и `test-password`.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::{SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, timeout};

use crate::wire::*;
use crate::*;

const PASSWORD: &str = "test-password";

thread_local! {
    /// Какая доля пакетов теряется, в тысячных. Тесты однопоточные, и у каждого доля своя.
    static LOSS: Cell<(u32, u32)> = const { Cell::new((0, 1)) };
    /// Сколько звуков так и не пришло: вместо них библиотека придумала свои.
    static FILLED: Cell<usize> = const { Cell::new(0) };
}

pub fn sound_filled() {
    FILLED.with(|cell| cell.set(cell.get() + 1));
}

pub fn lost() -> bool {
    LOSS.with(|cell| {
        let (share, mut seed) = cell.get();
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        cell.set((share, seed));
        seed % 1000 < share
    })
}

fn lose(share: u32) {
    LOSS.with(|cell| cell.set((share, 0x9E37_79B9)));
}

/// Сервер в объёме, который нужен проверкам: порядок тот же, что в `air.go`.
struct Server {
    at: SocketAddrV4,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    async fn start(at: Option<SocketAddrV4>) -> Self {
        let any = "127.0.0.1:0".parse().unwrap();
        let socket = UdpSocket::bind(SocketAddr::V4(at.unwrap_or(any))).await.unwrap();
        let SocketAddr::V4(at) = socket.local_addr().unwrap() else { panic!() };
        Self { at, task: tokio::spawn(serve(socket)) }
    }
}

async fn serve(socket: UdpSocket) {
    let mut buffer = [0; 2048];
    let mut group = [0; 16];
    let mut host: Option<SocketAddr> = None;
    let mut viewers = HashMap::<SocketAddr, Session>::new();
    let mut tail = VecDeque::<(u32, Vec<u8>)>::new();
    let (mut high, mut wants_key) = (None::<u32>, false);
    let session = p2c_crypto::random::<8>().unwrap();
    let send = async |data: &[u8], to: SocketAddr| {
        if !lost() {
            let _ = socket.send_to(data, to).await;
        }
    };
    let mut gaps = BTreeMap::<u32, Option<Instant>>::new();
    let mut report = Instant::now();
    loop {
        let due = |at: &Option<Instant>| at.is_none_or(|at| at.elapsed().as_millis() > 80);
        let missed = gaps.iter_mut().filter(|(_, at)| due(at)).take(ASK);
        let missed: Vec<u32> = missed
            .map(|(number, at)| {
                *at = Some(Instant::now());
                *number
            })
            .collect();
        if let Some(host) = host.filter(|_| !missed.is_empty()) {
            send(&list(MISS, &session, &missed), host).await;
        }
        if report.elapsed() > Duration::from_millis(250) || wants_key {
            report = Instant::now();
            if let Some(host) = host {
                let mut said = packet(REPORT, &[&session, &[0; 16]]);
                said.push(wants_key.into());
                send(&said, host).await;
                wants_key = false;
            }
        }
        let got = timeout(Duration::from_millis(50), socket.recv_from(&mut buffer)).await;
        let Ok(Ok((size, from))) = got else { continue };
        let data = &buffer[..size];
        let body = &data[2..];
        match data[1] {
            HELLO => send(&packet(WELCOME, &[&body[..8], &[7; 16], &[VERSION]]), from).await,
            OPEN => {
                let Some(body) = signed(PASSWORD.as_bytes(), data) else {
                    send(&packet(REFUSED, &[&body[16..24], &[2]]), from).await;
                    continue;
                };
                group.copy_from_slice(&body[26..42]);
                host = Some(from);
                let said = packet(OPENED, &[&body[18..26], &session, &[0; 12]]);
                send(&sign(PASSWORD.as_bytes(), said), from).await;
            }
            JOIN => {
                let key = viewer_key(PASSWORD, &group);
                if signed(&key, data).is_none() || body[24..40] != group {
                    send(&packet(REFUSED, &[&body[16..24], &[3]]), from).await;
                    continue;
                }
                let known = *viewers.entry(from).or_insert_with(|| p2c_crypto::random().unwrap());
                wants_key = true;
                send(&sign(&key, packet(JOINED, &[&body[16..24], &known])), from).await;
            }
            DATA if body[..8] == session => {
                let number = number(body, 8).unwrap();
                let ready = packet(CAST, &[&body[8..]]);
                for viewer in viewers.keys() {
                    send(&ready, *viewer).await;
                }
                gaps.remove(&number);
                gaps.extend((high.unwrap_or(number) + 1..number).map(|lost| (lost, None)));
                high = Some(high.map_or(number, |high| high.max(number)));
                tail.push_back((number, ready));
                if tail.len() > 8192 {
                    tail.pop_front();
                }
            }
            WANT => {
                for number in numbers(&body[8..]) {
                    if let Some((_, ready)) = tail.iter().rev().find(|(known, _)| *known == number)
                    {
                        send(ready, from).await;
                    }
                }
            }
            KEEP | WANT..=END if Some(from) != host && !viewers.contains_key(&from) => {
                send(&packet(END, &[&body[..8]]), from).await;
            }
            KEYASK => wants_key = true,
            END => drop(viewers.remove(&from)),
            _ => {}
        }
    }
}

fn place(at: SocketAddrV4) -> Place {
    Place { at: vec![at], road: false, user: "p2call".to_owned(), password: PASSWORD.to_owned() }
}

/// Кадр, содержимое которого можно проверить.
fn frame(number: u32, key: bool) -> Picture {
    let size = if key { 90_000 } else { 9_000 + number as usize % 500 };
    let data = (0..size).map(|at| (at as u32 ^ number) as u8).collect();
    Picture { width: 1920, height: 1080, key, time: i64::from(number) * 20, data }
}

struct Audience {
    viewer: Viewer,
    events: mpsc::UnboundedReceiver<ViewerEvent>,
}

fn watch(ticket: &Ticket, pair: &Pair) -> Audience {
    let (send, events) = mpsc::unbounded_channel();
    let reach = Reach { mirrors: Vec::new(), tell: Box::new(|_| {}) };
    // Билет доходит до зрителя запечатанным.
    let ticket: Ticket = pair.open("a", &pair.seal("a", ticket).unwrap()).unwrap();
    let viewer = Viewer::start(ticket, pair.clone(), reach, move |event| {
        let _ = send.send(event);
    });
    Audience { viewer: viewer.unwrap(), events }
}

/// Стрим 60 кадров в секунду со звуком; полный кадр — по просьбе.
fn film(
    host: Arc<Host>,
    mut keys: mpsc::UnboundedReceiver<HostEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let (mut number, start) = (0u32, Instant::now());
        let mut asked = true;
        loop {
            while let Ok(event) = keys.try_recv() {
                asked |= event == HostEvent::KeyWanted;
            }
            host.picture(frame(number, std::mem::take(&mut asked)));
            // Столько звука, сколько прошло времени.
            for at in 0..2 {
                let tone = |i: usize| ((number as usize * 2 + at) * 480 + i / 2) as f32 * 0.05;
                let samples: Vec<i16> = (0..960).map(|i| (tone(i).sin() * 9000.0) as i16).collect();
                host.sound(&samples);
            }
            number += 1;
            tokio::time::sleep_until(start + Duration::from_millis(20) * number).await;
        }
    })
}

#[derive(Default, Debug)]
struct Seen {
    pictures: Vec<Picture>,
    sounds: usize,
    loud: usize,
    longest: Duration,
    failed: Option<&'static str>,
}

async fn look(audience: &mut Audience, time: Duration) -> Seen {
    let (end, mut seen) = (Instant::now() + time, Seen::default());
    let mut last: Option<Instant> = None;
    while let Ok(Some(event)) = tokio::time::timeout_at(end, audience.events.recv()).await {
        match event {
            ViewerEvent::Picture(picture, _) => {
                let gap = last.map_or(Duration::ZERO, |last| last.elapsed());
                seen.longest = seen.longest.max(gap);
                last = Some(Instant::now());
                seen.pictures.push(picture);
            }
            ViewerEvent::Sound(samples) => {
                assert_eq!(samples.len(), 960);
                seen.sounds += 1;
                seen.loud += usize::from(samples.iter().any(|s| s.unsigned_abs() > 5000));
            }
            ViewerEvent::Failed(why) => seen.failed = Some(why),
            ViewerEvent::Up | ViewerEvent::Empty(_) => {}
        }
    }
    seen
}

/// Кадры целы, идут подряд, а после пропуска начинаются с полного.
fn check(seen: &Seen) {
    assert!(seen.pictures[0].key);
    for picture in &seen.pictures {
        assert_eq!(*picture, frame(picture.time as u32 / 20, picture.key), "кадр испорчен");
    }
    for two in seen.pictures.windows(2) {
        assert!(two[1].time == two[0].time + 20 || two[1].key && two[1].time > two[0].time);
    }
}

async fn stage(server: &Server) -> (Arc<Host>, tokio::task::JoinHandle<()>) {
    let (send, keys) = mpsc::unbounded_channel();
    let host = Host::open(place(server.at), None, move |event| {
        let _ = send.send(event);
    });
    let host = Arc::new(host.await.unwrap());
    (host.clone(), film(host, keys))
}

#[tokio::test]
async fn every_viewer_sees_the_whole_stream() {
    let server = Server::start(None).await;
    let (host, film) = stage(&server).await;
    let (one, two) = (Pair::new(b"one"), Pair::new(b"two"));
    let mut first = watch(&host.admit(one.clone()).1, &one);
    let early = look(&mut first, Duration::from_millis(700)).await;
    check(&early);
    let mut second = watch(&host.admit(two.clone()).1, &two);
    let time = Duration::from_secs(2);
    let (a, b) = tokio::join!(look(&mut first, time), look(&mut second, time));
    for seen in [&a, &b] {
        assert!(seen.pictures.len() > 85, "{} кадров", seen.pictures.len());
        assert!(seen.sounds > 170 && seen.loud > 160, "{} и {}", seen.sounds, seen.loud);
        assert_eq!(seen.failed, None);
    }
    check(&b);
    film.abort();
}

#[tokio::test]
async fn lost_packets_are_sent_again() {
    let server = Server::start(None).await;
    let (host, film) = stage(&server).await;
    let pair = Pair::new(b"one");
    let mut audience = watch(&host.admit(pair.clone()).1, &pair);
    look(&mut audience, Duration::from_millis(500)).await;
    // Теряется каждый двадцатый пакет на каждом участке пути.
    lose(50);
    let seen = look(&mut audience, Duration::from_secs(4)).await;
    lose(0);
    film.abort();
    // От рывков зритель мог завести запас: звук в нём ещё ждёт своей очереди.
    let rest = look(&mut audience, Duration::from_secs(1)).await;
    assert!(seen.pictures.len() > 180, "{} кадров", seen.pictures.len());
    assert!(seen.longest < Duration::from_millis(500), "замерло на {:?}", seen.longest);
    // На кадр приходится один пакет звука, то есть два кусочка. Занятая машина реже шлёт и то и
    // другое, поэтому сверяем их друг с другом.
    let packets = seen.pictures.len() + rest.pictures.len();
    let sounds = seen.sounds + rest.sounds;
    assert!(sounds * 100 > packets * 2 * 96, "{sounds} кусочков звука на {packets} кадров");
    // Без повторов пропал бы каждый десятый.
    let filled = FILLED.with(Cell::get);
    assert!(filled * 25 < packets, "не дошло звуков: {filled} из {packets}");
    assert_eq!((seen.failed, rest.failed), (None, None));
    for picture in seen.pictures.iter().chain(&rest.pictures) {
        assert_eq!(*picture, frame(picture.time as u32 / 20, picture.key), "кадр испорчен");
    }
}

/// Сеть замирает на полсекунды каждые две: сначала это видно, а потом рывки прячутся в запасе.
#[tokio::test]
async fn jerky_network_is_hidden_by_the_reserve() {
    let server = Server::start(None).await;
    let (host, film) = stage(&server).await;
    let pair = Pair::new(b"one");
    let mut audience = watch(&host.admit(pair.clone()).1, &pair);
    look(&mut audience, Duration::from_millis(2500)).await;
    let network = tokio::spawn(async {
        loop {
            lose(1000);
            sleep(Duration::from_millis(500)).await;
            lose(0);
            sleep(Duration::from_millis(1500)).await;
        }
    });
    look(&mut audience, Duration::from_secs(5)).await;
    // Кадр показывают в назначенное время, даже если пришёл он рывком.
    let end = Instant::now() + Duration::from_secs(6);
    let (mut shown, mut sounds, mut last) = (Vec::new(), 0, None::<u32>);
    while let Ok(Some(event)) = tokio::time::timeout_at(end, audience.events.recv()).await {
        match event {
            ViewerEvent::Picture(picture, due) => {
                assert!(due + Duration::from_millis(150) > Instant::now(), "кадр опоздал");
                let number = picture.time as u32 / 20;
                assert!(last.is_none_or(|last| last + 1 == number), "кадр пропал");
                last = Some(number);
                shown.push(due);
            }
            ViewerEvent::Sound(_) => sounds += 1,
            ViewerEvent::Failed(why) => panic!("{why}"),
            ViewerEvent::Up | ViewerEvent::Empty(_) => {}
        }
    }
    network.abort();
    let gap = shown.windows(2).map(|two| two[1].saturating_duration_since(two[0])).max().unwrap();
    assert!(shown.len() > 250 && sounds > 500, "{} кадров, {sounds} звуков", shown.len());
    assert!(gap < Duration::from_millis(150), "замерло на {gap:?}");
    film.abort();
}

#[tokio::test]
async fn who_left_cannot_open_what_comes_next() {
    let server = Server::start(None).await;
    let (host, film) = stage(&server).await;
    let (one, two) = (Pair::new(b"one"), Pair::new(b"two"));
    let (_, ticket) = host.admit(one.clone());
    let mut stays = watch(&ticket, &one);
    let (guest, ticket) = host.admit(two.clone());
    let mut leaves = watch(&ticket, &two);
    let time = Duration::from_millis(600);
    tokio::join!(look(&mut stays, time), look(&mut leaves, time));
    host.dismiss(guest);
    sleep(Duration::from_millis(200)).await;
    let time = Duration::from_millis(600);
    let (a, b) = tokio::join!(look(&mut stays, time), look(&mut leaves, time));
    assert!(a.pictures.len() > 30, "{} кадров", a.pictures.len());
    // Сервер ещё шлёт ему пакеты, но открыть он успел только то, что ушло до смены ключа.
    assert!(b.pictures.len() < 15, "{} кадров", b.pictures.len());
    let after = look(&mut leaves, Duration::from_millis(500)).await;
    assert!(after.pictures.is_empty() && after.loud == 0);
    film.abort();
}

#[tokio::test]
async fn stream_survives_a_restart_of_the_server() {
    let server = Server::start(None).await;
    let (host, film) = stage(&server).await;
    let pair = Pair::new(b"one");
    let mut audience = watch(&host.admit(pair.clone()).1, &pair);
    assert!(!look(&mut audience, Duration::from_millis(500)).await.pictures.is_empty());
    let at = server.at;
    drop(server);
    sleep(Duration::from_millis(300)).await;
    let _server = Server::start(Some(at)).await;
    look(&mut audience, Duration::from_secs(9)).await;
    let seen = look(&mut audience, Duration::from_secs(1)).await;
    assert!(seen.pictures.len() > 40, "{} кадров", seen.pictures.len());
    assert!(host.alive());
    film.abort();
}

#[tokio::test]
async fn wrong_password_and_dead_server_are_told_apart() {
    let server = Server::start(None).await;
    let wrong = Place { password: "no".to_owned(), ..place(server.at) };
    let error = Host::open(wrong, None, |_| {}).await.err().unwrap();
    assert_eq!(error.downcast_ref(), Some(&Refused::Login));
    let dead = place("127.0.0.1:9".parse().unwrap());
    let error = ask(&dead, None, Duration::from_millis(600)).await.unwrap_err();
    assert!(error.to_string().contains("не отвечает"), "{error:#}");
}

#[tokio::test]
async fn unanswered_knock_tells_the_own_address() {
    // Вместо STUN — сокет, который отвечает как он, а сервера на месте нет.
    let mirror = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let at = mirror.local_addr().unwrap();
    tokio::spawn(async move {
        let mut data = [0; 100];
        let (_, from) = mirror.recv_from(&mut data).await.unwrap();
        let SocketAddr::V4(from) = from else { return };
        let mut said = vec![1, 1, 0, 12, 0x21, 0x12, 0xA4, 0x42];
        said.extend_from_slice(&data[8..20]);
        said.extend_from_slice(&[0, 0x20, 0, 8, 0, 1]);
        let port = from.port() ^ 0x2112;
        said.extend_from_slice(&port.to_be_bytes());
        let mask = [0x21, 0x12, 0xA4, 0x42];
        said.extend(from.ip().octets().iter().zip(mask).map(|(a, b)| a ^ b));
        mirror.send_to(&said, from).await.unwrap();
    });
    let (send, mut told) = mpsc::unbounded_channel();
    let reach = Reach { mirrors: vec![at], tell: Box::new(move |at| _ = send.send(at)) };
    let dead = place("127.0.0.1:9".parse().unwrap());
    let opening = Host::open(dead, Some(reach), |_| {});
    let _ = timeout(Duration::from_millis(700), opening).await;
    let own = told.try_recv().expect("адрес не узнали");
    assert!(own.ip().is_loopback() && own.port() != 0);
}

/// Дорога до настоящего сервера: стрим по ней цел, а чужого она не пускает.
#[tokio::test(flavor = "multi_thread")]
async fn road_leads_to_the_real_server() {
    let Ok(at) = std::env::var("P2CALL_MEDIA") else {
        eprintln!("пропущено: нет P2CALL_MEDIA");
        return;
    };
    let far = Far { at: vec![at.parse().unwrap()], ..Far::default() };
    let crossing = Crossing { mirrors: Vec::new(), tell: Box::new(|_| {}) };
    let wait = Duration::from_secs(3);
    let wrong = Road::open("p2call", "no", &far, &crossing, wait, || {}).await;
    let refused = wrong.unwrap_err().downcast_ref::<Refused>().copied();
    let road = Road::open("p2call", PASSWORD, &far, &crossing, wait, || {}).await;
    if refused.is_none() && road.is_err() {
        eprintln!("пропущено: этот сервер старше 0.2.0");
        return;
    }
    assert_eq!(refused, Some(Refused::Login));
    let road = road.unwrap();
    let place = Place { road: true, ..place(road.door()) };
    let (send, keys) = mpsc::unbounded_channel();
    let host = Host::open(place, None, move |event| _ = send.send(event)).await.unwrap();
    let host = Arc::new(host);
    assert!(!host.found().at_home());
    let film = film(host.clone(), keys);
    let pair = Pair::new(&[1]);
    let mut ticket = host.admit(pair.clone()).1;
    assert!(!ticket.at.contains(&road.door()), "вход в дорогу чужому ничего не скажет");
    ticket.through(road.door(), &road.known());
    let mut one = watch(&ticket, &pair);
    look(&mut one, Duration::from_secs(1)).await;
    let first = look(&mut one, Duration::from_secs(2)).await;
    // Дорогу проложили заново: стрим этого не замечает.
    road.doubt();
    road.cross(&far, &crossing, wait).await.unwrap();
    let then = look(&mut one, Duration::from_secs(2)).await;
    println!("кадров до и после: {} и {}", first.pictures.len(), then.pictures.len());
    assert!(first.pictures.len() > 90 && then.pictures.len() > 90 && then.failed.is_none());
    assert!(road.alive() && road.busy());
    film.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn real_server_carries_the_stream() {
    let Ok(at) = std::env::var("P2CALL_MEDIA") else {
        eprintln!("пропущено: нет P2CALL_MEDIA");
        return;
    };
    let server = place(at.parse().unwrap());
    let found = ask(&server, None, Duration::from_secs(3)).await.unwrap();
    println!("снаружи виден: {}, дома виден: {}", found.external.is_some(), found.local.is_some());
    let (send, keys) = mpsc::unbounded_channel();
    let host = Host::open(server, None, move |event| _ = send.send(event)).await.unwrap();
    let host = Arc::new(host);
    let film = film(host.clone(), keys);
    let mut audience = Vec::new();
    for number in 0..5u8 {
        let pair = Pair::new(&[number]);
        audience.push(watch(&host.admit(pair.clone()).1, &pair));
    }
    let mut tasks = Vec::new();
    for mut one in audience {
        tasks.push(tokio::spawn(async move {
            look(&mut one, Duration::from_secs(1)).await;
            let seen = look(&mut one, Duration::from_secs(10)).await;
            one.viewer.refresh();
            seen
        }));
    }
    for (number, task) in tasks.into_iter().enumerate() {
        let seen = task.await.unwrap();
        println!(
            "зритель {number}: {} кадров, {} звуков, самый долгий перерыв {:?}",
            seen.pictures.len(),
            seen.sounds,
            seen.longest
        );
        assert!(seen.pictures.len() > 450 && seen.failed.is_none());
    }
    film.abort();
}
