//! Посредник TURN: свой медиасервер, через который идёт то, что не прошло напрямую.
//!
//! Он видит только адреса и зашифрованные пакеты.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::time::{Instant, timeout_at};

use crate::stun::{self, Id, Reader, Writer};
use crate::wire::Wire;

const PATIENCE: Duration = Duration::from_millis(2500);
const REPEAT: Duration = Duration::from_millis(400);
/// Разрешение живёт пять минут, а место на сервере — десять.
const PERMIT: Duration = Duration::from_secs(200);
const LEASE: Duration = Duration::from_secs(240);
const LIFETIME: u32 = 600;
/// Скольким адресам можно писать нам через посредника.
const PERMITS: usize = 24;

/// Где посредник и чем ему представиться.
#[derive(Clone, PartialEq, Eq)]
pub struct RelayServer {
    pub address: SocketAddr,
    pub user: String,
    pub password: String,
}

impl std::fmt::Debug for RelayServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RelayServer")
    }
}

/// Место на посреднике: всё, что придёт на [`Relay::address`], он перешлёт нам.
#[derive(Debug)]
pub struct Relay {
    wire: Wire,
    server: RelayServer,
    pub address: SocketAddr,
    pass: Pass,
    /// Кому разрешено писать и когда это пора сказать снова.
    permits: BTreeMap<IpAddr, Instant>,
    /// Какой просьбе о разрешении каким будет ответ.
    asked: BTreeMap<Id, IpAddr>,
    refresh: Instant,
}

/// Пропуск: подпись считается с тем, что прислал сервер.
struct Pass {
    key: [u8; 16],
    realm: Vec<u8>,
    nonce: Vec<u8>,
}

impl std::fmt::Debug for Pass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pass")
    }
}

impl Pass {
    fn new(server: &RelayServer, answer: &Reader) -> Result<Self> {
        let realm = answer.get(stun::REALM).context("посредник не назвал себя")?.to_vec();
        let nonce = answer.get(stun::NONCE).context("посредник не дал метку")?.to_vec();
        let name = std::str::from_utf8(&realm)?;
        Ok(Self { key: stun::key(&server.user, name, &server.password), realm, nonce })
    }

    fn sign(&self, server: &RelayServer, request: Writer) -> Vec<u8> {
        request
            .add(stun::USERNAME, server.user.as_bytes())
            .add(stun::REALM, &self.realm)
            .add(stun::NONCE, &self.nonce)
            .signed(&self.key)
    }
}

impl Relay {
    pub async fn open(server: &RelayServer) -> Result<Self> {
        let wire = Wire::new(server.address.is_ipv4())?;
        let end = Instant::now() + PATIENCE;
        let ask = |id: &Id| {
            let request = Writer::new(stun::ALLOCATE | stun::REQUEST, id);
            // Семнадцать — номер UDP.
            request.add(stun::TRANSPORT, &[17, 0, 0, 0])
        };
        let mut pass: Option<Pass> = None;
        // Сначала сервер говорит, чем подписывать, потом впускает. Метка может успеть устареть.
        for _ in 0..4 {
            let id = p2c_crypto::random::<12>()?;
            let request = match &pass {
                Some(pass) => pass.sign(server, ask(&id)),
                None => ask(&id).done(),
            };
            let answer = exchange(&wire, server.address, &request, &id, end).await?;
            let read = Reader::new(&answer).context("посредник ответил непонятно")?;
            if read.class() == stun::DONE {
                let pass = pass.context("посредник впускает кого угодно")?;
                if !read.signed(&pass.key) {
                    bail!("ответ посредника подделан");
                }
                let address = read.address(stun::RELAYED).context("посредник не дал адреса")?;
                return Ok(Self {
                    wire,
                    server: server.clone(),
                    address,
                    pass,
                    permits: BTreeMap::new(),
                    asked: BTreeMap::new(),
                    refresh: Instant::now() + LEASE,
                });
            }
            match (read.error(), &pass) {
                (Some(401), None) | (Some(438), _) => pass = Some(Pass::new(server, &read)?),
                (Some(401), Some(_)) => bail!("медиасервер не принял логин или пароль"),
                (Some(486 | 508), _) => bail!("на медиасервере не осталось места"),
                (code, _) => bail!("медиасервер отказал: {}", code.unwrap_or_default()),
            }
        }
        bail!("посредник не отвечает")
    }

