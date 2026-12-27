//! Короткие сообщения внутри локальной сети: ни интернета, ни узлов для них не нужно.
//!
//! Сообщение получают все, кто слушает группу, поэтому содержимое должно быть запечатано заранее.
//! Беспроводные сети теряют такие пакеты, и каждый уходит несколько раз. Если адрес собеседника
//! уже известен, пакеты идут прямо ему.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use parking_lot::Mutex;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};

/// Группа из числа тех, что дальше своей сети не уходят (RFC 2365).
const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 80, 67);
const PORT: u16 = 48677;
const MARK: [u8; 4] = *b"P2N\x01";
const NAME: usize = 8;
const HEAD: usize = MARK.len() + NAME + 2;
const PART: usize = 1100;
/// Больше одно сообщение занимать не может.
pub const MAX: usize = 60 * PART;
/// Когда повторить пакеты.
const REPEATS: [Duration; 3] =
    [Duration::ZERO, Duration::from_millis(120), Duration::from_millis(350)];
const UNFINISHED: Duration = Duration::from_secs(4);
/// Сколько недособранных сообщений держать всего и от одного адреса.
const MAX_UNFINISHED: usize = 64;
const MAX_FROM_ONE: usize = 8;
/// Как часто смотреть, не сменилась ли сеть.
const LOOK: Duration = Duration::from_secs(20);

/// Где искать соседей.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Network,
    /// Только этот компьютер; для проверок. У каждой проверки свой порт.
    Computer(u16),
}

type News = mpsc::Sender<(SocketAddr, Vec<u8>)>;

struct Open {
    networks: Vec<Ipv4Addr>,
    /// Отсюда говорим: по сокету на сеть. Сюда же приходят ответы.
    mouths: Vec<Arc<UdpSocket>>,
    listeners: Vec<JoinHandle<()>>,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.listeners.iter().for_each(JoinHandle::abort);
    }
}

/// Пока жив этот объект, приложение слышит соседей. Само по себе оно при этом молчит.
pub struct Near {
    scope: Scope,
    /// О смене сети сообщает и чужой поток, а сокеты живут только здесь.
    runtime: Handle,
    news: News,
    heap: Arc<Mutex<Heap>>,
    open: Mutex<Option<Open>>,
    watch: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for Near {
    fn drop(&mut self) {
        if let Some(watch) = self.watch.get_mut() {
            watch.abort();
        }
    }
}

impl Near {
    /// Звать из рантайма tokio.
    pub fn start(scope: Scope) -> (Arc<Self>, mpsc::Receiver<(SocketAddr, Vec<u8>)>) {
        // Соседи могут и завалить нас пакетами: лишнее теряется, а не копится.
        let (news, heard) = mpsc::channel(256);
        let near = Arc::new(Self {
            scope,
            runtime: Handle::current(),
            news,
            heap: Arc::default(),
            open: Mutex::default(),
            watch: Mutex::default(),
        });
        near.refresh();
        let weak = Arc::downgrade(&near);
        *near.watch.lock() = Some(tokio::spawn(async move {
            loop {
                sleep(LOOK).await;
                let Some(near) = weak.upgrade() else { return };
                near.refresh();
            }
        }));
        (near, heard)
    }

    /// Открывает сокеты заново, если сети сменились. Звать можно из любого потока.
    pub fn refresh(&self) {
        let _runtime = self.runtime.enter();
        let networks = self.networks();
        let mut open = self.open.lock();
        if open.as_ref().is_some_and(|open| open.networks == networks) {
            return;
        }
        *open = None;
        match self.open(networks) {
            Ok(fresh) => *open = Some(fresh),
            Err(error) => tracing::info!("локальная сеть: {error:#}"),
        }
    }

    /// Есть ли вообще сеть, где могут быть соседи.
    pub fn is_ready(&self) -> bool {
        self.open.lock().as_ref().is_some_and(|open| !open.mouths.is_empty())
    }

    fn networks(&self) -> Vec<Ipv4Addr> {
        if self.scope != Scope::Network {
            return vec![Ipv4Addr::LOCALHOST];
        }
        let all = if_addrs::get_if_addrs().unwrap_or_default();
        let mut own: Vec<Ipv4Addr> = all
            .iter()
            .filter_map(|interface| match interface.ip() {
                IpAddr::V4(ip) if is_local(ip) && !ip.is_loopback() => Some(ip),
                _ => None,
            })
            .collect();
        own.sort_unstable();
        own.dedup();
        own.truncate(8);
        own
    }

    fn port(&self) -> u16 {
        match self.scope {
            Scope::Network => PORT,
            Scope::Computer(port) => port,
        }
    }

