//! Мост для звонков: дорогу, которую нашло прямое соединение, движок звонков видит как посредника
//! TURN на этом же устройстве.
//!
//! Движок сам ищет путь к собеседнику, но умеет меньше нас. Если у него не выходит, он берёт
//! мост: пакеты, и без того зашифрованные, уходят через [`Link`](crate::Link) к мосту на той
//! стороне.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use anyhow::{Context, Result};
use parking_lot::Mutex;

use crate::doors::own_address;
use crate::link::Carrier;
use crate::stun::{self, Id, Reader, Writer};
use crate::wire::Wire;

const REALM: &str = "p2call";
/// Сколько мест держим сразу: движок занимает по одному на каждую сеть устройства.
const PLACES: usize = 64;
const FIRST_PORT: u16 = 50_000;
const LIFETIME: u32 = 600;
/// Адреса для примеров (RFC 5737): в настоящей сети их не бывает, наружу они не попадают.
const SIDES: [Ipv4Addr; 2] = [Ipv4Addr::new(192, 0, 2, 1), Ipv4Addr::new(192, 0, 2, 2)];

/// Закрывается, когда его отпускают.
pub struct Bridge {
    pub address: SocketAddr,
    pub user: String,
    pub password: String,
    inner: Arc<Inner>,
    task: tokio::task::JoinHandle<()>,
}

struct Inner {
    wire: Wire,
    /// Адреса этого устройства: остальным мост не отвечает, даже чтобы отказать.
    near: Vec<IpAddr>,
    key: [u8; 16],
    user: String,
    nonce: String,
    ours: Ipv4Addr,
    theirs: Ipv4Addr,
    places: Mutex<Places>,
    road: Mutex<Option<Carrier>>,
}

#[derive(Default)]
struct Places {
    by_port: HashMap<u16, Place>,
    by_client: HashMap<SocketAddr, u16>,
    next: u16,
}

struct Place {
    client: SocketAddr,
    /// Каналы: номер и порт на той стороне.
    channels: Vec<(u16, u16)>,
}

/// Где открыть мост, чтобы его видел только движок на этом же устройстве.
fn home() -> IpAddr {
    // Движок пишет с адреса сети, а с него Windows на 127.0.0.1 не пускает.
    let own = if cfg!(windows) { own_address(true).or_else(|| own_address(false)) } else { None };
    own.unwrap_or(Ipv4Addr::LOCALHOST.into())
}

impl Bridge {
    /// `first` — у сторон разные адреса, и обе должны понимать одинаково, у кого какой.
    pub fn open(first: bool) -> Result<Self> {
        let wire = Wire::at(SocketAddr::new(home(), 0))?;
        let address = wire.local().context("мост не открылся")?;
        let secret = || Ok::<_, anyhow::Error>(p2c_crypto::encode(&p2c_crypto::random::<18>()?));
        let (user, password) = (secret()?, secret()?);
        let [mut ours, mut theirs] = SIDES;
        if !first {
            std::mem::swap(&mut ours, &mut theirs);
        }
        let near = if_addrs::get_if_addrs().context("сеть недоступна")?;
        let inner = Arc::new(Inner {
            wire,
            near: near.iter().map(if_addrs::Interface::ip).collect(),
            key: stun::key(&user, REALM, &password),
            user: user.clone(),
            nonce: secret()?,
            ours,
            theirs,
            places: Mutex::default(),
            road: Mutex::default(),
        });
        let work = inner.clone();
        let task = tokio::spawn(async move {
            let mut buffer = [0; 2048];
            loop {
                // В Windows ошибка здесь — отголосок прошлой отправки, а не конец.
                if let Ok((length, from)) = work.wire.recv_from(&mut buffer).await
                    && work.near.contains(&from.ip())
                {
                    work.hear(&buffer[..length], from);
                }
            }
        });
        Ok(Self { address, user, password, inner, task })
    }

    /// Дорога найдена (или сменилась): дальше пакеты идут по ней.
    pub fn attach(&self, road: Carrier) {
        *self.inner.road.lock() = Some(road);
    }

