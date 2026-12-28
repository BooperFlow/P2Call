//! Дороги для звонков и свой медиасервер.
//!
//! Движок звонков ищет путь к собеседнику сам, но трудные сети ему не по силам. Поэтому на время
//! разговора к каждому собеседнику ведёт ещё и прямое соединение, такое же, как для писем, и
//! движок пользуется им, если его собственный путь не нашёлся.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use p2c_calls::IceServer;
use p2c_cast::{Crossing, Far, Place, Reach, Refused};
use p2c_direct::{Bridge, Detour, Doors, GuestPass, Plan, Relay, RelayServer, Scope};
use p2c_net::{Beacon, Knock, Whereabouts};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use crate::core::{Core, Online, now};
use crate::mail::Lane;

const QUIET: Duration = Duration::from_secs(3600);
/// Домашний сервер может сменить адрес, поэтому имя время от времени узнаём заново.
const FRESH: Duration = Duration::from_secs(600);
const AGAIN: Duration = Duration::from_secs(10);
pub(crate) const PORT: u16 = 3478;
/// Сколько ждать ответа: от сервера, от него же в домашней сети и пока он идёт навстречу.
const HELLO: Duration = Duration::from_millis(1500);
const NEAR: Duration = Duration::from_millis(400);
const KNOCK: Duration = Duration::from_secs(10);
/// Из строгой сети приходится перебирать порты, и это дольше.
const CROSS: Duration = Duration::from_secs(20);
/// Сколько пробовать напрямую, прежде чем идти на медиасервер собеседника, и сколько — если есть
/// свой.
const VISIT: Duration = Duration::from_millis(2500);
const VISIT_LATE: Duration = Duration::from_secs(6);
const VISIT_AGAIN: Duration = Duration::from_secs(45);
const MAX_VISITS: usize = 32;
/// Как часто перечитывать записку своего сервера.
const NOTE: Duration = Duration::from_secs(12 * 3600);

/// Свой медиасервер: любой TURN, например coturn.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaServer {
    /// Адрес и порт.
    pub host: String,
    pub user: String,
    pub password: String,
    /// Всё идёт только через него, даже если можно напрямую.
    #[serde(default)]
    pub always: bool,
}

impl MediaServer {
    /// Разбирает `turn:логин:пароль@адрес:порт`; логин и пароль можно дать и отдельно.
    pub fn parse(text: &str, user: &str, password: &str, always: bool) -> Result<Self> {
        let text = text.trim();
        let rest = text.strip_prefix("turn:").unwrap_or(text).trim_start_matches('/');
        let (login, host) = match rest.rsplit_once('@') {
            Some((login, host)) => (login.split_once(':'), host),
            None => (None, rest),
        };
        let (user, password) = login.unwrap_or((user.trim(), password.trim()));
        let host = host.trim_end_matches('/');
        // Одинокий адрес IPv6 тоже полон двоеточий.
        let bare = host.parse::<std::net::Ipv6Addr>().is_ok();
        let port = host.rsplit_once(':').filter(|_| !bare).map(|(_, port)| port.parse::<u16>());
        let host = match port {
            Some(Ok(1..)) => host.to_owned(),
            Some(_) if !host.ends_with(']') => bail!("Порт медиасервера — это число"),
            _ if bare => format!("[{host}]:{PORT}"),
            _ => format!("{host}:{PORT}"),
        };
        let odd = |text: &str| text.chars().any(|c| c.is_whitespace() || c.is_control());
        if host.len() > 255 || host.starts_with(':') || odd(&host) || host.contains('/') {
            bail!("Не похоже на адрес медиасервера");
        }
        if user.is_empty() || password.is_empty() || user.len() + password.len() > 400 {
            bail!("Медиасерверу нужны логин и пароль");
        }
        Ok(Self { host, user: user.to_owned(), password: password.to_owned(), always })
    }

