//! Адреса, по которым до нас можно достучаться.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, UdpSocket};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::time::{Instant, timeout_at};

use crate::relay::{Relay, RelayServer};
use crate::stun::{self, Reader, Writer};
use crate::wire::Wire;

/// Сколько ждать ответа STUN: свои адреса уже известны, а без внешнего часто можно обойтись.
const STUN: Duration = Duration::from_millis(900);
const REPEAT: Duration = Duration::from_millis(250);
const TRIES: u32 = 4;
/// Сколько после первого ответа ждать второго: по двум видно, меняет ли сеть порт.
const SECOND: Duration = Duration::from_millis(300);

/// Как открывать двери.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// Серверы STUN: по их ответам узнаём свой внешний адрес.
    pub stun: Vec<SocketAddr>,
    /// Свой медиасервер на случай, когда напрямую не выйдет.
    pub relay: Option<RelayServer>,
    /// Ходить только через него: собеседник тогда не увидит нашего адреса.
    pub only_relay: bool,
    /// Пропуск к нему для собеседника.
    pub guest: Option<GuestPass>,
}

/// Временный пропуск на наш медиасервер. Без него собеседник из строгой сети не дошёл бы до сервера,
/// который стоит за закрытым роутером. Передаётся только внутри запечатанного приглашения.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestPass {
    pub user: String,
    pub password: String,
    pub at: SocketAddrV4,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub six: Option<SocketAddrV6>,
    /// Сеть сервера меняет порт для каждого нового адреса.
    #[serde(default)]
    pub hard: bool,
}

impl std::fmt::Debug for GuestPass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GuestPass")
    }
}

/// Что сказать собеседнику, чтобы он до нас достучался.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Way {
    pub to: Vec<SocketAddr>,
    /// Сеть меняет порт для каждого нового адреса. Версии до 0.6 об этом не говорят и сами
    /// подбирать порт не умеют.
    #[serde(default)]
    pub hard: Option<bool>,
    /// Какие из адресов `to` — у посредника: они на крайний случай.
    #[serde(default)]
    pub relays: Vec<SocketAddr>,
    /// Как зайти на наш медиасервер, если прямой дороги нет. Понимают с 0.17.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest: Option<GuestPass>,
}

impl From<Vec<SocketAddr>> for Way {
    fn from(to: Vec<SocketAddr>) -> Self {
        Self { to, ..Self::default() }
    }
}

/// Открытые сокеты и адреса, под которыми их видно снаружи.
#[derive(Debug)]
pub struct Doors {
    pub(crate) wires: Vec<Wire>,
    pub(crate) relay: Option<Relay>,
    pub(crate) hard: bool,
    pub(crate) direct: bool,
    guest: Option<GuestPass>,
    pub addresses: Vec<SocketAddr>,
}

impl Doors {
    pub async fn open(plan: &Plan) -> Result<Self> {
        let mut wires: Vec<Wire> = Vec::new();
        // Windows изредка отказывает на миг, а без IPv4 соединиться чаще всего нельзя.
        for attempt in 0..TRIES {
            match Wire::new(true) {
                Ok(wire) => {
                    wires.push(wire);
                    break;
                }
                Err(error) => tracing::info!("сокет не открылся: {error}"),
            }
            tokio::time::sleep(Duration::from_millis(30 << attempt)).await;
        }
        // IPv6 есть не везде, и это не беда.
        wires.extend(Wire::new(false).ok());
        if wires.is_empty() {
            bail!("система не дала открыть сокет");
        }
        let direct = !plan.only_relay;
        let guest = plan.guest.clone();
        let mut doors =
            Self { wires, relay: None, hard: false, direct, guest, addresses: Vec::new() };
        let relay = async {
            let server = plan.relay.as_ref()?;
            Relay::open(server).await.inspect_err(|error| tracing::info!("{error:#}")).ok()
        };
        if !direct {
            doors.relay = relay.await;
            let relay = doors.relay.as_ref().context("медиасервер недоступен")?;
            doors.addresses.push(relay.address);
            return Ok(doors);
        }
        let own = |wire: &Wire| {
            let port = wire.local().ok()?.port();
            Some(SocketAddr::new(own_address(wire.is_v4())?, port))
        };
        let near: Vec<SocketAddr> = doors.wires.iter().filter_map(own).collect();
        let outside = seen_outside(&doors.wires, &plan.stun);
        let (relay, outside) = tokio::join!(relay, outside);
        for address in near {
            doors.add(address);
        }
        doors.hard = outside.iter().filter(|address| address.is_ipv4()).count() > 1;
        for address in outside {
            doors.add(address);
        }
        if let Some(relay) = &relay {
            doors.add(relay.address);
        }
        doors.relay = relay;
        Ok(doors)
    }