    /// Разрешает этому адресу писать нам.
    pub fn permit(&mut self, ip: IpAddr) {
        if ip.is_ipv4() == self.address.is_ipv4()
            && self.permits.len() < PERMITS
            && !self.permits.contains_key(&ip)
        {
            self.permits.insert(ip, Instant::now());
        }
    }

    pub async fn send(&self, data: &[u8], to: SocketAddr) -> Result<()> {
        if !self.permits.contains_key(&to.ip()) {
            return Ok(());
        }
        let note = Writer::new(stun::SEND | stun::NOTE, &p2c_crypto::random()?);
        let note = note.address(stun::PEER, to).add(stun::BODY, data).done();
        let _ = self.wire.send_to(&note, self.server.address).await;
        Ok(())
    }

    /// Просит о том, что пора продлить.
    pub async fn beat(&mut self, now: Instant) -> Result<()> {
        let mut requests = Vec::new();
        for (ip, when) in &mut self.permits {
            if now < *when {
                continue;
            }
            // Пока не подтвердят, повторяем.
            *when = now + REPEAT;
            let id = p2c_crypto::random::<12>()?;
            self.asked.insert(id, *ip);
            let request = Writer::new(stun::PERMIT | stun::REQUEST, &id);
            let request = request.address(stun::PEER, SocketAddr::new(*ip, 0));
            requests.push(self.pass.sign(&self.server, request));
        }
        if now >= self.refresh {
            self.refresh = now + REPEAT;
            requests.push(self.renew(LIFETIME)?);
        }
        while self.asked.len() > 4 * PERMITS {
            self.asked.pop_first();
        }
        for request in requests {
            let _ = self.wire.send_to(&request, self.server.address).await;
        }
        Ok(())
    }

    fn renew(&self, lifetime: u32) -> Result<Vec<u8>> {
        let request = Writer::new(stun::REFRESH | stun::REQUEST, &p2c_crypto::random()?);
        let request = request.add(stun::LIFETIME, &lifetime.to_be_bytes());
        Ok(self.pass.sign(&self.server, request))
    }

    /// Ждёт пакета от собеседника. Служебные ответы сервера разбирает сам.
    pub async fn recv(&mut self, buffer: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
        loop {
            let (length, from) = self.wire.recv_from(buffer).await?;
            if from != self.server.address {
                continue;
            }
            let Some(read) = Reader::new(&buffer[..length]) else { continue };
            if read.kind == stun::DATA | stun::NOTE {
                // Подписи на таких пакетах не бывает: подлинность проверит сам канал.
                if let (Some(peer), Some(place)) =
                    (read.address(stun::PEER), read.place(stun::BODY))
                {
                    let size = place.len();
                    buffer.copy_within(place, 0);
                    return Ok((size, peer));
                }
                continue;
            }
            self.on_answer(&buffer[..length]);
        }
    }

    fn on_answer(&mut self, answer: &[u8]) {
        let Some(read) = Reader::new(answer) else { return };
        if read.class() == stun::FAIL {
            // Метка устарела: берём новую, просьбы повторятся сами.
            if read.error() == Some(438)
                && let Ok(pass) = Pass::new(&self.server, &read)
                && pass.realm == self.pass.realm
            {
                self.pass = pass;
            }
            return;
        }
        if !read.signed(&self.pass.key) {
            return;
        }
        match read.method() {
            stun::PERMIT => {
                if let Some(ip) = self.asked.remove(&read.id) {
                    self.permits.insert(ip, Instant::now() + PERMIT);
                }
            }
            stun::REFRESH => self.refresh = Instant::now() + LEASE,
            _ => {}
        }
    }

    /// Возвращает место серверу, не дожидаясь, пока оно устареет.
    pub fn leave(&self) {
        if let Ok(request) = self.renew(0) {
            let _ = self.wire.try_send_to(&request, self.server.address);
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.leave();
    }
}

/// Спрашивает и повторяет, пока не ответят.
pub(crate) async fn exchange(
    wire: &Wire,
    to: SocketAddr,
    request: &[u8],
    id: &Id,
    end: Instant,
) -> Result<Vec<u8>> {
    let mut buffer = [0; 2048];
    while Instant::now() < end {
        let _ = wire.send_to(request, to).await;
        let again = (Instant::now() + REPEAT).min(end);
        while let Ok(got) = timeout_at(again, wire.recv_from(&mut buffer)).await {
            let Ok((length, from)) = got else { continue };
            let answer = &buffer[..length];
            if from == to && Reader::new(answer).is_some_and(|read| read.id == *id) {
                return Ok(answer.to_vec());
            }
        }
    }
    bail!("медиасервер не отвечает")
}