    /// Ссылка на сервер одна, откуда бы к нему ни шли. Сначала его ищут на этом же устройстве, потом
    /// по адресу из ссылки и там, где видели в прошлый раз (`seen`). Молчит — значит, адрес сменился или до него не достать
    /// изнутри своей же сети: тогда нынешние адреса, и внешний, и домашний, узнают по записке,
    /// которую сервер оставил на публичных узлах.
    ///
    /// Порты на роутере закрыты или сеть мобильная — прокладывают к нему дорогу. `old` — та, что уже
    /// была: по ней могут идти разговоры, поэтому её чинят, а не заменяют.
    async fn settle(
        &self,
        core: &Core,
        online: &Arc<Online>,
        seen: &[SocketAddrV4],
        old: Option<Arc<p2c_cast::Road>>,
    ) -> Result<Settled> {
        let port = self.host.rsplit_once(':').and_then(|(_, port)| port.parse().ok());
        let port = port.unwrap_or(PORT);
        if let Some(settled) = self.beside(port).await {
            return Ok(settled.keeping(old, &[]).await);
        }
        let named = self.find().await;
        let mut refused = None;
        let mut places: Vec<SocketAddr> = named.iter().map(|relay| relay.address).collect();
        for at in seen {
            if !places.contains(&(*at).into()) {
                places.push((*at).into());
            }
        }
        if let Some(first) = places.first() {
            match settle(&self.relay(*first), &places).await {
                Ok(settled) => return Ok(settled.keeping(old, &places).await),
                // В чужой сети под этим адресом может оказаться другой медиасервер.
                Err(error) if error.is::<Refused>() => refused = Some(error),
                // Это другой TURN или до сервера не достучаться.
                Err(_) => {
                    if let Ok(relay) = &named
                        && Relay::open(relay).await.is_ok()
                    {
                        return Ok(Settled {
                            relay: relay.clone(),
                            cast: None,
                            road: None,
                            sure: true,
                        });
                    }
                }
            }
        }
        // Пока искали, прежняя дорога могла и ожить.
        if let Some(road) = old.clone().filter(|road| road.alive()) {
            return Ok(self.along(road));
        }
        let nodes: Vec<&str> = core.options.nodes.iter().map(String::as_str).collect();
        let note = match Beacon::new(&self.user, &self.password) {
            Ok(beacon) => beacon.look(&nodes).await,
            Err(_) => None,
        };
        let Some(note) = note else {
            return match refused {
                Some(error) => Err(error),
                None => named.map(|relay| Settled { relay, cast: None, road: None, sure: false }),
            };
        };
        if let Some(local) = note.local.filter(|local| local.port() != port)
            && let Some(settled) = self.beside(local.port()).await
        {
            return Ok(settled.keeping(old, &[]).await);
        }
        let places: Vec<_> = note.local.into_iter().chain(note.external).collect();
        let first = *places.first().context("Адрес медиасервера не нашёлся")?;
        let relay = self.relay(note.external.unwrap_or(first).into());
        let addresses: Vec<SocketAddr> = places.iter().map(|at| (*at).into()).collect();
        match settle(&relay, &addresses).await {
            Ok(settled) => Ok(settled.keeping(old, &addresses).await),
            Err(error) if error.is::<Refused>() => Err(error),
            Err(_) if note.road > 0 => self.cross(core, online, &note, places, old).await,
            Err(_) => {
                // Порты на роутере закрыты: сервер должен написать нам первым.
                let place = place_of(&relay, places);
                let reach = core.reach_server(online, &place);
                let found = p2c_cast::ask(&place, Some(&reach), KNOCK).await?;
                tracing::info!("медиасервер за роутером: {}", found.external.is_some());
                Ok(Settled { relay, cast: Some(place), road: None, sure: true })
            }
        }
    }

    /// Сервер на этом же устройстве. До своего внешнего адреса изнутри часто не достать, а домашнего
    /// у телефона в мобильной сети нет вовсе. Чужой сервер на том же порту ссылку не признает, и
    /// тогда ищем дальше.
    async fn beside(&self, port: u16) -> Option<Settled> {
        let at = beside(port).await?.into();
        settle(&self.relay(at), &[at]).await.ok()
    }

    /// Прокладывает к серверу дорогу: дальше через неё идёт всё.
    async fn cross(
        &self,
        core: &Core,
        online: &Arc<Online>,
        note: &Whereabouts,
        at: Vec<SocketAddrV4>,
        old: Option<Arc<p2c_cast::Road>>,
    ) -> Result<Settled> {
        let far = Far { at, external: note.external, six: note.six, hard: note.hard };
        let nodes = core.options.nodes.clone();
        let (user, password) = (self.user.clone(), self.password.clone());
        let tell = move |call: p2c_cast::Call| {
            let p2c_cast::Call { from, six, hard } = call;
            knock(&nodes, &user, &password, Knock { from, six, hard, road: true });
        };
        let crossing = Crossing { mirrors: core.voice.stun(online), tell: Box::new(tell) };
        let road = match old {
            Some(road) => {
                road.cross(&far, &crossing, CROSS).await?;
                road
            }
            None => {
                let session = Arc::downgrade(online);
                let lost = move || {
                    if let Some(online) = session.upgrade() {
                        online.media.lock().misses = 0;
                        online.look_for_media();
                    }
                };
                let (user, password) = (&self.user, &self.password);
                let road = p2c_cast::Road::open(user, password, &far, &crossing, CROSS, lost);
                Arc::new(road.await?)
            }
        };
        Ok(self.along(road))
    }

    /// Где он для всех, кто идёт к нему по этой дороге.
    pub(crate) fn behind(&self, road: Arc<p2c_cast::Road>) -> (RelayServer, Option<Place>) {
        let Settled { relay, cast, .. } = self.along(road);
        (relay, cast)
    }

