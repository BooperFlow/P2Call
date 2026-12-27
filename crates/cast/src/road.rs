//! Дорога — одно пробитое соединение с медиасервером, по которому к нему идёт всё сразу.
//!
//! Сервер стоит за закрытым роутером, а мы, бывает, в мобильной сети, которая каждому собеседнику
//! показывает другой порт. Пробиться туда долго, поэтому делаем это один раз. На этом устройстве
//! дорога начинается с обычного порта на `127.0.0.1`: для звонков, писем и стримов это и есть
//! медиасервер. Кто с какого порта пишет, тот на том канале дороги и сидит.

use std::collections::HashMap;
use std::io::Result as IoResult;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use parking_lot::Mutex;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until, timeout_at};

use crate::join::{AGAIN, Refused, welcomed};
use crate::line::mirrored;
use crate::wire::*;

/// Отметка, вид, номер дороги, канал.
const HEAD: usize = 12;
const ROUND: Duration = Duration::from_millis(250);
/// Столько ждём второго мнения о своём порте.
const SECOND: Duration = Duration::from_millis(700);
/// Чаще роутеры не забывают.
const BEAT: Duration = Duration::from_secs(20);
/// Молчит — переспрашиваем, а потом ищем новую дорогу.
const DOUBT: Duration = Duration::from_secs(4);
const LOST: Duration = Duration::from_secs(5);
/// Каналом давно не пользуются.
const STALE: Duration = Duration::from_secs(600);
const BUSY: Duration = Duration::from_secs(40);
const CHANNELS: usize = 512;
const BUFFER: usize = 4 << 20;

/// Сколько портов открыть и сколько перебрать, если чья-то сеть меняет порт для каждого.
const SWARM: usize = 192;
const SPRAY: usize = 3072;
const NEAR: u16 = 512;
const PER_ROUND: usize = 256;

/// Где сервер и какая у него сеть.
#[derive(Debug, Clone, Default)]
pub struct Far {
    pub at: Vec<SocketAddrV4>,
    pub external: Option<SocketAddrV4>,
    pub six: Option<SocketAddrV6>,
    /// Его сеть каждому собеседнику показывает другой порт.
    pub hard: bool,
}

/// Просьба к серверу пойти нам навстречу.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub from: Vec<SocketAddrV4>,
    pub six: Option<SocketAddrV6>,
    pub hard: bool,
}

/// Как пробиваться.
pub struct Crossing {
    /// Серверы STUN.
    pub mirrors: Vec<SocketAddr>,
    pub tell: Box<dyn Fn(Call) + Send + Sync>,
}

/// Чем открывать дорогу.
#[derive(Clone)]
struct Login {
    user: String,
    password: String,
}

struct Way {
    socket: Arc<UdpSocket>,
    at: SocketAddr,
    session: Session,
}

struct Shared {
    alive: AtomicBool,
    session: Mutex<Session>,
    used: Mutex<Option<Instant>>,
    known: Mutex<Vec<SocketAddrV4>>,
}

enum Order {
    Way(Way),
    Doubt,
}

/// Дорога. Исчезнет этот объект — закроется и она.
pub struct Road {
    door: SocketAddrV4,
    login: Login,
    shared: Arc<Shared>,
    orders: mpsc::UnboundedSender<Order>,
}

impl std::fmt::Debug for Road {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Road")
    }
}

impl Road {
    /// Прокладывает дорогу. `lost` позовут, когда она оборвётся: дальше нужен новый [`Road::cross`].
    pub async fn open(
        user: &str,
        password: &str,
        far: &Far,
        crossing: &Crossing,
        patience: Duration,
        lost: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let login = Login { user: user.to_owned(), password: password.to_owned() };
        let shared = Arc::new(Shared {
            alive: AtomicBool::new(false),
            session: Mutex::new(Session::default()),
            used: Mutex::new(None),
            known: Mutex::new(Vec::new()),
        });
        let inside = bind(Ipv4Addr::LOCALHOST.into())?;
        let SocketAddr::V4(door) = inside.local_addr()? else { bail!("нет IPv4") };
        let (orders, inbox) = mpsc::unbounded_channel();
        let road = Self { door, login: login.clone(), shared: shared.clone(), orders };
        road.cross(far, crossing, patience).await?;
        tokio::spawn(Work::new(inside, login, shared, Box::new(lost)).run(inbox));
        Ok(road)
    }

