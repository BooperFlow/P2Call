//! Соединение с одним устройством: стучится, пока не услышат, и доставляет сообщения целиком.

use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Result, bail};
use p2c_crypto::Tunnel;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, interval};

use crate::bulk::{Fetch, FileId, PIECE, Portion, Request, Wish};
use crate::doors::{Doors, Way};
use crate::relay::Relay;
use crate::swarm::Swarm;

/// Сколько искать дорогу друг к другу.
const KNOCKING: Duration = Duration::from_secs(12);
/// То же, если порт приходится подбирать.
const GUESSING: Duration = Duration::from_secs(26);
/// То же, если один из нас идёт на медиасервер другого по пропуску.
const VISITING: Duration = Duration::from_secs(32);
/// Сначала пробуем по-простому.
const PLAIN: Duration = Duration::from_millis(900);
/// Сколько портов перебираем за один раз и как далеко от увиденных ищем в первую очередь.
const GUESSES: usize = 16;
const NEARBY: u16 = 64;
/// Сколько повторять собеседнику, на каком из проходов остановились.
const SETTLING: Duration = Duration::from_secs(3);
const TICK: Duration = Duration::from_millis(150);
/// Роутер забывает о соединении, если по нему долго ничего не идёт.
const KEEP: Duration = Duration::from_secs(12);
const SILENT: Duration = Duration::from_secs(20);
/// Сколько ждать ответа, если есть повод думать, что у кого-то из двоих сменился адрес.
const DOUBT: Duration = Duration::from_secs(4);
/// Пакет, пришедший сразу после вопроса, мог выйти ещё до обрыва: успокаивает только более поздний.
const STALE: Duration = Duration::from_millis(500);
/// Если сообщение в пути, а от собеседника столько ничего не слышно, дороги больше нет.
const DEAF: Duration = Duration::from_secs(8);
/// Звонок ещё идёт, если его пакеты были так недавно.
const LIVELY: Duration = Duration::from_secs(2);
/// На телефоне соединение без дела бережёт не время, а батарею.
const IDLE: Duration = Duration::from_secs(if cfg!(target_os = "android") { 300 } else { 3600 });
/// Первый повтор; каждый следующий — вдвое позже.
const REPEAT: Duration = Duration::from_millis(350);
const LAST_REPEAT: Duration = Duration::from_millis(1200);
/// Столько помещается в пакет в любой сети.
const PART: usize = 1000;
const MAX_PARTS: usize = 64;
/// Сколько сообщений бывает в пути одновременно.
const FLYING: usize = 8;
const MAX_ADDRESSES: usize = 12;

const PING: u8 = 0;
const PONG: u8 = 1;
const DATA: u8 = 2;
const GOT: u8 = 3;
const BYE: u8 = 4;
/// Какие части сообщения уже дошли.
const HAVE: u8 = 5;
/// Просьба о кусках файла, сам кусок и ответ, что файла нет.
const WISH: u8 = 6;
const BIT: u8 = 7;
const NONE: u8 = 8;
/// Пакет звонка: как дошёл, так дошёл.
const FRAME: u8 = 9;
/// Сколько файлов получаем сразу.
const FETCHES: usize = 4;

#[derive(Debug)]
pub enum Event {
    /// Дорога найдена.
    Up,
    /// Пришло сообщение. Отправитель будет повторять его, пока не получит [`Receipt::confirm`].
    Message(Vec<u8>, Receipt),
    /// Сообщение с этой меткой собеседник получил и сохранил.
    Delivered(u64),
    /// Пакет звонка: см. [`Carrier`].
    Frame(Vec<u8>),
    /// Собеседник просит куски файла: отвечают через [`Giver`].
    Wish(Wish),
    /// Соединения больше нет; `reached` — было ли оно вообще.
    Down { reached: bool },
}