    /// Для всех, кто пользуется сервером, он теперь на этом устройстве — у входа в дорогу.
    fn along(&self, road: Arc<p2c_cast::Road>) -> Settled {
        let relay = self.relay(road.door().into());
        let cast = Place { road: true, ..place_of(&relay, vec![road.door()]) };
        Settled { relay, cast: Some(cast), road: Some(road), sure: true }
    }

    async fn find(&self) -> Result<RelayServer> {
        let found = tokio::net::lookup_host(&self.host);
        let found = tokio::time::timeout(Duration::from_secs(5), found).await;
        let found: Vec<_> = found.context("Адрес медиасервера не нашёлся")??.collect();
        // Собеседники чаще доступны по IPv4, и место на сервере просим такое же.
        let address = found.iter().find(|address| address.is_ipv4()).or(found.first());
        Ok(self.relay(*address.context("Адрес медиасервера не нашёлся")?))
    }

    fn relay(&self, address: SocketAddr) -> RelayServer {
        RelayServer { address, user: self.user.clone(), password: self.password.clone() }
    }
}

/// Где на этом же устройстве отвечает P2Call Media, если он тут есть.
pub(crate) async fn beside(port: u16) -> Option<SocketAddrV4> {
    let at = SocketAddrV4::new(p2c_direct::here()?, port);
    p2c_cast::answers(at, NEAR).await.then_some(at)
}

/// Найденный медиасервер.
struct Settled {
    relay: RelayServer,
    /// Умеет раздавать стримы: это P2Call Media.
    cast: Option<Place>,
    /// Дорога, если просто так до него не дойти.
    road: Option<Arc<p2c_cast::Road>>,
    /// Он ответил, а не просто известен по ссылке.
    sure: bool,
}

impl Settled {
    /// Сервер ответил и так: например, мы вернулись домой. Но по прежней дороге ещё может идти
    /// разговор, и обрывать его незачем.
    async fn keeping(mut self, old: Option<Arc<p2c_cast::Road>>, at: &[SocketAddr]) -> Self {
        let Some(road) = old.filter(|road| road.busy()) else { return self };
        let mut far = Far { at: four(at), ..Far::default() };
        far.at.extend(self.cast.iter().flat_map(|place| place.at.clone()));
        let crossing = Crossing { mirrors: Vec::new(), tell: Box::new(|_| {}) };
        if road.cross(&far, &crossing, HELLO).await.is_ok() {
            self.road = Some(road);
        }
        self
    }
}

/// Стучится к серверу через публичные узлы.
pub(crate) fn knock(nodes: &[String], user: &str, password: &str, what: Knock) {
    let (nodes, beacon) = (nodes.to_vec(), Beacon::new(user, password));
    tokio::spawn(async move {
        let nodes: Vec<&str> = nodes.iter().map(String::as_str).collect();
        let sent = async { beacon?.knock(&nodes, &what).await };
        if let Err(error) = sent.await {
            tracing::info!("просьба к медиасерверу: {error:#}");
        }
    });
}

fn four(at: &[SocketAddr]) -> Vec<SocketAddrV4> {
    let four = |at: &SocketAddr| match at {
        SocketAddr::V4(at) => Some(*at),
        SocketAddr::V6(_) => None,
    };
    at.iter().filter_map(four).collect()
}

fn place_of(relay: &RelayServer, at: Vec<SocketAddrV4>) -> Place {
    Place { at, road: false, user: relay.user.clone(), password: relay.password.clone() }
}

/// Спрашивает P2Call Media, где он, и выбирает адрес получше: дома — домашний.
async fn settle(relay: &RelayServer, at: &[SocketAddr]) -> Result<Settled> {
    let at = four(at);
    if at.is_empty() {
        bail!("у медиасервера нет адреса IPv4");
    }
    let found = p2c_cast::ask(&place_of(relay, at), None, HELLO).await?;
    let mut best = found.at;
    if let Some(local) = found.local.filter(|local| *local != best) {
        let near = place_of(relay, vec![local]);
        if p2c_cast::ask(&near, None, NEAR).await.is_ok() {
            best = local;
        }
    }
    let mut places = vec![best];
    for at in [Some(found.at), found.local, found.external].into_iter().flatten() {
        if !places.contains(&at) {
            places.push(at);
        }
    }
    let relay = RelayServer { address: best.into(), ..relay.clone() };
    Ok(Settled { cast: Some(place_of(&relay, places)), relay, road: None, sure: true })
}

fn is_public(ip: Ipv4Addr) -> bool {
    let shared = ip.octets()[0] == 100 && ip.octets()[1] & 0xC0 == 64;
    !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || shared)
}

/// Что об этом показать.
#[derive(Debug, Clone, Default, Serialize)]
pub struct MediaView {
    pub host: String,
    pub always: bool,
    /// Нашёлся ли его адрес.
    pub found: bool,
}