    /// Вход в дорогу на этом устройстве: он не меняется, где бы мы ни были.
    pub fn door(&self) -> SocketAddrV4 {
        self.door
    }

    pub fn alive(&self) -> bool {
        self.shared.alive.load(Ordering::Relaxed)
    }

    /// Идёт ли по ней что-нибудь сейчас.
    pub fn busy(&self) -> bool {
        self.shared.used.lock().is_some_and(|when| when.elapsed() < BUSY)
    }

    /// Под какими адресами сервер видят другие.
    pub fn known(&self) -> Vec<SocketAddrV4> {
        self.shared.known.lock().clone()
    }

    /// Сеть сменилась: дорога, может быть, ещё цела, но полагаться на неё нельзя.
    pub fn doubt(&self) {
        self.shared.alive.store(false, Ordering::Relaxed);
        let _ = self.orders.send(Order::Doubt);
    }

    /// Прокладывает дорогу заново. Всё, что по ней шло, идёт дальше.
    pub async fn cross(&self, far: &Far, crossing: &Crossing, patience: Duration) -> Result<()> {
        let end = Instant::now() + patience;
        let (way, known) = cross(&self.login, &self.shared, far, crossing, end).await?;
        *self.shared.known.lock() = known;
        *self.shared.session.lock() = way.session;
        self.shared.alive.store(true, Ordering::Relaxed);
        self.orders.send(Order::Way(way)).ok().context("дорога закрыта")
    }
}

fn bind(ip: IpAddr) -> Result<UdpSocket> {
    let socket = std::net::UdpSocket::bind((ip, 0))?;
    let place = socket2::SockRef::from(&socket);
    let _ = place.set_recv_buffer_size(BUFFER);
    let _ = place.set_send_buffer_size(BUFFER);
    socket.set_nonblocking(true)?;
    Ok(UdpSocket::from_std(socket)?)
}

/// Наш адрес IPv6, если он есть. Пакетов при этом не отправляется.
fn own_six() -> Option<Ipv6Addr> {
    let probe = std::net::UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).ok()?;
    probe.connect((Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111), 53)).ok()?;
    let SocketAddr::V6(own) = probe.local_addr().ok()? else { return None };
    (own.ip().segments()[0] & 0xE000 == 0x2000).then(|| *own.ip())
}

fn request(login: &Login, cookie: &[u8; 16], nonce: &Nonce, old: &Session) -> Result<Vec<u8>> {
    let user = login.user.as_bytes();
    let length = u8::try_from(user.len()).context("логин слишком длинный")?;
    let body = packet(ROAD, &[cookie, nonce, old, &[length], user]);
    Ok(sign(login.password.as_bytes(), body))
}

/// Номер дороги и адреса сервера, если это верный ответ на нашу просьбу.
fn answered(login: &Login, nonce: &Nonce, data: &[u8]) -> Option<(Session, Vec<SocketAddrV4>)> {
    let body = signed(login.password.as_bytes(), data)?;
    let body = body.strip_prefix(&[MARK, ROADED])?.strip_prefix(nonce)?;
    let (session, rest) = body.split_first_chunk::<8>()?;
    // Домашний адрес впереди: он ближе.
    let known = [rest.get(6..).and_then(address), address(rest)];
    Some((*session, known.into_iter().flatten().collect()))
}

fn refusal(nonce: &Nonce, data: &[u8]) -> Option<u8> {
    data.strip_prefix(&[MARK, REFUSED])?.strip_prefix(nonce)?.first().copied()
}

