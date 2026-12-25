//! Соединение с одним устройством: стучится, пока не услышат, и доставляет сообщения целиком.

use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use anyhow::{Result, bail};
use p2c_crypto::Tunnel;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, interval};

use crate::Doors;
use crate::bulk::{Fetch, FileId, PIECE, Portion, Request, Wish};

/// Сколько искать дорогу друг к другу.
const KNOCKING: Duration = Duration::from_secs(12);
const TICK: Duration = Duration::from_millis(150);
/// Роутер забывает о соединении, если по нему долго ничего не идёт.
const KEEP: Duration = Duration::from_secs(12);
const SILENT: Duration = Duration::from_secs(40);
/// Если сообщение в пути, а от собеседника столько ничего не слышно, дороги больше нет.
const DEAF: Duration = Duration::from_secs(8);
const IDLE: Duration = Duration::from_secs(300);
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
    Close,
}

/// Закрывается, когда его отпускают.
pub struct Link(mpsc::UnboundedSender<Order>);

impl Link {
    /// Начинает искать дорогу к `addresses`. О происходящем рассказывает `tell`; последним
    /// всегда приходит [`Event::Down`].
    pub fn start(
        doors: Doors,
        tunnel: Tunnel,
        addresses: Vec<SocketAddr>,
        tell: impl Fn(Event) + Send + 'static,
    ) -> Self {
        let (orders, inbox) = mpsc::unbounded_channel();
        let addresses =
            addresses.into_iter().filter(reachable).take(MAX_ADDRESSES).collect::<Vec<_>>();
        let weak = orders.downgrade();
        tokio::spawn(async move {
            let now = Instant::now();
            let mut work = Work {
                doors,
                tunnel,
                addresses,
                path: None,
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
        Self(orders)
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

    /// То, чем отвечают на просьбы: его можно отдать другому потоку, пока он читает диск.
    pub fn giver(&self) -> Giver {
        Giver(self.0.downgrade())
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
    /// Адрес, с которого нам ответили.
    path: Option<SocketAddr>,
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
        let mut buffers = [[0; 2048]; 2];
        loop {
            let [one, two] = &mut buffers;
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
                    Some(Order::Close) | None => {
                        self.part().await;
                        return Ok(());
                    }
                },
                got = self.doors.sockets[0].recv_from(one) => {
                    if let Ok((length, from)) = got && !self.hear(&one[..length], from).await? {
                        return Ok(());
                    }
                }
                got = second(&self.doors, two) => {
                    if let Ok((length, from)) = got && !self.hear(&two[..length], from).await? {
                        return Ok(());
                    }
                }
                _ = tick.tick() => self.beat().await?,
            }
        }
    }

    async fn send_to(&mut self, data: &[u8], to: SocketAddr) -> Result<()> {
        let sealed = self.tunnel.seal(data)?;
        for socket in &self.doors.sockets {
            if socket.local_addr()?.is_ipv4() == to.is_ipv4() {
                // Сеть могла пропасть на время; решает не ошибка, а молчание.
                let _ = socket.send_to(&sealed, to).await;
            }
        }
        Ok(())
    }

    async fn say(&mut self, data: &[u8]) -> Result<()> {
        let Some(path) = self.path else { return Ok(()) };
        self.said = Instant::now();
        self.send_to(data, path).await
    }

    /// Прощается. Ответа на это не бывает, а пакет может потеряться, поэтому говорит несколько раз.
    async fn part(&mut self) {
        for _ in 0..4 {
            let _ = self.say(&[BYE]).await;
        }
    }

    async fn beat(&mut self) -> Result<()> {
        let now = Instant::now();
        if !self.up {
            if now - self.started > KNOCKING {
                bail!("дорога не нашлась");
            }
            for address in self.addresses.clone() {
                self.send_to(&[PING], address).await?;
            }
            return Ok(());
        }
        if now - self.heard > SILENT {
            bail!("собеседник пропал");
        }
        let waiting = !self.flying.is_empty() || !self.fetches.is_empty();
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
        let keep = if waiting { LAST_REPEAT } else { KEEP };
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
    async fn hear(&mut self, sealed: &[u8], from: SocketAddr) -> Result<bool> {
        // Чужие пакеты и опоздавшие ответы STUN просто не откроются.
        let Ok(data) = self.tunnel.open(sealed) else { return Ok(true) };
        let Some((kind, rest)) = data.split_first() else { return Ok(true) };
        self.heard = Instant::now();
        match *kind {
            PING => {
                self.send_to(&[PONG], from).await?;
                // Адрес за роутером заранее неизвестен: стучимся и туда, откуда пришли к нам.
                if !self.up && !self.addresses.contains(&from) {
                    if self.addresses.len() < 2 * MAX_ADDRESSES {
                        self.addresses.push(from);
                    }
                    self.send_to(&[PING], from).await?;
                }
            }
            PONG => {
                // Ответ доказывает, что дорога работает в обе стороны.
                if !self.up {
                    (self.up, self.path) = (true, Some(from));
                    self.busy = Instant::now();
                    (self.tell)(Event::Up);
                    self.launch().await?;
                }
            }
            DATA => self.collect(rest, from).await?,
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

    async fn collect(&mut self, rest: &[u8], from: SocketAddr) -> Result<()> {
        let Some(number) = number(rest) else { return Ok(()) };
        let [index, count, part @ ..] = &rest[4..] else { return Ok(()) };
        let (index, count) = (usize::from(*index), usize::from(*count));
        if index >= count || count > MAX_PARTS || part.len() > PART {
            return Ok(());
        }
        // Собеседник уже нашёл дорогу, а его ответ на наш стук мог потеряться.
        self.path.get_or_insert(from);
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

/// Второго сокета может не быть — тогда ждать на нём нечего.
async fn second(doors: &Doors, buffer: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
    match doors.sockets.get(1) {
        Some(socket) => socket.recv_from(buffer).await,
        None => std::future::pending().await,
    }
}

fn packet(kind: u8, number: u32, rest: &[u8]) -> Vec<u8> {
    [&[kind][..], &number.to_le_bytes(), rest].concat()
}

fn number(rest: &[u8]) -> Option<u32> {
    rest.first_chunk().map(|bytes| u32::from_le_bytes(*bytes))
}
