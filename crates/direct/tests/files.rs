//! Файлы идут через плохую и через медленную сеть, обрываются и продолжаются.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use p2c_crypto::CallKey;
use p2c_direct::{Doors, Event, Gone, Link, PIECE, Plan, Tunnel};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, sleep_until, timeout};

const FILE: [u8; 16] = [7; 16];

/// Дорога в одну сторону.
#[derive(Clone, Copy, Default)]
struct Road {
    /// Каждый какой пакет теряется; ноль — никакой.
    lost: u32,
    delay: Duration,
    /// Байт в секунду; ноль — сколько угодно.
    speed: u64,
}

/// Очередь роутера: сколько микросекунд ждал последний пакет и сколько — самый невезучий.
#[derive(Default)]
struct Queue {
    now: AtomicU64,
    worst: AtomicU64,
}

/// Как роутер: передаёт по одному, остальные ждут в очереди, а при полной очереди теряются.
async fn network(
    one: SocketAddr,
    two: SocketAddr,
    road: Road,
) -> (SocketAddr, SocketAddr, Arc<Queue>) {
    const FULL: Duration = Duration::from_millis(800);
    let any = SocketAddr::new(one.ip(), 0);
    let near_one = Arc::new(UdpSocket::bind(any).await.unwrap());
    let near_two = Arc::new(UdpSocket::bind(any).await.unwrap());
    let shown = (near_one.local_addr().unwrap(), near_two.local_addr().unwrap());
    let queue = Arc::new(Queue::default());
    for (from, to, target) in [(near_one.clone(), near_two.clone(), two), (near_two, near_one, one)]
    {
        let queue = queue.clone();
        let (line, mut waiting) = mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
        tokio::spawn(async move {
            while let Some((when, data)) = waiting.recv().await {
                // Таймер округляет до миллисекунды вверх, поэтому без нужды его не трогаем.
                if when > Instant::now() {
                    sleep_until(when).await;
                }
                let _ = to.send_to(&data, target).await;
            }
        });
        tokio::spawn(async move {
            let (mut buffer, mut chance) = ([0; 2048], 0x2545_F491u32);
            let mut free = Instant::now();
            while let Ok((length, _)) = from.recv_from(&mut buffer).await {
                chance ^= chance << 13;
                chance ^= chance >> 17;
                chance ^= chance << 5;
                let now = Instant::now();
                if road.lost != 0 && chance % road.lost == 0 || free > now + FULL {
                    continue;
                }
                if road.speed != 0 {
                    let takes = length as f64 / road.speed as f64;
                    free = free.max(now) + Duration::from_secs_f64(takes);
                    let wait = (free - now).as_micros() as u64;
                    queue.now.store(wait, Ordering::Relaxed);
                    queue.worst.fetch_max(wait, Ordering::Relaxed);
                }
                let _ = line.send((free.max(now) + road.delay, buffer[..length].to_vec()));
            }
        });
    }
    (shown.0, shown.1, queue)
}

fn byte(place: u64) -> u8 {
    (place ^ place >> 9 ^ place >> 17) as u8
}

fn piece(index: u64, size: u64) -> Vec<u8> {
    let start = index * PIECE as u64;
    (start..(start + PIECE as u64).min(size)).map(byte).collect()
}

/// Держит соединение и раздаёт файл указанного размера.
fn serve(doors: Doors, addresses: Vec<SocketAddr>, size: u64) -> tokio::task::JoinHandle<()> {
    let (sender, mut events) = mpsc::unbounded_channel();
    let tunnel = Tunnel::new(&CallKey::new(vec![9; 256]), true);
    let link = Link::start(doors, tunnel, addresses, move |event| drop(sender.send(event)));
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if let Event::Wish(wish) = event {
                if wish.file != FILE {
                    link.giver().refuse(&wish);
                    continue;
                }
                for index in wish.pieces() {
                    link.giver().give(&wish, index, piece(index, size));
                }
            }
        }
    })
}

async fn pair(road: Road, size: u64) -> (Link, tokio::task::JoinHandle<()>, Arc<Queue>) {
    let (one, two) = (
        Doors::open(&Plan::default()).await.unwrap(),
        Doors::open(&Plan::default()).await.unwrap(),
    );
    let local = |doors: &Doors| *doors.addresses.iter().find(|a| a.is_ipv4()).unwrap();
    let (near_one, near_two, queue) = network(local(&one), local(&two), road).await;
    let server = serve(one, vec![near_one], size);
    let tunnel = Tunnel::new(&CallKey::new(vec![9; 256]), false);
    (Link::start(two, tunnel, vec![near_two], |_| {}), server, queue)
}