fn why(code: u8) -> Refused {
    match code {
        2 => Refused::Login,
        3 => Refused::Gone,
        4 => Refused::Full,
        _ => Refused::Limit,
    }
}

// ------------------------------------------------------------------ прокладка

type Heard = (usize, Vec<u8>, SocketAddr);

/// Порты, с которых мы стучимся. Лишние закроются вместе с этим объектом.
struct Crew {
    sockets: Vec<Arc<UdpSocket>>,
    listeners: JoinSet<()>,
    inbox: mpsc::Receiver<Heard>,
    heard: mpsc::Sender<Heard>,
}

impl Crew {
    fn new() -> Self {
        let (heard, inbox) = mpsc::channel(256);
        Self { sockets: Vec::new(), listeners: JoinSet::new(), inbox, heard }
    }

    fn add(&mut self, ip: IpAddr) -> Result<usize> {
        let (socket, index) = (Arc::new(bind(ip)?), self.sockets.len());
        let (own, heard) = (socket.clone(), self.heard.clone());
        self.listeners.spawn(async move {
            let mut buffer = [0; 2048];
            loop {
                match own.recv_from(&mut buffer).await {
                    Ok((size, from)) => {
                        if heard.send((index, buffer[..size].to_vec(), from)).await.is_err() {
                            return;
                        }
                    }
                    // Отказ того, кому писали раньше.
                    Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
                }
            }
        });
        self.sockets.push(socket);
        Ok(index)
    }

    async fn send(&self, index: usize, data: &[u8], to: impl Into<SocketAddr>) {
        let _ = self.sockets[index].send_to(data, to.into()).await;
    }
}

/// Какие порты перебирать: сначала рядом с тем, который уже видели.
struct Ports {
    near: u16,
    step: u16,
    done: usize,
}

impl Iterator for Ports {
    type Item = u16;

    fn next(&mut self) -> Option<u16> {
        while self.done < NEAR.into() {
            self.done += 1;
            let shift = self.step / 2;
            let up = self.step.is_multiple_of(2);
            self.step += 1;
            let port =
                if up { self.near.checked_add(shift) } else { self.near.checked_sub(shift + 1) };
            if let Some(port) = port.filter(|port| *port >= 1024) {
                return Some(port);
            }
        }
        self.done += 1;
        if self.done > SPRAY {
            // Круг пройден: начинаем новый.
            (self.done, self.step) = (0, 0);
        }
        let random = u16::from_be_bytes(p2c_crypto::random().ok()?);
        Some(1024 + random % (u16::MAX - 1024))
    }
}