    fn open(&self, networks: Vec<Ipv4Addr>) -> Result<Open> {
        let mut open = Open { networks, mouths: Vec::new(), listeners: Vec::new() };
        if open.networks.is_empty() {
            return Ok(open);
        }
        let ear = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        // На одном компьютере приложений может быть несколько.
        ear.set_reuse_address(true)?;
        #[cfg(unix)]
        ear.set_reuse_port(true)?;
        ear.set_nonblocking(true)?;
        ear.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, self.port())).into())
            .context("порт занят")?;
        for network in &open.networks {
            if let Err(error) = ear.join_multicast_v4(&GROUP, network) {
                tracing::info!("локальная сеть: группа недоступна: {error}");
                continue;
            }
            let mouth = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
            mouth.set_nonblocking(true)?;
            mouth.set_multicast_if_v4(network)?;
            mouth.set_multicast_ttl_v4(1)?;
            mouth.set_multicast_loop_v4(true)?;
            mouth.bind(&SocketAddr::from((*network, 0)).into())?;
            open.mouths.push(Arc::new(UdpSocket::from_std(mouth.into())?));
        }
        let ear = Arc::new(UdpSocket::from_std(ear.into())?);
        for socket in open.mouths.iter().chain([&ear]) {
            open.listeners.push(tokio::spawn(listen(
                socket.clone(),
                self.heap.clone(),
                self.news.clone(),
            )));
        }
        Ok(open)
    }

    /// Говорит всем соседям, а если адрес известен — только ему.
    pub fn send(&self, data: &[u8], to: Option<SocketAddr>) -> Result<()> {
        if data.len() > MAX {
            bail!("сообщение слишком длинное");
        }
        let mouths: Vec<_> = match &*self.open.lock() {
            Some(open) if !open.mouths.is_empty() => open.mouths.clone(),
            _ => bail!("локальной сети нет"),
        };
        let to = to.unwrap_or(SocketAddrV4::new(GROUP, self.port()).into());
        let name = p2c_crypto::random::<NAME>()?;
        // Себя не слушаем: свои же слова возвращаются из группы.
        self.heap.lock().finish(name);
        let count = data.len().div_ceil(PART).max(1);
        let parts: Vec<Vec<u8>> = (0..count)
            .map(|index| {
                let part = &data[index * PART..data.len().min((index + 1) * PART)];
                [&MARK[..], &name, &[index as u8, count as u8], part].concat()
            })
            .collect();
        tokio::spawn(async move {
            for (round, pause) in REPEATS.into_iter().enumerate() {
                sleep(pause).await;
                for (index, part) in parts.iter().enumerate() {
                    for mouth in &mouths {
                        let _ = mouth.send_to(part, to).await;
                    }
                    // Длинное сообщение не должно забить очередь роутера.
                    if index % 8 == 7 || round > 0 && index % 4 == 3 {
                        sleep(Duration::from_millis(4)).await;
                    }
                }
            }
        });
        Ok(())
    }
}

/// Адреса, которые бывают только в своей сети.
fn is_local(ip: Ipv4Addr) -> bool {
    // 100.64.0.0/10 — тоже частные: их раздают и операторы, и сети вроде Tailscale.
    let shared = ip.octets()[0] == 100 && ip.octets()[1] & 0xC0 == 64;
    ip.is_private() || ip.is_link_local() || ip.is_loopback() || shared
}

async fn listen(socket: Arc<UdpSocket>, heap: Arc<Mutex<Heap>>, news: News) {
    let mut packet = [0; 2048];
    loop {
        let (length, from) = match socket.recv_from(&mut packet).await {
            Ok(got) => got,
            // Windows сообщает так о чужом закрытом порте; сокет при этом цел.
            Err(_) => {
                sleep(Duration::from_millis(20)).await;
                continue;
            }
        };
        let near = matches!(from.ip(), IpAddr::V4(ip) if is_local(ip));
        if !near {
            continue;
        }
        let whole = heap.lock().add(from, &packet[..length], Instant::now());
        if let Some(data) = whole
            && news
                .try_send((from, data))
                .is_err_and(|e| matches!(e, mpsc::error::TrySendError::Closed(_)))
        {
            return;
        }
    }
}

struct Unfinished {
    from: IpAddr,
    since: Instant,
    parts: Vec<Option<Vec<u8>>>,
}

/// Собирает сообщения из пакетов.
#[derive(Default)]
struct Heap {
    unfinished: HashMap<[u8; NAME], Unfinished>,
    done: HashSet<[u8; NAME]>,
    order: VecDeque<[u8; NAME]>,
}

impl Heap {
    fn finish(&mut self, name: [u8; NAME]) {
        self.unfinished.remove(&name);
        if self.done.insert(name) {
            self.order.push_back(name);
        }
        if self.order.len() > 2000
            && let Some(old) = self.order.pop_front()
        {
            self.done.remove(&old);
        }
    }

