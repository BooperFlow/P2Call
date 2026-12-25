//! Настоящий медиасервер: `P2CALL_TURN=адрес:порт`, логин и пароль — `p2call` и `test-password`.

use std::net::SocketAddr;
use std::time::Duration;

use p2c_crypto::CallKey;
use p2c_direct::{Doors, Event, Link, Plan, Relay, RelayServer, Tunnel};
use tokio::sync::mpsc;
use tokio::time::timeout;

fn server() -> Option<RelayServer> {
    let Ok(address) = std::env::var("P2CALL_TURN") else {
        eprintln!("пропущено: нет P2CALL_TURN");
        return None;
    };
    let (user, password) = ("p2call".to_owned(), "test-password".to_owned());
    Some(RelayServer { address: address.parse().unwrap(), user, password })
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_password_is_explained() {
    let Some(server) = server() else { return };
    let error = Relay::open(&RelayServer { password: "no".to_owned(), ..server }).await;
    let text = error.unwrap_err().to_string();
    assert!(text.contains("логин или пароль"), "{text}");
}

/// Один или оба ходят только через сервер: письма, пакеты звонка и большие посылки доходят.
#[tokio::test(flavor = "multi_thread")]
async fn everything_goes_through_the_server() {
    let Some(server) = server() else { return };
    for other_too in [false, true] {
        let closed = Plan { relay: Some(server.clone()), only_relay: true, ..Plan::default() };
        let one = Doors::open(&closed).await.unwrap();
        assert_eq!(one.addresses, one.way().relays, "своего адреса не выдаём");
        let plan = if other_too { closed } else { Plan::default() };
        let mut two = Doors::open(&plan).await.unwrap();
        if let (true, false) = (server.address.ip().is_loopback(), other_too) {
            // Сервер на этом же компьютере видит нас не под тем адресом, что остальная сеть.
            let port = two.addresses[0].port();
            two.addresses.push(SocketAddr::new(server.address.ip(), port));
        }
        let (to_one, to_two) = (one.way(), two.way());
        let start = |doors, first, way| {
            let (sender, events) = mpsc::unbounded_channel();
            let tunnel = Tunnel::new(&CallKey::new(vec![3; 256]), first);
            (Link::start(doors, tunnel, way, move |e| drop(sender.send(e))), events)
        };
        let (one, mut from_two) = start(one, true, to_two);
        let (two, mut from_one) = start(two, false, to_one);
        for tag in 0..40 {
            one.send(tag, vec![tag as u8; 9000]).unwrap();
        }
        let (mut letters, mut frames) = (0, 0);
        while letters < 40 {
            match timeout(Duration::from_secs(10), from_one.recv()).await.unwrap().unwrap() {
                Event::Message(data, receipt) => {
                    assert_eq!(data, vec![data[0]; 9000]);
                    receipt.confirm();
                    letters += 1;
                }
                Event::Up => (0..50).for_each(|_| two.carrier().carry(vec![1; 1250])),
                other => panic!("{other:?}"),
            }
        }
        while frames < 50 {
            match timeout(Duration::from_secs(10), from_two.recv()).await.unwrap().unwrap() {
                Event::Frame(data) => frames += usize::from(data.len() == 1250),
                Event::Up | Event::Delivered(_) => {}
                other => panic!("{other:?}"),
            }
        }
    }
}