async fn cross(
    login: &Login,
    shared: &Shared,
    far: &Far,
    crossing: &Crossing,
    end: Instant,
) -> Result<(Way, Vec<SocketAddrV4>)> {
    let mut crew = Crew::new();
    let main = crew.add(Ipv4Addr::UNSPECIFIED.into())?;
    let six = far.six.and_then(|six| {
        let own = own_six()?;
        let index = crew.add(own.into()).ok()?;
        let port = crew.sockets[index].local_addr().ok()?.port();
        Some((six, index, SocketAddrV6::new(own, port, 0, 0)))
    });
    let (nonce, id): (Nonce, _) = (p2c_crypto::random()?, p2c_crypto::random()?);
    let hello = hello(&nonce);
    let ours = |from: &SocketAddr| match from {
        SocketAddr::V4(from) => {
            far.at.contains(from) || far.external.is_some_and(|at| at.ip() == from.ip())
        }
        SocketAddr::V6(from) => {
            far.six.is_some_and(|six| (six.ip(), six.port()) == (from.ip(), from.port()))
        }
    };
    let mut seen: HashMap<IpAddr, SocketAddrV4> = HashMap::new();
    let mut hard = false;
    let (mut first, mut told): (Option<Instant>, Option<Instant>) = (None, None);
    let mut swarm: Vec<usize> = Vec::new();
    let mut swarmed = None::<Instant>;
    let mut ports = far.external.map(|at| Ports { near: at.port(), step: 0, done: 0 });
    let began = Instant::now();
    while Instant::now() < end {
        for at in &far.at {
            crew.send(main, &hello, *at).await;
        }
        if let Some((six, index, _)) = six {
            crew.send(index, &hello, six).await;
        }
        if told.is_none() {
            let head = [0, 1, 0, 0, 0x21, 0x12, 0xA4, 0x42];
            for mirror in crossing.mirrors.iter().filter(|mirror| mirror.is_ipv4()) {
                crew.send(main, &[&head[..], &id].concat(), *mirror).await;
            }
        }
        // Знаем о себе всё, что могли узнать, — зовём сервер.
        let ready = seen.len() > 1
            || first.is_some_and(|when| when.elapsed() >= SECOND)
            || six.is_some() && began.elapsed() >= 2 * SECOND;
        if ready && told.is_none_or(|when| when.elapsed() >= AGAIN) {
            told = Some(Instant::now());
            let mut from: Vec<_> = seen.values().copied().collect();
            from.sort_unstable();
            from.dedup();
            hard = from.len() > 1;
            (crossing.tell)(Call { from, six: six.map(|(_, _, own)| own), hard });
        }
        if let Some(external) = far.external.filter(|_| told.is_some() && hard != far.hard) {
            if far.hard {
                for port in ports.iter_mut().flatten().take(PER_ROUND) {
                    crew.send(main, &hello, SocketAddrV4::new(*external.ip(), port)).await;
                }
            } else if swarmed.is_none_or(|when| when.elapsed() >= Duration::from_secs(1)) {
                swarmed = Some(Instant::now());
                while swarm.len() < SWARM {
                    let Ok(index) = crew.add(Ipv4Addr::UNSPECIFIED.into()) else { break };
                    swarm.push(index);
                }
                for index in &swarm {
                    crew.send(*index, &hello, external).await;
                }
            }
        }
        let round = (Instant::now() + ROUND).min(end);
        while let Ok(Some((index, data, from))) = timeout_at(round, crew.inbox.recv()).await {
            if let Some(own) = mirrored(&data, &id) {
                first.get_or_insert_with(Instant::now);
                seen.insert(from.ip(), own);
                if told.is_none() && seen.len() > 1 {
                    break;
                }
                continue;
            }
            if !ours(&from) {
                continue;
            }
            if data == [MARK, PUNCH] {
                // Сервер достучался первым: теперь и наш ответ пройдёт.
                crew.send(index, &hello, from).await;
            } else if let Some(cookie) = welcomed(&data, &nonce)
                && let Some((session, known)) =
                    present(login, shared, &mut crew, index, from, cookie, end).await?
            {
                let socket = crew.sockets[index].clone();
                tracing::info!(
                    "дорога к медиасерверу: IPv6 {}, строгая сеть у нас {hard}, у него {}",
                    from.is_ipv6(),
                    far.hard
                );
                return Ok((Way { socket, at: from, session }, known));
            }
        }
    }
    bail!("медиасервер не отвечает")
}

/// `None` — с этого адреса отвечать перестали: ищем дальше.
async fn present(
    login: &Login,
    shared: &Shared,
    crew: &mut Crew,
    index: usize,
    at: SocketAddr,
    mut cookie: [u8; 16],
    end: Instant,
) -> Result<Option<(Session, Vec<SocketAddrV4>)>> {
    let end = end.min(Instant::now() + Duration::from_secs(2));
    let old = *shared.session.lock();
    while Instant::now() < end {
        let nonce: Nonce = p2c_crypto::random()?;
        crew.send(index, &request(login, &cookie, &nonce, &old)?, at).await;
        let wait = (Instant::now() + ROUND).min(end);
        while let Ok(Some((heard, data, from))) = timeout_at(wait, crew.inbox.recv()).await {
            if (heard, from) != (index, at) {
                continue;
            }
            if let Some(found) = answered(login, &nonce, &data) {
                return Ok(Some(found));
            }
            match refusal(&nonce, &data) {
                Some(1) => crew.send(index, &hello(&nonce), at).await,
                Some(code) => return Err(why(code).into()),
                None => {}
            }
            if let Some(fresh) = welcomed(&data, &nonce) {
                cookie = fresh;
                break;
            }
        }
    }
    Ok(None)
}