/// Медиасервер, каким мы его знаем сейчас.
#[derive(Default)]
pub(crate) struct Media {
    server: Option<MediaServer>,
    relay: Option<RelayServer>,
    /// Где он раздаёт стримы, если умеет.
    cast: Option<Place>,
    road: Option<Arc<p2c_cast::Road>>,
    /// О каком сервере эти два поля: о своём или о назначенном владельцем базы.
    about: Option<MediaServer>,
    /// Когда узнавали адрес.
    looked: Option<Instant>,
    /// Сколько раз подряд он не ответил.
    misses: u32,
    /// Когда читали записку своего сервера и что в ней было: по ней выписываем пропуска.
    note: Option<(Instant, Option<Whereabouts>)>,
}

/// Дорога к чужому медиасерверу. Её держат соединения, которые по ней идут.
#[derive(Default)]
pub(crate) struct Visit {
    road: Weak<p2c_cast::Road>,
    failed: Option<Instant>,
}

pub(crate) type Visits = HashMap<String, Arc<tokio::sync::Mutex<Visit>>>;

impl Media {
    pub(crate) fn cast(&self) -> Option<Place> {
        self.cast.clone()
    }

    fn by_road(&self) -> bool {
        self.cast.as_ref().is_some_and(|place| place.road)
    }

    /// Записка устарела: прошло полдня или у сервера уже другой адрес.
    fn wants_note(&self) -> bool {
        if self.cast.is_none() {
            return false;
        }
        let Some((when, note)) = &self.note else { return true };
        let known = self.cast.iter().flat_map(|place| &place.at);
        let mut public = known.filter(|at| is_public(*at.ip())).peekable();
        let same = |at: &SocketAddrV4| note.as_ref().is_none_or(|n| n.external == Some(*at));
        when.elapsed() > NOTE || public.peek().is_some() && !public.any(same)
    }

    /// Дорога, если ведёт к этому серверу.
    fn road_to(&self, server: &MediaServer) -> Option<Arc<p2c_cast::Road>> {
        let same = |about: &&MediaServer| {
            (&about.host, &about.user, &about.password)
                == (&server.host, &server.user, &server.password)
        };
        self.about.as_ref().filter(same).and(self.road.clone())
    }

    /// Вход в дорогу и настоящие адреса сервера за ней.
    pub(crate) fn road(&self) -> Option<(SocketAddrV4, Vec<SocketAddrV4>)> {
        // Пока сервер доступен и так, дорога лишь доживает ради начатого разговора.
        self.road.as_ref().filter(|_| self.by_road()).map(|road| (road.door(), road.known()))
    }
}

impl Online {
    /// Ищет медиасервер заново: он мог переехать.
    pub(crate) fn look_for_media(&self) {
        self.media.lock().looked = None;
        self.roads.notify_one();
    }

    /// Сеть сменилась: домашний адрес сервера снаружи не годится, а внешний может не годиться дома.
    pub(crate) fn media_moved(&self) {
        let mut media = self.media.lock();
        let near = |relay: &mut RelayServer| match relay.address.ip() {
            IpAddr::V4(ip) => !is_public(ip),
            IpAddr::V6(_) => false,
        };
        // Другой TURN сам о себе не расскажет, и его адрес остаётся из ссылки.
        if media.cast.is_some() {
            media.relay.take_if(near);
        }
        if let Some(road) = &media.road {
            road.doubt();
        }
        media.misses = 0;
        drop(media);
        // Соединения через чужие серверы проверят себя сами и придут по новой дороге.
        self.visits.lock().clear();
        self.look_for_media();
    }

    /// Временный пропуск на наш сервер. Срок у него — день-другой, а ссылку по нему не узнать.
    fn pass(&self) -> Option<GuestPass> {
        let media = self.media.lock();
        let (server, cast) = (media.server.as_ref()?, media.cast.as_ref()?);
        let note = media.note.as_ref().and_then(|(_, note)| note.as_ref());
        let known = || cast.at.iter().find(|at| is_public(*at.ip())).copied();
        let at = note.and_then(|note| note.external).or_else(known)?;
        let day = now().unsigned_abs() / 86_400_000;
        let (user, password) = p2c_cast::guest_login(&server.user, &server.password, day);
        let (six, hard) = note.map(|note| (note.six, note.hard)).unwrap_or_default();
        Some(GuestPass { user, password, at, six, hard })
    }

    /// Медиасервер, которым пользуемся: свой важнее того, что назначил владелец базы.
    fn media_server(&self) -> Option<MediaServer> {
        let own = self.media.lock().server.clone();
        own.or_else(|| {
            let RelayServer { address, user, password } =
                self.ice.read().iter().find_map(relay_of)?;
            Some(MediaServer { host: address.to_string(), user, password, always: false })
        })
    }

    /// Есть ли посредник: свой медиасервер или тот, что назначил владелец базы.
    pub(crate) fn has_relay(&self) -> bool {
        self.plan(Vec::new(), true).relay.is_some()
    }

    /// Медиасервера точно нет, а не просто ещё не нашли.
    pub(crate) fn lacks_relay(&self) -> bool {
        let own = self.media.lock().server.is_some();
        self.ice_known.load(Ordering::Relaxed) && !own && !self.has_relay()
    }

