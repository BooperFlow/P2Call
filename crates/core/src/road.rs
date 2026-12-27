//! Дороги для звонков и свой медиасервер.
//!
//! Движок звонков ищет путь к собеседнику сам, но трудные сети ему не по силам. Поэтому на время
//! разговора к каждому собеседнику ведёт ещё и прямое соединение, такое же, как для писем, и
//! движок пользуется им, если его собственный путь не нашёлся.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use p2c_calls::IceServer;
use p2c_direct::{Bridge, Plan, Relay, RelayServer};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use crate::core::{Core, Online};
use crate::mail::Lane;

const QUIET: Duration = Duration::from_secs(3600);
/// Домашний сервер может сменить адрес, поэтому имя время от времени узнаём заново.
const FRESH: Duration = Duration::from_secs(600);
const AGAIN: Duration = Duration::from_secs(10);
const PORT: u16 = 3478;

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

    async fn find(&self) -> Result<RelayServer> {
        let found = tokio::net::lookup_host(&self.host);
        let found = tokio::time::timeout(Duration::from_secs(5), found).await;
        let found: Vec<_> = found.context("Адрес медиасервера не нашёлся")??.collect();
        // Собеседники чаще доступны по IPv4, и место на сервере просим такое же.
        let address = found.iter().find(|address| address.is_ipv4()).or(found.first());
        Ok(RelayServer {
            address: *address.context("Адрес медиасервера не нашёлся")?,
            user: self.user.clone(),
            password: self.password.clone(),
        })
    }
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
    /// Когда узнавали адрес.
    looked: Option<Instant>,
}

impl Online {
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
            None => self.ice.read().iter().find_map(relay_of),
        };
        Plan { stun, relay, only_relay }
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

    async fn find_media(&self, online: &Online) -> Duration {
        let (server, since) = {
            let media = online.media.lock();
            (media.server.clone(), media.looked.map(|when| when.elapsed()))
        };
        let Some(server) = server else { return QUIET };
        let fresh = if online.media.lock().relay.is_some() { FRESH } else { AGAIN };
        if let Some(left) = since.and_then(|since| fresh.checked_sub(since)) {
            return left;
        }
        let found = server.find().await;
        let mut media = online.media.lock();
        // Пока искали, сервер могли сменить.
        if media.server.as_ref() != Some(&server) {
            return Duration::ZERO;
        }
        media.looked = Some(Instant::now());
        match found {
            Ok(relay) => {
                let news = media.relay.replace(relay).is_none();
                drop(media);
                if news {
                    self.touch();
                }
                FRESH
            }
            Err(error) => {
                tracing::info!("медиасервер: {}", p2c_net::explain(&error));
                AGAIN
            }
        }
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
        online.has_relay() || self.shows_address(online, user)
    }

    /// Как искать дорогу к этому человеку. Все соединения начинаются отсюда.
    pub(crate) fn plan_for(&self, online: &Online, user: &str) -> Plan {
        online.plan(self.voice.stun(online), self.shows_address(online, user))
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
        online.detours(device, open)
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
    fn meet_again(self: &Arc<Self>, online: &Arc<Online>, users: &[String], open: bool) {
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
    pub async fn set_media(&self, base: &str, server: Option<MediaServer>) -> Result<()> {
        let online = self.online(base)?;
        let relay = match &server {
            Some(server) => {
                let relay = server.find().await?;
                Relay::open(&relay).await.context("Медиасервер не подошёл")?;
                Some(relay)
            }
            None => None,
        };
        self.change_account(&online, |account| account.media.clone_from(&server))?;
        *online.media.lock() = Media { server, relay, looked: Some(Instant::now()) };
        // Прежние соединения шли по прежним правилам.
        online.mail.lock().hang_up(None);
        online.mailbox.notify_one();
        online.lorry.notify_one();
        online.roads.notify_one();
        self.touch();
        Ok(())
    }

    /// Меняет только то, всегда ли ходить через сервер.
    pub async fn always_media(&self, base: &str, always: bool) -> Result<()> {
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