// ------------------------------------------------------------------ движение

struct Work {
    inside: UdpSocket,
    login: Login,
    shared: Arc<Shared>,
    lost: Box<dyn Fn() + Send + Sync>,
    way: Option<Way>,
    /// Кто на этом устройстве ходит по дороге. Остальным от сервера ничего не передаём.
    channels: HashMap<u16, Instant>,
    heard: Instant,
    /// Когда спросили, жива ли дорога. Любой ответ это снимает.
    asked: Option<Instant>,
    /// Представляемся заново по той же дороге.
    greeting: Option<(Nonce, Instant)>,
    told: bool,
}

impl Work {
    fn new(
        inside: UdpSocket,
        login: Login,
        shared: Arc<Shared>,
        lost: Box<dyn Fn() + Send + Sync>,
    ) -> Self {
        let (now, channels) = (Instant::now(), HashMap::new());
        let (way, greeting) = (None, None);
        Self {
            inside,
            login,
            shared,
            lost,
            way,
            channels,
            heard: now,
            asked: None,
            greeting,
            told: false,
        }
    }

    async fn run(mut self, mut orders: mpsc::UnboundedReceiver<Order>) {
        // Впереди оставлено место для шапки: пакет не приходится перекладывать.
        let (mut out, mut back) = ([0; HEAD + 2048], [0; HEAD + 2048]);
        let mut beat = Instant::now() + ROUND;
        loop {
            let socket = self.way.as_ref().map(|way| way.socket.clone());
            tokio::select! {
                order = orders.recv() => match order {
                    None => break,
                    Some(Order::Way(way)) => {
                        self.way = Some(way);
                        self.hears();
                        (self.greeting, self.told) = (None, false);
                    }
                    Some(Order::Doubt) => self.greet().await,
                },
                got = self.inside.recv_from(&mut out[HEAD..]) => self.leave(&mut out, got),
                got = hear(socket.as_deref(), &mut back) => {
                    self.arrive(&back, got).await;
                }
                () = sleep_until(beat) => {
                    beat = Instant::now() + ROUND;
                    self.tend().await;
                }
            }
        }
        if let Some(way) = &self.way {
            let _ = way.socket.try_send_to(&packet(END, &[&way.session]), way.at);
        }
    }

    fn leave(&mut self, out: &mut [u8], got: IoResult<(usize, SocketAddr)>) {
        let (Ok((size, from)), Some(way)) = (got, &self.way) else { return };
        if !from.ip().is_loopback() || size == 0 {
            return;
        }
        let now = Instant::now();
        if self.channels.len() >= CHANNELS && !self.channels.contains_key(&from.port()) {
            return;
        }
        self.channels.insert(from.port(), now);
        *self.shared.used.lock() = Some(now);
        out[..2].copy_from_slice(&[MARK, PASS]);
        out[2..10].copy_from_slice(&way.session);
        out[10..HEAD].copy_from_slice(&from.port().to_be_bytes());
        let _ = way.socket.try_send_to(&out[..HEAD + size], way.at);
    }