    /// Как искать дорогу; `open` — можно ли собеседнику видеть наш адрес.
    pub(crate) fn plan(&self, stun: Vec<SocketAddr>, open: bool) -> Plan {
        let media = self.media.lock();
        let only_relay = !open || media.server.as_ref().is_some_and(|server| server.always);
        // Свой сервер важнее того, что назначил владелец базы.
        let relay = match &media.server {
            Some(_) => media.relay.clone(),
            None => self.ice.read().iter().find_map(relay_of).map(|given| {
                // Его могли найти и по другому адресу: например, по домашнему.
                let same = |found: &&RelayServer| {
                    (&found.user, &found.password) == (&given.user, &given.password)
                };
                media.relay.as_ref().filter(same).cloned().unwrap_or(given)
            }),
        };
        Plan { stun, relay, only_relay, guest: None }
    }

    /// Посредники для движка звонков и можно ли ему искать прямой путь.
    fn detours(&self, device: &str, open: bool) -> (Vec<IceServer>, bool) {
        let plan = self.plan(Vec::new(), open);
        let mut servers = Vec::new();
        if let Some(relay) = plan.relay {
            let login = (relay.user, relay.password);
            servers.push(ice(relay.address, login));
        }
        if let Some(road) = self.mail.lock().roads.get(device) {
            let bridge = &road.bridge;
            servers.push(ice(bridge.address, (bridge.user.clone(), bridge.password.clone())));
        }
        (servers, !plan.only_relay)
    }
}

fn ice(address: SocketAddr, login: (String, String)) -> IceServer {
    let ip = address.ip().to_string();
    let (ipv4, ipv6) = if address.is_ipv4() { (ip, String::new()) } else { (String::new(), ip) };
    IceServer { ipv4, ipv6, port: address.port(), login: Some(login), tcp: false }
}

fn relay_of(server: &IceServer) -> Option<RelayServer> {
    let (user, password) = server.login.clone().filter(|_| !server.tcp)?;
    let mut ips = [&server.ipv4, &server.ipv6].into_iter();
    let ip: IpAddr = ips.find_map(|ip| ip.parse().ok())?;
    Some(RelayServer { address: SocketAddr::new(ip, server.port), user, password })
}

/// Соединение на время разговора.
pub(crate) struct Road {
    pub user: String,
    pub bridge: Bridge,
}

impl Core {
    /// С какими устройствами идёт разговор: к каждому нужна дорога, а остальные закрываем.
    pub(crate) fn set_roads(
        self: &Arc<Self>,
        online: &Arc<Online>,
        wanted: &BTreeMap<String, String>,
    ) {
        let Some(own) = online.device() else { return };
        let mut mail = online.mail.lock();
        let known = mail.roads.len() == wanted.len()
            && wanted.keys().all(|device| mail.roads.contains_key(device));
        if known {
            return;
        }
        let gone: Vec<String> =
            mail.roads.keys().filter(|device| !wanted.contains_key(*device)).cloned().collect();
        gone.iter().for_each(|device| mail.close_road(device));
        for (device, user) in wanted {
            if mail.roads.contains_key(device) {
                continue;
            }
            // Адреса на мосту стороны делят по номерам устройств: так они не совпадут.
            match Bridge::open(own < *device) {
                Ok(bridge) => {
                    mail.roads.insert(device.clone(), Road { user: user.clone(), bridge });
                    mail.join(device);
                }
                Err(error) => tracing::warn!("мост для звонка: {error:#}"),
            }
        }
        online.roads.notify_one();
    }