/// Получает файл и возвращает, сколько пришло кусков и за какое время.
async fn receive(link: &Link, size: u64, from: u64) -> (u64, Duration) {
    let (sink, mut got) = mpsc::channel(256);
    let started = Instant::now();
    link.fetch(FILE, size, from, sink);
    let mut index = from;
    while let Some(data) = timeout(Duration::from_secs(30), got.recv()).await.expect("застряло")
    {
        assert!(data.unwrap() == piece(index, size), "кусок {index} испорчен");
        index += 1;
    }
    (index - from, started.elapsed())
}

fn megabits(size: u64, time: Duration) -> f64 {
    size as f64 * 8.0 / 1e6 / time.as_secs_f64()
}

#[tokio::test(flavor = "multi_thread")]
async fn good_network_is_used_fully() {
    let size = 60_000_123;
    let (link, _server, _) = pair(Road::default(), size).await;
    let (pieces, time) = receive(&link, size, 0).await;
    assert_eq!(pieces, size.div_ceil(PIECE as u64));
    println!("без преград: {:.0} Мбит/с", megabits(size, time));
    assert!(megabits(size, time) > 80.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn losses_neither_spoil_nor_stop_the_file() {
    let size = 6_000_000;
    let road = Road { lost: 8, delay: Duration::from_millis(40), speed: 0 };
    let (link, _server, _) = pair(road, size).await;
    let (pieces, time) = receive(&link, size, 0).await;
    assert_eq!(pieces, size.div_ceil(PIECE as u64));
    println!("теряется каждый восьмой пакет: {:.1} Мбит/с", megabits(size, time));
    assert!(megabits(size, time) > 5.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn slow_network_is_filled_but_not_clogged() {
    let size = 12_000_000;
    let road = Road { lost: 0, delay: Duration::from_millis(25), speed: 2_000_000 };
    let (link, _server, queue) = pair(road, size).await;
    let watch = tokio::spawn(async move {
        // Разгон не в счёт: разговор помешает сильнее всего то, что длится.
        sleep(Duration::from_millis(1500)).await;
        let mut waits = Vec::new();
        for _ in 0..80 {
            waits.push(queue.now.load(Ordering::Relaxed) as f64 / 1000.0);
            sleep(Duration::from_millis(50)).await;
        }
        waits.sort_by(f64::total_cmp);
        (waits[40], waits[76], queue.worst.load(Ordering::Relaxed) as f64 / 1000.0)
    });
    let (_, time) = receive(&link, size, 0).await;
    let (usual, high, worst) = watch.await.unwrap();
    let speed = megabits(size, time);
    println!(
        "канал 16 Мбит/с: {speed:.1} Мбит/с, очередь {usual:.0}–{high:.0} мс, в разгоне {worst:.0} мс"
    );
    assert!(speed > 11.0, "канал простаивает: {speed}");
    assert!(high < 110.0, "очередь {high} мс: разговор заикался бы");
}

#[tokio::test(flavor = "multi_thread")]
async fn broken_transfer_goes_on_from_the_same_place() {
    let size = 3_000_000;
    let road = Road { lost: 20, delay: Duration::from_millis(10), speed: 4_000_000 };
    let (link, server, _) = pair(road, size).await;
    let (sink, mut got) = mpsc::channel(64);
    link.fetch(FILE, size, 0, sink);
    let mut index = 0;
    while let Some(data) = got.recv().await {
        assert!(data.unwrap() == piece(index, size));
        index += 1;
        if index == 900 {
            // Собеседник пропал, не попрощавшись.
            server.abort();
            drop(link);
            break;
        }
    }
    while let Some(Ok(data)) = got.recv().await {
        assert!(data == piece(index, size));
        index += 1;
    }
    let count = size.div_ceil(PIECE as u64);
    assert!(index < count);
    let (link, _server, _) = pair(road, size).await;
    assert_eq!(receive(&link, size, index).await.0, count - index);
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_file_is_refused_at_once() {
    let (link, _server, _) = pair(Road::default(), 5).await;
    let (sink, mut got) = mpsc::channel(1);
    link.fetch([0; 16], 10_000, 0, sink);
    let answer = timeout(Duration::from_secs(5), got.recv()).await.unwrap();
    assert_eq!(answer, Some(Err(Gone)));
}