    /// Пакет с той стороны.
    pub fn deliver(&self, frame: &[u8]) {
        self.inner.deliver(frame);
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Inner {
    fn hear(&self, data: &[u8], from: SocketAddr) {
        let Some(first) = data.first() else { return };
        if (0x40..0x50).contains(first) {
            let Some((head, body)) = data.split_first_chunk::<4>() else { return };
            let number = u16::from_be_bytes([head[0], head[1]]);
            let length = usize::from(u16::from_be_bytes([head[2], head[3]]));
            let to = {
                let places = self.places.lock();
                let Some(port) = places.by_client.get(&from) else { return };
                let Some(place) = places.by_port.get(port) else { return };
                let channels = &place.channels;
                channels.iter().find(|known| known.0 == number).map(|known| (*port, known.1))
            };
            if let (Some((port, to)), Some(body)) = (to, body.get(..length)) {
                self.carry(port, to, body);
            }
            return;
        }
        let Some(read) = Reader::new(data) else { return };
        if read.kind == stun::SEND | stun::NOTE {
            let port = self.places.lock().by_client.get(&from).copied();
            if let (Some(port), Some(to), Some(body)) =
                (port, self.peer(&read), read.get(stun::BODY))
            {
                self.carry(port, to, body);
            }
        } else if read.class() == stun::REQUEST
            && let Some(answer) = self.answer(&read, from)
        {
            let _ = self.wire.try_send_to(&answer, from);
        }
    }

    /// Порт собеседника. Наружу мост не ведёт: адреса, кроме того берега, для него нет.
    fn peer(&self, read: &Reader) -> Option<u16> {
        let peer = read.address(stun::PEER)?;
        (peer.ip() == IpAddr::V4(self.theirs)).then_some(peer.port())
    }

    fn answer(&self, read: &Reader, from: SocketAddr) -> Option<Vec<u8>> {
        let method = read.method();
        if method == stun::BINDING {
            let answer = Writer::new(method | stun::DONE, &read.id);
            return Some(answer.address(stun::MAPPED, from).done());
        }
        let known = read.get(stun::USERNAME) == Some(self.user.as_bytes())
            && read.get(stun::NONCE) == Some(self.nonce.as_bytes())
            && read.signed(&self.key);
        if !known {
            return Some(self.refuse(method, &read.id, 401));
        }
        let mut places = self.places.lock();
        let done = Writer::new(method | stun::DONE, &read.id);
        let done = match method {
            stun::ALLOCATE => {
                let Some(port) = places.take(from) else {
                    drop(places);
                    return Some(self.refuse(method, &read.id, 486));
                };
                done.address(stun::RELAYED, SocketAddr::new(self.ours.into(), port))
                    .add(stun::LIFETIME, &LIFETIME.to_be_bytes())
                    .address(stun::MAPPED, from)
            }
            stun::REFRESH => {
                let lifetime = read.number(stun::LIFETIME).unwrap_or(LIFETIME).min(LIFETIME);
                if lifetime == 0
                    && let Some(port) = places.by_client.remove(&from)
                {
                    places.by_port.remove(&port);
                }
                done.add(stun::LIFETIME, &lifetime.to_be_bytes())
            }
            stun::PERMIT => done,
            stun::BIND => {
                let port = *places.by_client.get(&from)?;
                let number = (read.number(stun::CHANNEL)? >> 16) as u16;
                // Чужой адрес подтверждаем, чтобы движок не считал мост сломанным, но не помним.
                if let Some(to) = self.peer(read) {
                    let channels = &mut places.by_port.get_mut(&port)?.channels;
                    channels.retain(|known| known.0 != number);
                    if channels.len() < PLACES {
                        channels.push((number, to));
                    }
                }
                done
            }
            _ => return None,
        };
        Some(done.signed(&self.key))
    }

    fn refuse(&self, method: u16, id: &Id, code: u16) -> Vec<u8> {
        Writer::new(method | stun::FAIL, id)
            .add(stun::ERROR, &[0, 0, (code / 100) as u8, (code % 100) as u8])
            .add(stun::REALM, REALM.as_bytes())
            .add(stun::NONCE, self.nonce.as_bytes())
            .done()
    }

    fn carry(&self, from: u16, to: u16, body: &[u8]) {
        if let Some(road) = &*self.road.lock() {
            road.carry([&to.to_be_bytes()[..], &from.to_be_bytes(), body].concat());
        }
    }

    fn deliver(&self, frame: &[u8]) {
        let Some((head, body)) = frame.split_first_chunk::<4>() else { return };
        let to = u16::from_be_bytes([head[0], head[1]]);
        let from = u16::from_be_bytes([head[2], head[3]]);
        let (client, channel) = {
            let places = self.places.lock();
            let Some(place) = places.by_port.get(&to) else { return };
            let channel = place.channels.iter().find(|known| known.1 == from).map(|known| known.0);
            (place.client, channel)
        };
        let packet = match channel {
            Some(number) => {
                let length = body.len() as u16;
                [&number.to_be_bytes()[..], &length.to_be_bytes(), body].concat()
            }
            None => Writer::new(stun::DATA | stun::NOTE, &[0; 12])
                .address(stun::PEER, SocketAddr::new(self.theirs.into(), from))
                .add(stun::BODY, body)
                .done(),
        };
        // Не помещается в очередь — пропадёт, как в любой сети.
        let _ = self.wire.try_send_to(&packet, client);
    }
}

impl Places {
    fn take(&mut self, client: SocketAddr) -> Option<u16> {
        if let Some(port) = self.by_client.get(&client) {
            return Some(*port);
        }
        if self.by_port.len() >= PLACES {
            return None;
        }
        // Мест гораздо меньше, чем портов, поэтому свободный найдётся.
        let port = loop {
            let port = FIRST_PORT + self.next;
            self.next = (self.next + 1) % 10_000;
            if !self.by_port.contains_key(&port) {
                break port;
            }
        };
        self.by_port.insert(port, Place { client, channels: Vec::new() });
        self.by_client.insert(client, port);
        Some(port)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::net::UdpSocket;
    use tokio::time::timeout;

    use super::*;

    async fn ask(socket: &UdpSocket, bridge: &Bridge, data: &[u8]) -> Option<Vec<u8>> {
        socket.send_to(data, bridge.address).await.unwrap();
        let mut buffer = [0; 2048];
        let got = timeout(Duration::from_millis(300), socket.recv_from(&mut buffer)).await;
        got.ok().map(|got| buffer[..got.unwrap().0].to_vec())
    }

    #[tokio::test]
    async fn bridge_leads_nowhere_without_the_password() {
        let bridge = Bridge::open(true).unwrap();
        #[cfg(not(windows))]
        assert!(bridge.address.ip().is_loopback(), "мост видно из сети");
        let socket = UdpSocket::bind((bridge.address.ip(), 0)).await.unwrap();
        let take = |key: &[u8; 16], nonce: &str| {
            Writer::new(stun::ALLOCATE | stun::REQUEST, &[1; 12])
                .add(stun::USERNAME, bridge.user.as_bytes())
                .add(stun::REALM, REALM.as_bytes())
                .add(stun::NONCE, nonce.as_bytes())
                .signed(key)
        };
        let refused = |answer: Option<Vec<u8>>| {
            Reader::new(&answer.unwrap()).is_some_and(|read| read.error() == Some(401))
        };
        let nonce = bridge.inner.nonce.clone();
        assert!(refused(ask(&socket, &bridge, &take(&[0; 16], &nonce)).await), "чужой пароль");
        assert!(refused(ask(&socket, &bridge, &take(&bridge.inner.key, "old")).await));
        // Без места пакеты пропадают молча, а мусор ничего не ломает.
        let note = Writer::new(stun::SEND | stun::NOTE, &[2; 12])
            .address(stun::PEER, SocketAddr::new(SIDES[1].into(), FIRST_PORT))
            .add(stun::BODY, b"x")
            .done();
        for junk in [&note[..], &[0x40, 0, 0, 1, 7], &[0x40], &[0; 20], &[]] {
            assert!(ask(&socket, &bridge, junk).await.is_none());
        }
        let answer = ask(&socket, &bridge, &take(&bridge.inner.key, &nonce)).await.unwrap();
        let read = Reader::new(&answer).unwrap();
        assert_eq!(read.kind, stun::ALLOCATE | stun::DONE);
        assert_eq!(read.address(stun::RELAYED).unwrap().ip(), IpAddr::V4(SIDES[0]));

        let from = socket.local_addr().unwrap();
        for good in [note, take(&bridge.inner.key, &nonce), vec![0x40, 0, 0, 1, 7]] {
            crate::spoil::spoil(&good, 3000, |bad| {
                bridge.inner.hear(bad, from);
                bridge.deliver(bad);
            });
        }
    }
}