    fn add(&mut self, from: SocketAddr, packet: &[u8], now: Instant) -> Option<Vec<u8>> {
        let (head, data) = packet.split_first_chunk::<HEAD>()?;
        let name: [u8; NAME] = head[MARK.len()..][..NAME].try_into().ok()?;
        let (index, count) = (usize::from(head[HEAD - 2]), usize::from(head[HEAD - 1]));
        let fits = head[..MARK.len()] == MARK
            && index < count
            && count * PART <= MAX
            && data.len() <= PART
            && (index + 1 == count || data.len() == PART);
        if !fits || self.done.contains(&name) {
            return None;
        }
        if !self.unfinished.contains_key(&name) {
            self.unfinished.retain(|_, known| now.duration_since(known.since) < UNFINISHED);
            let same = self.unfinished.values().filter(|known| known.from == from.ip()).count();
            if self.unfinished.len() >= MAX_UNFINISHED || same >= MAX_FROM_ONE {
                return None;
            }
            let fresh = Unfinished { from: from.ip(), since: now, parts: vec![None; count] };
            self.unfinished.insert(name, fresh);
        }
        let known = self.unfinished.get_mut(&name)?;
        if known.from != from.ip() || known.parts.len() != count {
            return None;
        }
        known.parts[index].get_or_insert_with(|| data.to_vec());
        if known.parts.iter().any(Option::is_none) {
            return None;
        }
        let whole = known.parts.iter().flatten().flatten().copied().collect();
        self.finish(name);
        Some(whole)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port() -> u16 {
        let bytes = p2c_crypto::random::<2>().unwrap();
        20_000 + u16::from_le_bytes(bytes) % 20_000
    }

    #[tokio::test]
    async fn neighbours_hear_each_other_once() {
        let scope = Scope::Computer(port());
        let ((one, mut ours), (two, mut theirs)) = (Near::start(scope), Near::start(scope));
        assert!(one.is_ready() && two.is_ready());
        let long: Vec<u8> = (0..20_000u32).map(|n| n as u8).collect();
        one.send(&long, None).unwrap();
        let wait = Duration::from_secs(5);
        let (from, data) = tokio::time::timeout(wait, theirs.recv()).await.unwrap().unwrap();
        assert!(data == long, "сообщение исказилось");
        // Ответ идёт прямо на адрес, с которого пришло.
        two.send(b"yes", Some(from)).unwrap();
        let (_, data) = tokio::time::timeout(wait, ours.recv()).await.unwrap().unwrap();
        assert_eq!(data, b"yes");
        sleep(Duration::from_millis(600)).await;
        assert!(ours.try_recv().is_err(), "услышали себя или повтор");
        assert!(theirs.try_recv().is_err(), "повтор не отброшен");
    }

    #[test]
    fn garbage_does_not_pile_up() {
        let (mut heap, now) = (Heap::default(), Instant::now());
        let packet = |name: u64, index: u8, count: u8, length: usize| {
            [&MARK[..], &name.to_le_bytes(), &[index, count], &vec![1; length]].concat()
        };
        let from: SocketAddr = "192.168.0.7:1".parse().unwrap();
        for name in 0..1000 {
            assert!(heap.add(from, &packet(name, 0, 2, PART), now).is_none());
        }
        assert_eq!(heap.unfinished.len(), MAX_FROM_ONE);
        let other: SocketAddr = "192.168.0.8:1".parse().unwrap();
        for bad in [packet(1, 2, 2, 5), packet(1, 0, 0, 5), packet(1, 0, 255, PART), vec![1; 5]] {
            assert!(heap.add(other, &bad, now).is_none());
        }
        // Чужой не может вписать часть в сообщение, которое шлёт другой.
        assert!(heap.add(other, &packet(1, 1, 2, 5), now).is_none());
        assert_eq!(heap.add(from, &packet(1, 1, 2, 5), now).unwrap().len(), PART + 5);
        assert!(heap.add(from, &packet(1, 1, 2, 5), now).is_none());
        let later = now + UNFINISHED;
        assert!(heap.add(from, &packet(5000, 0, 2, PART), later).is_none());
        assert_eq!(heap.unfinished.len(), 1);
        crate::spoil::spoil(&packet(7, 0, 2, PART), 20_000, |bad| {
            heap.add(other, bad, later);
            assert!(heap.unfinished.len() <= MAX_UNFINISHED);
        });
    }

    /// На Android о смене сети сообщает поток Java, и среды tokio на нём нет. Раньше это роняло
    /// приложение, как только телефон переходил из Wi-Fi в мобильную сеть или обратно.
    #[tokio::test]
    async fn networks_change_on_a_foreign_thread() {
        let scope = Scope::Computer(port());
        let (near, mut heard) = Near::start(scope);
        for _ in 0..3 {
            if let Some(open) = &mut *near.open.lock() {
                open.networks.clear();
            }
            let moved = near.clone();
            std::thread::spawn(move || moved.refresh())
                .join()
                .expect("смена сети роняет программу");
            assert!(near.is_ready());
        }
        let (other, _) = Near::start(scope);
        other.send(b"still here", None).unwrap();
        let wait = tokio::time::timeout(Duration::from_secs(5), heard.recv());
        let (_, said) = wait.await.unwrap().unwrap();
        assert_eq!(said, b"still here");
    }
}
