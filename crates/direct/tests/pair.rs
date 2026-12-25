//! Две стороны на одном компьютере, а между ними — плохая сеть.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use p2c_crypto::CallKey;
use p2c_direct::{Doors, Event, Link, Plan, Tunnel};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, timeout};

struct Side {
    link: Link,
    events: mpsc::UnboundedReceiver<Event>,
}

fn tunnel(first: bool) -> Tunnel {
    Tunnel::new(&CallKey::new(vec![9; 256]), first)
}

fn start(doors: Doors, first: bool, addresses: Vec<SocketAddr>) -> Side {
    let (sender, events) = mpsc::unbounded_channel();
    let tell = move |event| drop(sender.send(event));
    Side { link: Link::start(doors, tunnel(first), addresses, tell), events }
}

impl Side {
    async fn next(&mut self) -> Event {
        timeout(Duration::from_secs(20), self.events.recv()).await.unwrap().unwrap()
    }
}

fn local(doors: &Doors) -> SocketAddr {
    let v4 = doors.addresses.iter().find(|address| address.is_ipv4());
    *v4.expect("нет ни одного адреса IPv4")
}

/// Пересылает пакеты в обе стороны, теряя каждый пятый и задерживая каждый пятый, но вразброс.
async fn bad_network(one: SocketAddr, two: SocketAddr) -> (SocketAddr, SocketAddr) {
    let any = SocketAddr::new(one.ip(), 0);
    let near_one = Arc::new(UdpSocket::bind(any).await.unwrap());
    let near_two = Arc::new(UdpSocket::bind(any).await.unwrap());
    let shown = (near_one.local_addr().unwrap(), near_two.local_addr().unwrap());
    for (from, to, target) in [(near_one.clone(), near_two.clone(), two), (near_two, near_one, one)]
    {
        tokio::spawn(async move {
            let (mut buffer, mut chance) = ([0; 2048], 0x2545_F491u32);
            while let Ok((length, _)) = from.recv_from(&mut buffer).await {
                chance ^= chance << 13;
                chance ^= chance >> 17;
                chance ^= chance << 5;
                if chance % 5 == 0 {
                    continue;
                }
                let (to, data) = (to.clone(), buffer[..length].to_vec());
                let late = if chance % 5 == 1 { 40 } else { 0 };
                tokio::spawn(async move {
                    sleep(Duration::from_millis(late)).await;
                    let _ = to.send_to(&data, target).await;
                });
            }
        });
    }
    // Первый видит второго за адресом рядом с собой, и наоборот.
    shown
}

#[tokio::test(flavor = "multi_thread")]
async fn every_message_arrives_once_over_a_bad_network() {
    let (one, two) = (
        Doors::open(&Plan::default()).await.unwrap(),
        Doors::open(&Plan::default()).await.unwrap(),
    );
    let (near_one, near_two) = bad_network(local(&one), local(&two)).await;
    let mut one = start(one, true, vec![near_one]);
    let mut two = start(two, false, vec![near_two]);
    // Сообщения ждут, даже если дорога ещё не найдена.
    let text = |tag: u64| vec![tag as u8; 1 + tag as usize * 900];
    for tag in 0..30 {
        one.link.send(tag, text(tag)).unwrap();
        two.link.send(tag, text(tag)).unwrap();
    }
    let exchange = async |side: &mut Side| {
        let (mut came, mut delivered) = (BTreeSet::new(), BTreeSet::new());
        while came.len() < 30 || delivered.len() < 30 {
            match side.next().await {
                Event::Message(data, receipt) => {
                    assert_eq!(data, text(data[0].into()));
                    assert!(came.insert(data[0]), "сообщение пришло дважды");
                    receipt.confirm();
                }
                Event::Delivered(tag) => assert!(delivered.insert(tag), "две расписки"),
                Event::Up | Event::Frame(_) => {}
                Event::Wish(wish) => panic!("файлов никто не просил: {wish:?}"),
                Event::Down { .. } => panic!("соединение оборвалось"),
            }
        }
    };
    tokio::join!(exchange(&mut one), exchange(&mut two));
    assert!(one.link.send(1, vec![0; 70_000]).is_err());
    drop(one.link);
    assert!(matches!(two.next().await, Event::Down { reached: true }), "прощания не слышно");
}

#[tokio::test(flavor = "multi_thread")]
async fn unconfirmed_message_is_not_delivered() {
    let (one, two) = (
        Doors::open(&Plan::default()).await.unwrap(),
        Doors::open(&Plan::default()).await.unwrap(),
    );
    let (to_one, to_two) = (local(&one), local(&two));
    let mut one = start(one, true, vec![to_two]);
    let mut two = start(two, false, vec![to_one]);
    one.link.send(7, b"text".to_vec()).unwrap();
    let receipt = loop {
        if let Event::Message(data, receipt) = two.next().await {
            assert_eq!(data, b"text");
            break receipt;
        }
    };
    assert!(matches!(one.next().await, Event::Up));
    let early = timeout(Duration::from_secs(2), one.events.recv()).await;
    assert!(early.is_err(), "доставлено до сохранения: {early:?}");
    receipt.confirm();
    assert!(matches!(one.next().await, Event::Delivered(7)));
}

#[tokio::test(flavor = "multi_thread")]
async fn stranger_is_not_let_in_and_the_search_ends() {
    let (one, two) = (
        Doors::open(&Plan::default()).await.unwrap(),
        Doors::open(&Plan::default()).await.unwrap(),
    );
    let (to_one, to_two) = (local(&one), local(&two));
    let started = Instant::now();
    let mut one = start(one, true, vec![to_two]);
    let (sender, _keep) = mpsc::unbounded_channel();
    let other_key = Tunnel::new(&CallKey::new(vec![1; 256]), false);
    let _two = Link::start(two, other_key, vec![to_one], move |e| drop(sender.send(e)));
    assert!(matches!(one.next().await, Event::Down { reached: false }));
    assert!(started.elapsed() < Duration::from_secs(16));
}