/// Расписка в получении: её отдают, когда сообщение уже сохранено.
#[derive(Debug)]
pub struct Receipt {
    number: u32,
    orders: mpsc::UnboundedSender<Order>,
}

impl Receipt {
    pub fn confirm(self) {
        let _ = self.orders.send(Order::Confirm(self.number));
    }
}

#[derive(Debug)]
enum Order {
    Send(u64, Vec<u8>),
    Confirm(u32),
    Fetch(Request),
    Give(u32, u64, Vec<u8>),
    Refuse(u32),
    Carry(Vec<u8>),
    Check,
    Detour(Box<(Relay, Stay)>),
    Close,
}

/// Дорога к чужому медиасерверу: пока она у нас, она не закроется.
struct Stay(#[expect(dead_code, reason = "нужна только целой")] Box<dyn Send>);

impl std::fmt::Debug for Stay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Stay")
    }
}

/// Откуда пакет пришёл или через что уйдёт.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Via {
    Own,
    Swarm(usize),
    Relay,
}

/// Закрывается, когда его отпускают.
pub struct Link(mpsc::UnboundedSender<Order>, Arc<AtomicBool>);

impl Link {
    /// Начинает искать дорогу к `addresses`. О происходящем рассказывает `tell`; последним
    /// всегда приходит [`Event::Down`].
    pub fn start(
        doors: Doors,
        tunnel: Tunnel,
        way: impl Into<Way>,
        tell: impl Fn(Event) + Send + 'static,
    ) -> Self {
        let (orders, inbox) = mpsc::unbounded_channel();
        let Way { to, hard, relays, guest } = way.into();
        let addresses = to.into_iter().filter(reachable).take(MAX_ADDRESSES).collect::<Vec<_>>();
        let weak = orders.downgrade();
        let ready = Arc::new(AtomicBool::new(false));
        let up = ready.clone();
        tokio::spawn(async move {
            let now = Instant::now();
            // Подбирать порт есть смысл, только если меняется он у одного: двое не встретятся.
            let guess = hard.is_some_and(|hard| hard != doors.hard) && doors.direct;
            let visiting = guest.is_some() || doors.pass().is_some();
            let mut work = Work {
                patience: match guess {
                    _ if visiting => VISITING,
                    true => GUESSING,
                    false => KNOCKING,
                },
                ready,
                stay: None,
                guess: guess.then(|| Guess::new(&addresses, &relays)),
                swarm: None,
                doors,
                tunnel,
                addresses,
                relays,
                path: None,
                settled: None,
                carried: None,
                doubt: None,
                up: false,
                started: now,
                heard: now,
                said: now,
                busy: now,
                next: 0,
                queue: VecDeque::new(),
                flying: BTreeMap::new(),
                coming: BTreeMap::new(),
                read: BTreeMap::new(),
                fetches: BTreeMap::new(),
                wanted: VecDeque::new(),
                orders: weak,
                tell: Box::new(tell),
            };
            if let Err(reason) = work.run(inbox).await {
                tracing::debug!("прямое соединение: {reason:#}");
            }
            (work.tell)(Event::Down { reached: work.up });
        });
        Self(orders, up)
    }

    /// Ставит сообщение в очередь. Метка вернётся в [`Event::Delivered`].
    pub fn send(&self, tag: u64, data: Vec<u8>) -> Result<()> {
        if data.is_empty() || data.len() > PART * MAX_PARTS {
            bail!("сообщение слишком длинное");
        }
        let _ = self.0.send(Order::Send(tag, data));
        Ok(())
    }

    /// Просит у собеседника файл, начиная с куска `from`. Куски придут в `sink` по порядку; если он
    /// закрылся раньше последнего, соединение прервалось, и продолжить можно с того же места.
    pub fn fetch(&self, file: FileId, size: u64, from: u64, sink: mpsc::Sender<Portion>) {
        let _ = self.0.send(Order::Fetch(Request { file, size, from, sink }));
    }