    pub fn way(&self) -> Way {
        Way {
            to: self.addresses.clone(),
            hard: Some(self.hard),
            relays: self.relay.iter().map(|relay| relay.address).collect(),
            guest: self.pass().cloned(),
        }
    }

    /// Видит ли собеседник наш адрес.
    pub fn is_direct(&self) -> bool {
        self.direct
    }

    pub fn has_relay(&self) -> bool {
        self.relay.is_some()
    }

    /// Пропуск имеет смысл, только если мы сами ждём на сервере.
    pub(crate) fn pass(&self) -> Option<&GuestPass> {
        self.guest.as_ref().filter(|_| self.relay.is_some())
    }

    fn add(&mut self, address: SocketAddr) {
        if !self.addresses.contains(&address) {
            self.addresses.push(address);
        }
    }
}

async fn seen_outside(wires: &[Wire], servers: &[SocketAddr]) -> Vec<SocketAddr> {
    let ask = async |wire: Option<&Wire>| match wire {
        Some(wire) => outside(wire, servers).await,
        None => Vec::new(),
    };
    let (mut one, two) = tokio::join!(ask(wires.first()), ask(wires.get(1)));
    one.extend(two);
    one
}

/// Наши адреса в своей сети: по ним видно, что компьютер перешёл в другую. Пакетов не отправляет.
/// У IPv6 смотрим на сеть: вторую половину система время от времени меняет сама.
pub fn home() -> (Option<IpAddr>, Option<[u16; 4]>) {
    let v4 = own_address(true).filter(|address| !address.is_loopback());
    let v6 = own_address(false).and_then(|address| match address {
        IpAddr::V6(ip) => ip.segments().first_chunk().copied(),
        IpAddr::V4(_) => None,
    });
    (v4, v6)
}

/// Под каким адресом мы видим сами себя: на нём отвечают программы этого же устройства.
///
/// Он лучше, чем `127.0.0.1`: движок звонков пишет с адреса сети, а с него на `127.0.0.1` попасть
/// можно не везде.
pub fn here() -> Option<Ipv4Addr> {
    own_address(true).and_then(|address| match address {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(_) => None,
    })
}

/// С какого адреса система пошла бы в интернет. Пакетов при этом не отправляется.
pub(crate) fn own_address(v4: bool) -> Option<IpAddr> {
    let (any, far): (IpAddr, IpAddr) = if v4 {
        (Ipv4Addr::UNSPECIFIED.into(), Ipv4Addr::new(8, 8, 8, 8).into())
    } else {
        let far = Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888);
        (Ipv6Addr::UNSPECIFIED.into(), far.into())
    };
    let look = |_| {
        let probe = UdpSocket::bind((any, 0)).ok()?;
        let found = match probe.connect((far, 53)) {
            Ok(()) => probe.local_addr().ok()?.ip(),
            // Сети нет: остаются программы на этом же компьютере.
            Err(_) if v4 => Ipv4Addr::LOCALHOST.into(),
            Err(_) => return None,
        };
        (!found.is_unspecified()).then_some(found)
    };
    (0..TRIES).find_map(look)
}

/// Под какими адресами сокет видят серверы. Больше одного — значит, для каждого нового
/// собеседника порт будет другим.
async fn outside(wire: &Wire, servers: &[SocketAddr]) -> Vec<SocketAddr> {
    let mut left: Vec<SocketAddr> = Vec::new();
    for server in servers.iter().filter(|server| server.is_ipv4() == wire.is_v4()) {
        // Два имени одного сервера о сети ничего не скажут.
        if left.len() < 3 && !left.iter().any(|known| known.ip() == server.ip()) {
            left.push(*server);
        }
    }
    let (mut seen, mut answered) = (Vec::new(), 0);
    let Ok(id) = p2c_crypto::random::<12>() else { return seen };
    let request = Writer::new(stun::BINDING | stun::REQUEST, &id).done();
    let mut end = Instant::now() + STUN;
    let mut answer = [0; 512];
    while !left.is_empty() && answered < 2 && Instant::now() < end {
        for server in &left {
            let _ = wire.send_to(&request, *server).await;
        }
        let again = (Instant::now() + REPEAT).min(end);
        while !left.is_empty()
            && answered < 2
            && let Ok(got) = timeout_at(again, wire.recv_from(&mut answer)).await
        {
            // В Windows ошибка здесь означает лишь, что один из серверов недоступен.
            let Ok((length, from)) = got else { continue };
            let read = Reader::new(&answer[..length]).filter(|read| {
                read.kind == stun::BINDING | stun::DONE && read.id == id && left.contains(&from)
            });
            if let Some(address) = read.and_then(|read| read.address(stun::MAPPED)) {
                left.retain(|server| *server != from);
                answered += 1;
                end = end.min(Instant::now() + SECOND);
                if !seen.contains(&address) {
                    seen.push(address);
                }
            }
        }
    }
    seen
}