    /// Держит дороги для звонков и помнит адрес медиасервера.
    pub(crate) fn keep_roads(
        self: &Arc<Self>,
        online: &Arc<Online>,
    ) -> tokio::task::JoinHandle<()> {
        online.media.lock().server = self.account(online, |account| account.media.clone());
        let (core, session) = (Arc::downgrade(self), Arc::downgrade(online));
        let bell = online.roads.clone();
        tokio::spawn(async move {
            let mut pause = Duration::ZERO;
            loop {
                let _ = tokio::time::timeout(pause, bell.notified()).await;
                let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) else {
                    return;
                };
                let look = core.find_media(&online).await;
                let roads = core.build_roads(&online).unwrap_or_else(|error| {
                    tracing::info!("дорога для звонка: {error:#}");
                    AGAIN
                });
                pause = look.min(roads).max(Duration::from_millis(200));
            }
        })
    }

    async fn find_media(self: &Arc<Self>, online: &Arc<Online>) -> Duration {
        let Some(server) = online.media_server() else { return QUIET };
        let (since, seen, wait, old) = {
            let mut media = online.media.lock();
            if media.about.as_ref() != Some(&server) {
                *media = Media { server: media.server.take(), ..Media::default() };
                media.about = Some(server.clone());
            }
            let seen = match (&media.road, &media.cast) {
                (Some(road), _) => road.known(),
                (None, Some(place)) => place.at.clone(),
                (None, None) => Vec::new(),
            };
            let wait = match media.misses {
                0 => FRESH,
                misses => (AGAIN * 2u32.pow(misses.min(6))).min(FRESH),
            };
            (media.looked.map(|when| when.elapsed()), seen, wait, media.road.clone())
        };
        if let Some(left) = since.and_then(|since| wait.checked_sub(since)) {
            return left;
        }
        // Дорога цела, а посредник за ней тот же — искать нечего.
        let found = match old {
            Some(road) if road.alive() && online.media.lock().by_road() => Ok(server.along(road)),
            old => server.settle(self, online, &seen, old).await,
        };
        let mut media = online.media.lock();
        // Пока искали, сервер могли сменить.
        if media.about.as_ref() != Some(&server) {
            return Duration::ZERO;
        }
        media.looked = Some(Instant::now());
        let sure = match found {
            Ok(Settled { relay, cast, road, sure }) => {
                // Где его видели, помним и тогда, когда он молчит: он может вернуться туда же.
                if sure {
                    (media.cast, media.road) = (cast, road);
                }
                let news = media.relay.replace(relay).is_none();
                if news {
                    drop(media);
                    online.mailbox.notify_one();
                    self.touch();
                    media = online.media.lock();
                }
                sure
            }
            Err(error) => {
                tracing::info!("медиасервер: {}", p2c_net::explain(&error));
                false
            }
        };
        media.misses = if sure { 0 } else { media.misses + 1 };
        drop(media);
        self.refresh_note(online);
        if sure { FRESH } else { AGAIN }
    }

    /// Перечитывает записку своего сервера, если пора: снаружи он виден иначе, чем из дома.
    fn refresh_note(self: &Arc<Self>, online: &Arc<Online>) {
        let mut media = online.media.lock();
        let Some(server) = media.server.clone().filter(|_| media.wants_note()) else { return };
        let was = media.note.take().and_then(|(_, note)| note);
        media.note = Some((Instant::now(), was));
        let (core, online) = (self.clone(), online.clone());
        tokio::spawn(async move { core.read_note(&online, server).await });
    }

    async fn read_note(&self, online: &Online, server: MediaServer) {
        let nodes: Vec<&str> = self.options.nodes.iter().map(String::as_str).collect();
        let Ok(beacon) = Beacon::new(&server.user, &server.password) else { return };
        let Some(note) = beacon.look(&nodes).await else { return };
        let mut media = online.media.lock();
        if media.server.as_ref() == Some(&server) {
            media.note = Some((Instant::now(), Some(note)));
        }
    }

    // ---------------------------------------------------------------- в гостях

    /// Через сколько идти на сервер собеседника, если напрямую не вышло. `None` — не идти.
    pub(crate) fn visits_in(
        &self,
        online: &Online,
        device: &str,
        doors: &Doors,
    ) -> Option<Duration> {
        // Кто прячет адрес, тот и чужому серверу его не покажет.
        if !doors.is_direct() {
            return None;
        }
        if doors.has_relay() {
            // Сервер есть у обоих. Навстречу идёт кто-то один, иначе они разойдутся.
            return online.device().is_some_and(|own| own.as_str() > device).then_some(VISIT_LATE);
        }
        Some(VISIT)
    }

    /// Идёт по пропуску на сервер собеседника и отдаёт соединению место там.
    pub(crate) fn visit(
        self: &Arc<Self>,
        online: &Arc<Online>,
        guest: GuestPass,
        wait: Duration,
        detour: Detour,
    ) {
        if !(is_public(*guest.at.ip()) || matches!(self.options.near, Scope::Computer(_)))
            || guest.at.port() < 1024
        {
            return;
        }
        let (core, session) = (Arc::downgrade(self), Arc::downgrade(online));
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) else { return };
            if !detour.is_wanted() {
                return;
            }
            let come = async {
                let road = core.guest_road(&online, &guest).await?;
                let (user, password) = (guest.user.clone(), guest.password.clone());
                let place = RelayServer { address: road.door().into(), user, password };
                anyhow::Ok((Relay::open(&place).await?, road))
            };
            match come.await {
                Ok((relay, road)) => detour.open(relay, road),
                Err(error) => tracing::info!("медиасервер собеседника: {error:#}"),
            }
        });
    }

    /// Дорога к одному серверу одна, сколько бы соединений её ни ждало.
    async fn guest_road(&self, online: &Online, guest: &GuestPass) -> Result<Arc<p2c_cast::Road>> {
        let visit = {
            let mut visits = online.visits.lock();
            if visits.len() > MAX_VISITS {
                visits.retain(|_, visit| Arc::strong_count(visit) > 1);
            }
            visits.entry(format!("{}@{}", guest.user, guest.at)).or_default().clone()
        };
        let mut visit = visit.lock().await;
        if let Some(road) = visit.road.upgrade().filter(|road| road.alive()) {
            return Ok(road);
        }
        if visit.failed.is_some_and(|when| when.elapsed() < VISIT_AGAIN) {
            bail!("недавно не ответил");
        }
        let GuestPass { user, password, at, six, hard } = guest.clone();
        let far = Far { at: vec![at], external: Some(at), six, hard };
        let (nodes, name, secret) = (self.options.nodes.clone(), user.clone(), password.clone());
        let tell = move |call: p2c_cast::Call| {
            let p2c_cast::Call { from, six, hard } = call;
            knock(&nodes, &name, &secret, Knock { from, six, hard, road: true });
        };
        let crossing = Crossing { mirrors: self.voice.stun(online), tell: Box::new(tell) };
        let road = p2c_cast::Road::open(&user, &password, &far, &crossing, CROSS, || {}).await;
        visit.failed = road.is_err().then(Instant::now);
        let road = Arc::new(road?);
        visit.road = Arc::downgrade(&road);
        Ok(road)
    }

    /// Как пробиться к медиасерверу, который стоит за роутером.
    pub(crate) fn reach_server(&self, online: &Online, place: &Place) -> Reach {
        let nodes = self.options.nodes.clone();
        let (user, password) = (place.user.clone(), place.password.clone());
        let tell = move |own: SocketAddrV4| {
            knock(&nodes, &user, &password, Knock { from: vec![own], ..Knock::default() });
        };
        Reach { mirrors: self.voice.stun(online), tell: Box::new(tell) }
    }

    fn build_roads(self: &Arc<Self>, online: &Arc<Online>) -> Result<Duration> {
        let Some(own) = online.device() else { return Ok(AGAIN) };
        let roads: Vec<(String, String)> = {
            let mail = online.mail.lock();
            mail.roads.iter().map(|(device, road)| (road.user.clone(), device.clone())).collect()
        };
        let mut next = QUIET;
        for (user, device) in roads {
            let Ok(keys) = self.trusted(online, &user) else { continue };
            let Some(key) = keys.get(&device) else { continue };
            let place = (user.as_str(), device.as_str());
            next = next.min(self.hand_over(online, &own, place, key, Lane::Media, &[])?);
        }
        Ok(next)
    }

    // ---------------------------------------------------------------- кому виден наш адрес

    /// Прямое соединение раскрывает сетевой адрес: можно ли раскрыть его этому человеку.
    pub(crate) fn shows_address(&self, online: &Online, user: &str) -> bool {
        user == online.user
            || !self.hides_address() && self.account(online, |account| account.shows_address(user))
    }

    /// Прячемся ли сразу от всех.
    pub(crate) fn hides_address(&self) -> bool {
        self.settings().hide_address
    }

    /// Выключатель «ни от кого» повернули: прежние соединения шли по прежнему правилу.
    pub(crate) fn address_rule_changed(self: &Arc<Self>) {
        let open = !self.hides_address();
        for online in self.everywhere() {
            let users: Vec<String> = self.account(&online, |account| {
                account.people.keys().filter(|user| **user != online.user).cloned().collect()
            });
            self.meet_again(&online, &users, open);
        }
    }

    /// Можно ли вообще соединиться с ним, не раскрывая адреса без разрешения.
    pub(crate) fn can_meet(&self, online: &Online, user: &str) -> bool {
        online.has_relay()
            || self.shows_address(online, user)
            || self.lent_relay(online, user).is_some()
    }

    /// Как искать дорогу к этому человеку. Все соединения начинаются отсюда.
    pub(crate) fn plan_for(&self, online: &Online, user: &str) -> Plan {
        let mut plan = online.plan(self.voice.stun(online), self.shows_address(online, user));
        if let Some((relay, hides)) = self.lent_relay(online, user)
            && (hides || plan.relay.is_none())
        {
            plan.relay = Some(relay);
        }
        Plan { guest: online.pass(), ..plan }
    }

    /// То же для движка звонков: посредники и можно ли ему искать прямой путь.
    pub(crate) fn detours_for(&self, online: &Online, device: &str) -> (Vec<IceServer>, bool) {
        // Хозяина устройства ищем у себя. Не нашли или их вдруг двое — прячемся на всякий случай.
        let owners: Vec<String> = self.account(online, |account| {
            let people = account.people.iter();
            let owners = people.filter(|(_, person)| person.devices.contains_key(device));
            owners.map(|(user, _)| user.clone()).collect()
        });
        let open = !owners.is_empty() && owners.iter().all(|user| self.shows_address(online, user));
        let (mut servers, direct) = online.detours(device, open);
        // Те, кто прячет адреса, встречаются на одном сервере, и он идёт первым.
        for user in &owners {
            if let Some((relay, _)) = self.lent_relay(online, user) {
                servers.insert(0, ice(relay.address, (relay.user, relay.password)));
            }
        }
        (servers, direct)
    }

    /// Показывать ли свой адрес участникам сервера, с которыми мы не знакомы.
    pub fn show_address(self: &Arc<Self>, base: &str, server: &str, on: bool) -> Result<()> {
        let online = self.online(base)?;
        let members = self.change_account(&online, |account| {
            account.shown_to.insert(server.to_owned(), on);
            let known = account.servers.iter().find(|known| known.id == server);
            let members = known.into_iter().flat_map(|server| &server.members);
            members.map(|member| member.id.clone()).collect::<Vec<_>>()
        })?;
        self.meet_again(&online, &members, on);
        Ok(())
    }

    /// Прятать ли свой адрес от одного человека, даже знакомого.
    pub fn hide_address(self: &Arc<Self>, base: &str, user: &str, hidden: bool) -> Result<()> {
        let online = self.online(base)?;
        self.change_account(&online, |account| {
            account.people.entry(user.to_owned()).or_default().hidden = hidden;
        })?;
        self.meet_again(&online, &[user.to_owned()], !hidden);
        Ok(())
    }

    /// Правило сменилось: прежние соединения ему уже не подходят.
    pub(crate) fn meet_again(self: &Arc<Self>, online: &Arc<Online>, users: &[String], open: bool) {
        users.iter().for_each(|user| online.mail.lock().hang_up(Some(user)));
        if open {
            // Их приглашения мы до сих пор пропускали, и зовут они нас уже редко.
            self.greet(online, Some(users));
        }
        online.mailbox.notify_one();
        online.lorry.notify_one();
        online.roads.notify_one();
    }

    /// Подключает свой медиасервер, сначала проверив, что он пускает; `None` — отключает.
    pub async fn set_media(
        self: &Arc<Self>,
        base: &str,
        server: Option<MediaServer>,
    ) -> Result<()> {
        let online = self.online(base)?;
        let (relay, cast, road) = match &server {
            Some(server) => {
                // Сменилась лишь настройка — дорога остаётся.
                let old = online.media.lock().road_to(server);
                let settled = server.settle(self, &online, &[], old).await;
                let Settled { relay, cast, road, .. } =
                    settled.context("Медиасервер не подошёл")?;
                if cast.is_none() {
                    Relay::open(&relay).await.context("Медиасервер не подошёл")?;
                }
                (Some(relay), cast, road)
            }
            None => (None, None, None),
        };
        self.change_account(&online, |account| account.media.clone_from(&server))?;
        let (about, looked) = (server.clone(), Some(Instant::now()));
        *online.media.lock() =
            Media { server, relay, cast, road, about, looked, ..Media::default() };
        self.refresh_note(&online);
        // Прежние соединения шли по прежним правилам.
        online.mail.lock().hang_up(None);
        online.mailbox.notify_one();
        online.lorry.notify_one();
        online.roads.notify_one();
        self.touch();
        Ok(())
    }

    /// Меняет только то, всегда ли ходить через сервер.
    pub async fn always_media(self: &Arc<Self>, base: &str, always: bool) -> Result<()> {
        let online = self.online(base)?;
        let server = online.media.lock().server.clone().context("Медиасервера здесь нет")?;
        self.set_media(base, Some(MediaServer { always, ..server })).await
    }

    /// Для проверок: сервер пропал, но его адрес ещё помним.
    #[doc(hidden)]
    pub fn break_media(&self, base: &str) -> Result<()> {
        let online = self.online(base)?;
        if let Some(relay) = &mut online.media.lock().relay {
            relay.address.set_port(9);
        }
        online.mail.lock().hang_up(None);
        Ok(())
    }

    pub(crate) fn media_view(online: &Online) -> Option<MediaView> {
        let media = online.media.lock();
        let server = media.server.as_ref()?;
        let (host, always) = (server.host.clone(), server.always);
        Some(MediaView { host, always, found: media.relay.is_some() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_server_is_read_from_one_line() {
        let read = |text| MediaServer::parse(text, "u", "p", false);
        let full = read("turn:ann:s:e@cret@media.example:5000").unwrap();
        assert_eq!((full.host.as_str(), full.user.as_str()), ("media.example:5000", "ann"));
        assert_eq!(full.password, "s:e@cret");
        let short = read(" 192.168.1.5 ").unwrap();
        assert_eq!((short.host.as_str(), short.user.as_str()), ("192.168.1.5:3478", "u"));
        assert_eq!(read("2001:db8::1").unwrap().host, "[2001:db8::1]:3478");
        assert_eq!(read("[2001:db8::1]:99").unwrap().host, "[2001:db8::1]:99");
        assert_eq!(read("[2001:db8::1]").unwrap().host, "[2001:db8::1]:3478");
        for odd in ["", "a b", "host:port", "host:0", "https://host/x"] {
            assert!(read(odd).is_err(), "{odd}");
        }
        assert!(MediaServer::parse("host", "", "", false).is_err(), "без пароля");
    }
}