    /// Проверяет, цела ли дорога: если собеседник не отзовётся за несколько секунд, соединение
    /// закроется, и можно будет обменяться новыми адресами.
    pub fn check(&self) {
        let _ = self.0.send(Order::Check);
    }

    /// То, чем открывают обход через медиасервер собеседника.
    pub fn detour(&self) -> Detour {
        Detour(self.0.downgrade(), self.1.clone())
    }

    /// То, чем отправляют пакеты звонка.
    pub fn carrier(&self) -> Carrier {
        Carrier(self.0.downgrade())
    }

    /// То, чем отвечают на просьбы: его можно отдать другому потоку, пока он читает диск.
    pub fn giver(&self) -> Giver {
        Giver(self.0.downgrade())
    }
}

/// Обход через медиасервер; соединение собой не удерживает.
pub struct Detour(mpsc::WeakUnboundedSender<Order>, Arc<AtomicBool>);

impl Detour {
    /// Нужен ли он: соединение ещё ищет дорогу.
    pub fn is_wanted(&self) -> bool {
        self.0.upgrade().is_some() && !self.1.load(Ordering::Relaxed)
    }

    /// Даёт соединению место на сервере. `stay` живёт столько же, сколько само соединение.
    pub fn open(&self, relay: Relay, stay: impl Send + 'static) {
        if let Some(orders) = self.0.upgrade() {
            let _ = orders.send(Order::Detour(Box::new((relay, Stay(Box::new(stay))))));
        }
    }
}

/// Отправляет пакеты звонка: без повторов и расписок. Соединение собой не удерживает.
#[derive(Clone)]
pub struct Carrier(mpsc::WeakUnboundedSender<Order>);

impl Carrier {
    pub fn carry(&self, frame: Vec<u8>) {
        if let Some(orders) = self.0.upgrade() {
            let _ = orders.send(Order::Carry(frame));
        }
    }
}

/// Отвечает на просьбы о файлах; соединение собой не удерживает.
#[derive(Clone)]
pub struct Giver(mpsc::WeakUnboundedSender<Order>);

impl Giver {
    pub fn give(&self, wish: &Wish, index: u64, data: Vec<u8>) {
        if let Some(orders) = self.0.upgrade()
            && data.len() <= PIECE
        {
            let _ = orders.send(Order::Give(wish.token, index, data));
        }
    }

    /// Такого файла больше нет, или он не для этого собеседника.
    pub fn refuse(&self, wish: &Wish) {
        if let Some(orders) = self.0.upgrade() {
            let _ = orders.send(Order::Refuse(wish.token));
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.0.send(Order::Close);
    }
}

/// Стучаться по присланным адресам можно не куда угодно.
fn reachable(address: &SocketAddr) -> bool {
    let odd = match address.ip() {
        IpAddr::V4(ip) => ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast(),
        IpAddr::V6(ip) => ip.is_unspecified() || ip.is_multicast(),
    };
    !odd && address.port() >= 1024
}

/// Адрес в интернете, а не в чьей-то домашней сети.
fn is_far(address: &SocketAddr) -> bool {
    matches!(address.ip(), IpAddr::V4(ip) if !ip.is_private() && !ip.is_loopback()
        && !ip.is_link_local())
}

/// Подбор порта: собеседник или мы — в сети, которая меняет его для каждого адреса.
struct Guess {
    /// Внешние адреса собеседника.
    places: Vec<SocketAddr>,
    step: u16,
}

impl Guess {
    fn new(addresses: &[SocketAddr], relays: &[SocketAddr]) -> Self {
        let far = addresses.iter().filter(|a| is_far(a) && !relays.contains(a));
        Self { places: far.take(2).copied().collect(), step: 0 }
    }