    async fn arrive(&mut self, back: &[u8], got: IoResult<(usize, SocketAddr)>) {
        let (Ok((size, from)), Some(way)) = (got, &mut self.way) else {
            // Отказ сети. Не крутимся впустую.
            return tokio::time::sleep(Duration::from_millis(5)).await;
        };
        let data = &back[..size];
        if from != way.at || data.len() < 2 || data[0] != MARK {
            return;
        }
        if let Some(rest) = data.strip_prefix(&[MARK, PASS]) {
            let Some(rest) = rest.strip_prefix(&way.session) else { return };
            let Some((port, body)) = rest.split_first_chunk() else { return };
            let port = u16::from_be_bytes(*port);
            (self.heard, self.asked) = (Instant::now(), None);
            if self.channels.contains_key(&port) {
                let _ = self.inside.try_send_to(body, (Ipv4Addr::LOCALHOST, port).into());
            }
        } else if data[..] == *packet(KEEP, &[&way.session]) {
            self.hears();
        } else if data[..] == *packet(END, &[&way.session]) {
            // Сервер перезапускали или роутер сменил нам порт.
            if self.greeting.is_none() {
                self.greet().await;
            }
        } else if let Some((nonce, _)) = self.greeting {
            if let Some(cookie) = welcomed(data, &nonce) {
                if let Ok(request) = request(&self.login, &cookie, &nonce, &way.session) {
                    let _ = way.socket.send_to(&request, way.at).await;
                }
            } else if let Some((session, known)) = answered(&self.login, &nonce, data) {
                way.session = session;
                *self.shared.session.lock() = session;
                *self.shared.known.lock() = known;
                self.shared.alive.store(true, Ordering::Relaxed);
                (self.greeting, self.told) = (None, false);
                self.hears();
            }
        }
    }

    async fn greet(&mut self) {
        let Some(way) = &self.way else { return };
        let nonce = match self.greeting {
            Some((nonce, _)) => nonce,
            None => match p2c_crypto::random() {
                Ok(nonce) => nonce,
                Err(_) => return,
            },
        };
        self.greeting = Some((nonce, Instant::now()));
        self.asked.get_or_insert_with(Instant::now);
        let _ = way.socket.send_to(&hello(&nonce), way.at).await;
    }

    async fn tend(&mut self) {
        let now = Instant::now();
        let Some(way) = &self.way else { return };
        let Some(asked) = self.asked else {
            let quiet = now - self.heard;
            if quiet >= BEAT
                || quiet >= DOUBT && self.shared.used.lock().is_some_and(|at| at > self.heard)
            {
                self.asked = Some(now);
                let _ = way.socket.send_to(&packet(KEEP, &[&way.session]), way.at).await;
                self.channels.retain(|_, used| now - *used < STALE);
            }
            return;
        };
        if now - asked >= LOST && !self.told {
            self.told = true;
            self.shared.alive.store(false, Ordering::Relaxed);
            tracing::info!("дорога к медиасерверу оборвалась");
            (self.lost)();
        }
        // Старая дорога может и ожить, но часто об этом не спрашиваем.
        let pause = if self.told { AGAIN } else { 2 * ROUND };
        if self.greeting.map_or(now - asked >= 4 * ROUND, |(_, when)| now - when >= pause) {
            self.greet().await;
        }
    }

    fn hears(&mut self) {
        (self.heard, self.asked) = (Instant::now(), None);
    }
}

async fn hear(socket: Option<&UdpSocket>, buffer: &mut [u8]) -> IoResult<(usize, SocketAddr)> {
    match socket {
        Some(socket) => socket.recv_from(buffer).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_begins_near_the_known_port() {
        let ports = |near| Ports { near, step: 0, done: 0 };
        let first: Vec<u16> = ports(3478).take(5).collect();
        assert_eq!(first, [3478, 3477, 3479, 3476, 3480]);
        // У края перебор не выходит за пределы и не останавливается.
        for near in [1024, u16::MAX] {
            let found: Vec<u16> = ports(near).take(3 * SPRAY).collect();
            assert_eq!(found.len(), 3 * SPRAY);
            assert!(found.iter().all(|port| *port >= 1024));
        }
    }
}