    /// Следующие порты: сначала рядом с увиденными — многие сети раздают их подряд.
    fn next(&mut self) -> Result<Vec<SocketAddr>> {
        let mut ports = Vec::new();
        for index in 0..GUESSES {
            let Some(place) = self.places.get(index % self.places.len().max(1)) else { break };
            let port = if self.step < NEARBY * 4 {
                let away = self.step / 4 + 1;
                let up = (self.step / 2).is_multiple_of(2);
                self.step += 1;
                if up { place.port().checked_add(away) } else { place.port().checked_sub(away) }
            } else {
                Some(u16::from_le_bytes(p2c_crypto::random()?))
            };
            if let Some(port) = port.filter(|port| *port >= 1024) {
                ports.push(SocketAddr::new(place.ip(), port));
            }
        }
        Ok(ports)
    }
}

struct Flying {
    tag: u64,
    data: Vec<u8>,
    /// Части, которые уже у собеседника: по биту на каждую.
    have: u64,
    since: Instant,
    repeat: Instant,
    pause: Duration,
}

struct Work {
    doors: Doors,
    tunnel: Tunnel,
    addresses: Vec<SocketAddr>,
    /// Какие из них — у посредника собеседника.
    relays: Vec<SocketAddr>,
    guess: Option<Guess>,
    /// Сколько искать дорогу.
    patience: Duration,
    /// Нашлась ли она: это видно и снаружи.
    ready: Arc<AtomicBool>,
    /// Держит дорогу к чужому медиасерверу.
    stay: Option<Stay>,
    swarm: Option<Swarm>,
    /// Адрес, с которого нам ответили, и через что ему писать.
    path: Option<(Via, SocketAddr)>,
    /// Когда закрыли остальные проходы роя.
    settled: Option<Instant>,
    /// Когда в последний раз шёл пакет звонка.
    carried: Option<Instant>,
    /// С каких пор сомневаемся, что дорога цела.
    doubt: Option<Instant>,
    up: bool,
    started: Instant,
    heard: Instant,
    said: Instant,
    /// Когда в последний раз шло сообщение.
    busy: Instant,
    next: u32,
    queue: VecDeque<(u64, Vec<u8>)>,
    flying: BTreeMap<u32, Flying>,
    /// Сообщения, которые приходят по частям.
    coming: BTreeMap<u32, Vec<Option<Vec<u8>>>>,
    /// Собранные сообщения: `true` — расписка уже отдана.
    read: BTreeMap<u32, bool>,
    /// Файлы, которые сейчас получаем, и те, что ждут очереди.
    fetches: BTreeMap<u32, Fetch>,
    wanted: VecDeque<Request>,
    orders: mpsc::WeakUnboundedSender<Order>,
    tell: Box<dyn Fn(Event) + Send>,
}

impl Work {
    async fn run(&mut self, mut inbox: mpsc::UnboundedReceiver<Order>) -> Result<()> {
        let mut tick = interval(TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut buffers = [[0; 2048]; 3];
        if let Some(relay) = &mut self.doors.relay {
            for address in &self.addresses {
                relay.permit(address.ip());
            }
            // Гость встанет на том же сервере рядом с нами.
            relay.permit(relay.address.ip());
        }
        loop {
            let [one, two, three] = &mut buffers;
            tokio::select! {
                order = inbox.recv() => match order {
                    Some(Order::Send(tag, data)) => {
                        self.busy = Instant::now();
                        self.queue.push_back((tag, data));
                        self.launch().await?;
                    }
                    Some(Order::Confirm(number)) => {
                        self.read.insert(number, true);
                        self.say(&packet(GOT, number, &[])).await?;
                    }
                    Some(Order::Fetch(request)) => {
                        self.wanted.push_back(request);
                        self.fetch().await?;
                    }
                    Some(Order::Give(token, index, data)) => {
                        let head = [&index.to_le_bytes(), data.as_slice()].concat();
                        self.say(&packet(BIT, token, &head)).await?;
                    }
                    Some(Order::Refuse(token)) => self.say(&packet(NONE, token, &[])).await?,
                    Some(Order::Carry(frame)) => {
                        self.carried = Some(Instant::now());
                        self.say(&[&[FRAME], frame.as_slice()].concat()).await?;
                    }
                    Some(Order::Check) => {
                        if self.up && self.doubt.is_none() {
                            self.doubt = Some(Instant::now());
                            self.say(&[PING]).await?;
                        }
                    }
                    Some(Order::Detour(detour)) => {
                        let (mut relay, stay) = *detour;
                        if !self.up {
                            for address in &self.addresses {
                                relay.permit(address.ip());
                            }
                            (self.doors.relay, self.stay) = (Some(relay), Some(stay));
                        }
                    }
                    Some(Order::Close) | None => {
                        self.part().await;
                        return Ok(());
                    }
                },
                got = self.doors.wires[0].recv_from(one) => {
                    if let Ok((length, from)) = got
                        && !self.hear(&one[..length], from, Via::Own).await?
                    {
                        return Ok(());
                    }
                }
                // Второго сокета может не быть — тогда ждать на нём нечего.
                Some(got) = maybe(self.doors.wires.get(1).map(|wire| wire.recv_from(two))) => {
                    if let Ok((length, from)) = got
                        && !self.hear(&two[..length], from, Via::Own).await?
                    {
                        return Ok(());
                    }
                }
                Some(got) = maybe(self.doors.relay.as_mut().map(|relay| relay.recv(three))) => {
                    if let Ok((length, from)) = got
                        && !self.hear(&three[..length], from, Via::Relay).await?
                    {
                        return Ok(());
                    }
                }
                Some((index, data, from)) = maybe(self.swarm.as_mut().map(Swarm::recv)) => {
                    if !self.hear(&data, from, Via::Swarm(index)).await? {
                        return Ok(());
                    }
                }
                _ = tick.tick() => self.beat().await?,
            }
        }
    }

    async fn send_to(&mut self, data: &[u8], to: SocketAddr, via: Via) -> Result<()> {
        let sealed = self.tunnel.seal(data)?;
        // Сеть могла пропасть на время; решает не ошибка, а молчание.
        match (via, &self.swarm, &self.doors.relay) {
            (Via::Own, ..) => {
                for wire in self.doors.wires.iter().filter(|wire| wire.is_v4() == to.is_ipv4()) {
                    let _ = wire.send_to(&sealed, to).await;
                }
            }
            (Via::Swarm(index), Some(swarm), _) => swarm.send(index, &sealed, to).await?,
            (Via::Relay, _, Some(relay)) => relay.send(&sealed, to).await?,
            _ => {}
        }
        Ok(())
    }

    async fn say(&mut self, data: &[u8]) -> Result<()> {
        let Some((via, path)) = self.path else { return Ok(()) };
        self.said = Instant::now();
        self.send_to(data, path, via).await
    }

    /// Прощается. Ответа на это не бывает, а пакет может потеряться, поэтому говорит несколько раз.
    async fn part(&mut self) {
        for _ in 0..4 {
            let _ = self.say(&[BYE]).await;
        }
    }

    async fn beat(&mut self) -> Result<()> {
        let now = Instant::now();
        if let Some(relay) = &mut self.doors.relay {
            relay.beat(now).await?;
        }
        let searching = now - self.started <= self.patience;
        if searching && (!self.up || self.is_weak()) {
            self.knock(now).await?;
        }
        if !self.up {
            if !searching {
                bail!("дорога не нашлась");
            }
            return Ok(());
        }
        if !searching && let Some(swarm) = &mut self.swarm {
            // Прямая дорога так и не нашлась, остаёмся на посреднике.
            swarm.keep(match self.path {
                Some((Via::Swarm(index), _)) => Some(index),
                _ => None,
            });
        }
        if self.settled.is_some_and(|when| now - when < SETTLING) {
            self.say(&[PING]).await?;
        }
        self.doubt.take_if(|asked| self.heard > *asked + STALE);
        if now - self.heard > SILENT || self.doubt.is_some_and(|asked| now - asked > DOUBT) {
            bail!("собеседник пропал");
        }
        let lively = self.carried.is_some_and(|when| now - when < LIVELY);
        let waiting = !self.flying.is_empty() || !self.fetches.is_empty() || lively;
        if waiting && now - self.heard > DEAF
            || self.flying.values().any(|one| now - one.since.max(self.heard) > DEAF)
        {
            bail!("собеседник не отвечает");
        }
        let idle = self.queue.is_empty() && !waiting;
        if now - self.busy > IDLE && idle {
            self.part().await;
            bail!("давно ничего не шло");
        }
        // Пока сообщение ждёт расписки, спрашиваем чаще: собеседник может его ещё сохранять.
        let silent = now - self.heard > KEEP + LAST_REPEAT;
        let keep = if waiting || silent || self.doubt.is_some() { LAST_REPEAT } else { KEEP };
        // Просьбы о кусках сами по себе не доказывают, что нас слышат, поэтому стучим и при них.
        if now - self.said > keep || waiting && now - self.heard > LAST_REPEAT {
            self.say(&[PING]).await?;
        }
        let late: Vec<u32> =
            self.flying.iter().filter(|(_, one)| now >= one.repeat).map(|(n, _)| *n).collect();
        for number in late {
            self.transmit(number).await?;
        }
        for fetch in self.fetches.values_mut() {
            fetch.beat(now);
        }
        self.fetch().await
    }

    /// Подбирая порт, можно попасть сразу в несколько проходов. Собеседник оставит один и закроет
    /// остальные, поэтому пишем ему туда, откуда пришло самое свежее. Чужой так увести нас не
    /// может: свежим бывает только подлинный пакет.
    fn follow(&mut self, from: SocketAddr, via: Via) {
        let guessed = self.guess.is_some() && !self.doors.hard;
        if guessed && self.up && !self.is_weak() && !self.is_detour(via, from) {
            self.path = Some((via, from));
        }
    }

    /// Дорога идёт через чужой или свой посредник: хорошо бы найти прямую.
    fn is_weak(&self) -> bool {
        self.path.is_some_and(|(via, to)| self.is_detour(via, to))
    }

    fn is_detour(&self, via: Via, to: SocketAddr) -> bool {
        via == Via::Relay || self.relays.contains(&to)
    }

    /// Стучится всюду, где может быть собеседник.
    async fn knock(&mut self, now: Instant) -> Result<()> {
        for address in self.addresses.clone() {
            if self.up && self.relays.contains(&address) {
                continue;
            }
            if self.doors.direct {
                self.send_to(&[PING], address, Via::Own).await?;
            }
            if self.doors.relay.is_some() && !self.up {
                self.send_to(&[PING], address, Via::Relay).await?;
            }
        }
        if self.guess.is_none() || now - self.started < PLAIN {
            return Ok(());
        }
        if !self.doors.hard {
            let guesses = self.guess.as_mut().map(Guess::next).transpose()?;
            for address in guesses.unwrap_or_default() {
                self.send_to(&[PING], address, Via::Own).await?;
            }
            return Ok(());
        }
        if self.swarm.is_none() {
            let v4 = self.doors.wires.iter().find(|wire| wire.is_v4());
            self.swarm = v4.and_then(Swarm::open);
        }
        let turn = self.swarm.as_mut().map(Swarm::some).unwrap_or_default();
        let places = self.guess.as_ref().map(|guess| guess.places.clone()).unwrap_or_default();
        for index in turn {
            for place in &places {
                self.send_to(&[PING], *place, Via::Swarm(index)).await?;
            }
        }
        Ok(())
    }

    /// Просит следующие куски файлов и начинает новые, если есть место.
    async fn fetch(&mut self) -> Result<()> {
        if !self.up {
            return Ok(());
        }
        let now = Instant::now();
        self.fetches.retain(|_, fetch| !fetch.is_over());
        while self.fetches.len() < FETCHES {
            let Some(request) = self.wanted.pop_front() else { break };
            self.next += 1;
            self.fetches.insert(self.next, Fetch::new(request, now));
        }
        let mut wishes = Vec::new();
        for (token, fetch) in &mut self.fetches {
            for (first, bits) in fetch.ask(now) {
                let rest = [&fetch.file[..], &first.to_le_bytes(), &bits.to_le_bytes()].concat();
                wishes.push(packet(WISH, *token, &rest));
            }
        }
        for wish in wishes {
            self.busy = now;
            self.say(&wish).await?;
        }
        Ok(())
    }

    async fn launch(&mut self) -> Result<()> {
        while self.up && self.flying.len() < FLYING {
            let Some((tag, data)) = self.queue.pop_front() else { break };
            self.next += 1;
            let now = Instant::now();
            let one = Flying { tag, data, have: 0, since: now, repeat: now, pause: REPEAT };
            self.flying.insert(self.next, one);
            self.transmit(self.next).await?;
        }
        Ok(())
    }

    async fn transmit(&mut self, number: u32) -> Result<()> {
        let Some(one) = self.flying.get_mut(&number) else { return Ok(()) };
        one.repeat = Instant::now() + one.pause;
        one.pause = (one.pause * 2).min(LAST_REPEAT);
        let have = one.have;
        let parts: Vec<_> = one.data.chunks(PART).map(<[u8]>::to_vec).collect();
        let missing = parts.iter().enumerate().filter(|(index, _)| have >> index & 1 == 0);
        for (index, part) in missing {
            let head = [index as u8, parts.len() as u8];
            self.say(&packet(DATA, number, &[&head, part.as_slice()].concat())).await?;
        }
        Ok(())
    }

    /// `false` — собеседник попрощался.
    async fn hear(&mut self, sealed: &[u8], from: SocketAddr, via: Via) -> Result<bool> {
        // Чужие пакеты и опоздавшие ответы STUN просто не откроются.
        let newest = self.tunnel.newest();
        let Ok(data) = self.tunnel.open(sealed) else { return Ok(true) };
        if self.tunnel.newest() > newest {
            self.follow(from, via);
        }
        let Some((kind, rest)) = data.split_first() else { return Ok(true) };
        self.heard = Instant::now();
        match *kind {
            PING => {
                self.send_to(&[PONG], from, via).await?;
                // Адрес за роутером заранее неизвестен: стучимся и туда, откуда пришли к нам.
                if !self.up || self.is_weak() && !self.is_detour(via, from) {
                    if via == Via::Own
                        && !self.addresses.contains(&from)
                        && self.addresses.len() < 2 * MAX_ADDRESSES
                    {
                        self.addresses.push(from);
                    }
                    self.send_to(&[PING], from, via).await?;
                }
            }
            PONG => {
                // Ответ доказывает, что дорога работает в обе стороны.
                let better = self.is_weak() && !self.is_detour(via, from);
                if !self.up || better {
                    self.path = Some((via, from));
                    if !self.is_weak()
                        && let Some(swarm) = &mut self.swarm
                    {
                        swarm.keep(match via {
                            Via::Swarm(index) => Some(index),
                            _ => None,
                        });
                        self.settled = Some(self.heard);
                        self.say(&[PING]).await?;
                    }
                }
                if !self.up {
                    self.up = true;
                    self.ready.store(true, Ordering::Relaxed);
                    self.busy = Instant::now();
                    (self.tell)(Event::Up);
                    self.launch().await?;
                }
            }
            FRAME => {
                self.busy = Instant::now();
                self.path.get_or_insert((via, from));
                (self.tell)(Event::Frame(rest.to_vec()));
            }
            DATA => self.collect(rest, from, via).await?,
            GOT => {
                if let Some(number) = number(rest)
                    && let Some(one) = self.flying.remove(&number)
                {
                    self.busy = Instant::now();
                    (self.tell)(Event::Delivered(one.tag));
                    self.launch().await?;
                }
            }
            HAVE => {
                if let Some(number) = number(rest)
                    && let Some(have) = rest[4..].first_chunk()
                    && let Some(one) = self.flying.get_mut(&number)
                {
                    one.have |= u64::from_le_bytes(*have);
                }
            }
            WISH => {
                if let Some(token) = number(rest)
                    && let Some((file, rest)) = rest[4..].split_first_chunk()
                    && let Some((first, bits)) = rest.split_first_chunk()
                    && let Some(bits) = bits.first_chunk()
                {
                    self.busy = Instant::now();
                    let (first, bits) = (u64::from_le_bytes(*first), u64::from_le_bytes(*bits));
                    (self.tell)(Event::Wish(Wish { file: *file, token, first, bits }));
                }
            }
            BIT => {
                if let Some(token) = number(rest)
                    && let Some((index, data)) = rest[4..].split_first_chunk()
                    && let Some(fetch) = self.fetches.get_mut(&token)
                {
                    self.busy = Instant::now();
                    fetch.take(u64::from_le_bytes(*index), data, self.busy);
                    self.fetch().await?;
                }
            }
            NONE => {
                if let Some(fetch) = number(rest).and_then(|token| self.fetches.remove(&token)) {
                    fetch.fail();
                    self.fetch().await?;
                }
            }
            BYE => return Ok(false),
            _ => {}
        }
        Ok(true)
    }

    async fn collect(&mut self, rest: &[u8], from: SocketAddr, via: Via) -> Result<()> {
        let Some(number) = number(rest) else { return Ok(()) };
        let [index, count, part @ ..] = &rest[4..] else { return Ok(()) };
        let (index, count) = (usize::from(*index), usize::from(*count));
        if index >= count || count > MAX_PARTS || part.len() > PART {
            return Ok(());
        }
        // Собеседник уже нашёл дорогу, а его ответ на наш стук мог потеряться.
        self.path.get_or_insert((via, from));
        if let Some(confirmed) = self.read.get(&number) {
            if *confirmed {
                self.say(&packet(GOT, number, &[])).await?;
            }
            return Ok(());
        }
        // Больше сообщений сразу честный собеседник не шлёт.
        if !self.coming.contains_key(&number) && self.coming.len() >= 2 * FLYING {
            return Ok(());
        }
        let parts = self.coming.entry(number).or_insert_with(|| vec![None; count]);
        if parts.len() != count {
            return Ok(());
        }
        let again = parts[index].replace(part.to_vec()).is_some();
        if !parts.iter().all(Option::is_some) {
            if again || index + 1 == count {
                let bits = parts.iter().enumerate();
                let have = bits.fold(0u64, |all, (i, part)| all | u64::from(part.is_some()) << i);
                self.say(&packet(HAVE, number, &have.to_le_bytes())).await?;
            }
            return Ok(());
        }
        let data = self.coming.remove(&number).into_iter().flatten().flatten().flatten().collect();
        self.read.insert(number, false);
        while self.read.len() > 1024 {
            self.read.pop_first();
        }
        self.busy = Instant::now();
        if let Some(orders) = self.orders.upgrade() {
            (self.tell)(Event::Message(data, Receipt { number, orders }));
        }
        Ok(())
    }
}

async fn maybe<T>(wait: Option<impl Future<Output = T>>) -> Option<T> {
    match wait {
        Some(wait) => Some(wait.await),
        None => None,
    }
}

fn packet(kind: u8, number: u32, rest: &[u8]) -> Vec<u8> {
    [&[kind][..], &number.to_le_bytes(), rest].concat()
}

fn number(rest: &[u8]) -> Option<u32> {
    rest.first_chunk().map(|bytes| u32::from_le_bytes(*bytes))
}
