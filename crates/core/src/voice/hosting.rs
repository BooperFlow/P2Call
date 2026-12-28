//! Стримы через свой медиасервер: стример отдаёт одну копию, а сервер раздаёт её зрителям.
//!
//! Так идут стримы в каналах, где зрителей бывает много. В личном разговоре стрим по-прежнему идёт
//! напрямую. Стример решает это, отвечая зрителю: вместо обычного соединения он присылает билет,
//! запечатанный ключом их разговора. Старая версия, телефон или человек, который прячет адрес,
//! о билете не просят, и стрим они получают как раньше.

use std::net::SocketAddrV4;

use p2c_calls::{ConnectionState, SHARED, SHARES, SMALL, VideoPacket};
use p2c_cast::{Guest, Host, HostEvent, Pair, Picture, Place as Server, Reach, Ticket, Viewer};
use p2c_cast::{NARROW, ViewerEvent};
use serde_json::json;

use super::format::UNABLE;
use super::room::{Kind, Link, Place, Room, Stage, why};
use super::share::Sharing;
use super::*;
use crate::post::{Post, post};

/// Сервер пропал или не ответил: когда пробовать снова.
const LATER: Duration = Duration::from_secs(60);
const SOON: Duration = Duration::from_secs(5);
/// Столько зрителей пускаем через сервер.
pub(super) const MAX_GUESTS: usize = 100;
/// Меньше придерживать звук нельзя: он идёт по сети неровно.
const SMOOTH: u32 = 60;

#[derive(Default)]
pub(super) enum Hosting {
    #[default]
    Off,
    /// Соединяемся с сервером; число — которая это попытка.
    Starting(u64),
    On(u64, Arc<Host>),
    Later(Instant),
    /// Канал до сервера узок: до конца стрима обходимся без него.
    Broken,
}

/// Место на раздаче.
pub(super) enum Seat {
    /// Зритель нашего стрима; `bool` — маленькой ли версии.
    Guest(Guest, Pair, bool),
    /// Мы смотрим чужой.
    Own(Viewer, Pair),
}

impl Link {
    pub(super) fn is_guest(&self) -> bool {
        matches!(self.seat, Some(Seat::Guest(..)))
    }

    /// Мы сами смотрим чужой стрим через сервер.
    pub(super) fn is_own_seat(&self) -> bool {
        matches!(self.seat, Some(Seat::Own(..)))
    }

    /// Смотрит маленькую версию нашего стрима.
    pub(super) fn is_small(&self) -> bool {
        matches!(self.seat, Some(Seat::Guest(_, _, true)))
    }
}

impl Room {
    fn channel(&self) -> bool {
        matches!(&self.talk, Some(talk) if matches!(talk.place, Place::Channel { .. }))
    }

    pub(super) fn guests(&self) -> usize {
        self.links.values().filter(|link| link.is_guest()).count()
    }

    /// Начинает раздачу, если есть через что и уже пора.
    pub(super) fn try_hosting(&mut self) {
        let ready = match self.hosting {
            Hosting::Off => true,
            Hosting::Later(when) => Instant::now() >= when,
            _ => false,
        };
        // Один звук весит мало, и медиасервер ему не нужен.
        if !SHARES || !ready || self.own_video().is_none() || !self.channel() {
            return;
        }
        if self.sharing == Sharing::Broken {
            self.hosting = Hosting::Broken;
            return;
        }
        let Some((core, home)) =
            self.voice.upgrade().and_then(|voice| Some((voice.core.upgrade()?, self.home().ok()?)))
        else {
            return;
        };
        let Some(server) = self.cast_server(&home) else {
            // Сервер мог проснуться только что: поищем его один раз за стрим.
            if matches!(self.hosting, Hosting::Off) && home.has_relay() {
                home.look_for_media();
            }
            self.hosting = Hosting::Later(Instant::now() + SOON);
            return;
        };
        let reach = core.reach_server(&home, &server);
        self.hosting = Hosting::Starting(self.raise(SHARED, server, reach, Order::Hosted));
    }

    /// Соединяется с сервером, чтобы раздавать через него `which`. Отвечает, какая это попытка.
    pub(super) fn raise(
        &mut self,
        which: LinkId,
        server: Server,
        reach: Reach,
        done: fn(u64, Result<Host>) -> Order,
    ) -> u64 {
        self.attempts += 1;
        let attempt = self.attempts;
        let (weak, keys) = (self.voice.clone(), self.calls.clone());
        tokio::spawn(async move {
            let events = weak.clone();
            let host = Host::open(server, Some(reach), move |event| match event {
                HostEvent::KeyWanted => keys.want_key(which),
                trouble => {
                    if let Some(voice) = events.upgrade() {
                        voice.tell(Order::HostTrouble(attempt, trouble));
                    }
                }
            });
            let host = host.await;
            if let Some(voice) = weak.upgrade() {
                voice.tell(done(attempt, host));
            }
        });
        attempt
    }

    /// Отдаёт серверу готовые кадры `which` и звук стрима.
    pub(super) fn plug(&self, which: LinkId, host: Arc<Host>) {
        let outlet = host.clone();
        self.calls.set_outlet(
            which,
            Some(Box::new(move |packet: VideoPacket| {
                let VideoPacket { width, height, key, time, data, .. } = packet;
                outlet.picture(Picture { width, height, key, time, data });
            })),
        );
        if let Some(voice) = self.voice.upgrade() {
            voice.hosts.lock().push((which, host));
        }
    }

    pub(super) fn unplug(&self, which: LinkId) {
        self.calls.set_outlet(which, None);
        if let Some(voice) = self.voice.upgrade() {
            voice.hosts.lock().retain(|(one, _)| *one != which);
        }
    }

    pub(super) async fn hosted(&mut self, attempt: u64, host: Result<Host>) {
        if !matches!(self.hosting, Hosting::Starting(known) if known == attempt) {
            // Стрим закончился, пока мы соединялись.
            return;
        }
        let host = match host {
            Ok(host) => Arc::new(host),
            Err(error) => {
                tracing::info!("стрим через медиасервер: {error:#}");
                self.hosting = Hosting::Later(Instant::now() + LATER);
                if let Ok(home) = self.home() {
                    // Сервер мог переехать.
                    home.look_for_media();
                }
                return;
            }
        };
        tracing::info!("стрим: раздаёт медиасервер, дома: {}", host.found().at_home());
        self.hosting = Hosting::On(attempt, host.clone());
        self.plug(SHARED, host);
        self.open_small();
        // Кто успел прийти раньше, пусть попросит стрим заново: теперь ему ответят билетом.
        let early = |link: &Link| link.kind == Kind::Show && link.able && link.seat.is_none();
        self.send_back(early).await;
    }

    pub(super) async fn send_back(&mut self, who: impl Fn(&Link) -> bool) {
        let ids: Vec<_> =
            self.links.iter().filter(|(_, link)| who(link)).map(|(id, _)| *id).collect();
        for id in ids {
            self.close(id, Some(why::RETRY)).await;
        }
    }

    pub(super) async fn host_trouble(&mut self, attempt: u64, trouble: HostEvent) {
        if self.small.is(attempt) {
            // Кому маленькая версия была нужна, тому большую сожмём отдельно.
            tracing::info!("маленькая версия стрима: {trouble:?}");
            return self.end_small().await;
        }
        if !matches!(self.hosting, Hosting::On(known, _) if known == attempt) {
            return;
        }
        tracing::info!("стрим через медиасервер: {trouble:?}, зрителей {}", self.guests());
        match trouble {
            HostEvent::Narrow if self.guests() > 1 && !self.lean => {
                self.lean = true;
                self.calls.set_lean(true);
                self.update_shared().await;
            }
            HostEvent::Narrow => self.end_hosting(Hosting::Broken).await,
            HostEvent::Gone => {
                self.end_hosting(Hosting::Later(Instant::now() + LATER)).await;
                if let Ok(home) = self.home() {
                    home.look_for_media();
                }
            }
            HostEvent::KeyWanted => {}
        }
    }

    /// Прекращает раздачу. Её зрители попросят стрим заново и получат его напрямую.
    pub(super) async fn end_hosting(&mut self, next: Hosting) {
        self.lean = false;
        let was = std::mem::replace(&mut self.hosting, next);
        if !matches!(was, Hosting::On(..)) {
            return;
        }
        self.unplug(SHARED);
        self.end_small().await;
        self.send_back(Link::is_guest).await;
    }

    /// Просить ли у этого человека стрим через сервер.
    pub(super) fn can_sit(&self, device: &str) -> bool {
        let Some(voice) = self.voice.upgrade() else { return false };
        let peer = self.talk.as_ref().and_then(|talk| talk.peers.get(device));
        self.channel() && peer.is_some_and(|peer| !peer.narrow) && voice.wants_packed().is_some()
    }

    /// Отвечает зрителю билетом. `None` — через сервер ему нельзя.
    pub(super) fn seat(
        &mut self,
        device: &str,
        name: &str,
        key: &[u8],
        small: bool,
    ) -> Option<(Seat, String)> {
        let host = self.host(small)?;
        if self.guests() >= MAX_GUESTS || !host.alive() {
            return None;
        }
        let core = self.core().ok()?;
        let talk = self.talk.as_ref()?;
        let user = &talk.peers.get(device)?.user;
        // Домашний сервер выдал бы наш адрес тому, от кого мы его прячем.
        if host.found().at_home() && !core.shows_address(&talk.online, user) {
            return None;
        }
        let pair = Pair::new(key);
        let (guest, ticket) = host.admit(pair.clone());
        match pair.seal(&format!("ticket/{name}"), &ticket) {
            Ok(sealed) => Some((Seat::Guest(guest, pair, small), sealed)),
            Err(error) => {
                tracing::warn!("билет на стрим: {error:#}");
                host.dismiss(guest);
                None
            }
        }
    }

    /// Кто раздаёт большую или маленькую версию нашего стрима.
    fn host(&self, small: bool) -> Option<&Arc<Host>> {
        match &self.hosting {
            _ if small => self.small.host(),
            Hosting::On(_, host) => Some(host),
            _ => None,
        }
    }

    pub(super) fn dismiss(&self, seat: &Seat) {
        if let Seat::Guest(guest, _, small) = seat
            && let Some(host) = self.host(*small)
        {
            host.dismiss(*guest);
        }
    }

    /// Нам прислали билет.
    pub(super) fn sit(&mut self, id: LinkId, key: &[u8], sealed: &str) -> Result<()> {
        let voice = self.voice.upgrade().context("приложение закрывается")?;
        let (core, home) = (self.core()?, self.home()?);
        let trusted = home.trusted_servers();
        let link = self.links.get_mut(&id).context("соединение уже закрыто")?;
        let peer = self.talk.as_ref().and_then(|talk| talk.peers.get(&link.device));
        let hidden = peer.is_none_or(|peer| core.plan_for(&home, &peer.user).only_relay);
        let pair = Pair::new(key);
        let mut ticket: Ticket = pair.open(&format!("ticket/{}", link.name), sealed)?;
        // Сервер стримера увидел бы наш адрес, а стоять он может у стримера дома. От кого мы
        // прячемся, у того смотрим только через сервер, которому доверяем и сами.
        if hidden && !ticket.only(&trusted) {
            bail!("чужому медиасерверу адрес не показываем");
        }
        for (door, known) in home.lent_roads().into_iter().chain(home.media.lock().road()) {
            ticket.through(door, &known);
        }
        let reach = Reach {
            mirrors: if hidden { Vec::new() } else { voice.stun(&home) },
            tell: {
                let (voice, link) = (self.voice.clone(), id);
                Box::new(move |at| {
                    if let Some(voice) = voice.upgrade() {
                        voice.tell(Order::Reach(link, at));
                    }
                })
            },
        };
        let delay = voice.wants_packed().unwrap_or(0).max(SMOOTH);
        voice.audio.mixer().set_delay(id, delay);
        let weak = self.voice.clone();
        let viewer = Viewer::start(ticket, pair.clone(), reach, move |event| {
            let Some(voice) = weak.upgrade() else { return };
            match event {
                ViewerEvent::Picture(Picture { width, height, key, time, data }, due) => {
                    let (link, plain, due) = (id, true, Some(due.into_std()));
                    let packet = VideoPacket { link, width, height, key, time, plain, due, data };
                    voice.packets.store(packet);
                }
                ViewerEvent::Empty(empty) => voice.packets.empty(id, empty),
                ViewerEvent::Sound(samples) => voice.audio.mixer().push(id, &samples),
                ViewerEvent::Up => {
                    let state = ConnectionState::Connected;
                    voice.tell(Order::Engine(EngineEvent::Connection { link: id, state }));
                }
                ViewerEvent::Failed(why) => voice.tell(Order::Unseated(id, why)),
            }
        })?;
        (link.packed, link.seat) = (true, Some(Seat::Own(viewer, pair)));
        Ok(())
    }

    /// Через сервер не вышло: просим стрим напрямую.
    pub(super) async fn unseated(&mut self, id: LinkId, why: &str) {
        let Some(link) = self.links.get(&id) else { return };
        tracing::info!("стрим через медиасервер: {why}");
        let device = link.device.clone();
        self.close(id, Some(why::RETRY)).await;
        if let Some(peer) = self.talk.as_mut().and_then(|talk| talk.peers.get_mut(&device)) {
            // Большая версия не прошла — попробуем маленькую, и только потом напрямую.
            let smaller = why == NARROW && !peer.small;
            if why != UNABLE {
                (peer.small, peer.narrow) = (peer.small || smaller, !smaller);
            }
            peer.watch_retry = Instant::now();
        }
        self.start_watching();
    }

    /// Сервер за роутером: просим стримера, чтобы сервер написал нам первым.
    pub(super) fn ask_reach(&self, id: LinkId, at: SocketAddrV4) -> Result<()> {
        let Some(link) = self.links.get(&id) else { return Ok(()) };
        let Some(Seat::Own(_, pair)) = &link.seat else { return Ok(()) };
        let sealed = pair.seal(&format!("reach/{}", link.name), &vec![at])?;
        let body = json!({ "t": "reach", "link": link.name, "box": sealed });
        post(&self.home()?, &link.device, Post::Other(body));
        Ok(())
    }

    pub(super) fn on_reach(&self, id: LinkId, sealed: &str) -> Result<()> {
        let Some(link) = self.links.get(&id) else { return Ok(()) };
        if let Some(Seat::Guest(_, pair, small)) = &link.seat
            && let Some(host) = self.host(*small)
        {
            host.call(pair.open(&format!("reach/{}", link.name), sealed)?);
        }
        Ok(())
    }

    /// Зритель через сервер исчез вместе с разговором: сам он об этом уже не скажет.
    pub(super) async fn check_guests(&mut self) {
        let talking: HashSet<String> = self
            .up(Kind::Voice)
            .iter()
            .filter_map(|id| Some(self.links.get(id)?.device.clone()))
            .collect();
        self.send_back(|link| link.is_guest() && !talking.contains(&link.device)).await;
    }

    /// Соединения, которым кадры и звук отдаёт движок звонков.
    pub(super) fn directly(&self, kind: Kind) -> Vec<LinkId> {
        let links = self.links.iter().filter(|(_, l)| l.kind == kind && l.up() && l.seat.is_none());
        links.map(|(id, _)| *id).collect()
    }

    /// Кто раздаст наш стрим: свой сервер, а в группе — тот, что дал её владелец.
    pub(super) fn cast_server(&self, home: &Online) -> Option<Server> {
        let own = home.media.lock().cast();
        let Some(Place::Channel { server, .. }) = self.talk.as_ref().map(|talk| &talk.place) else {
            return own;
        };
        match home.lent_cast(server) {
            // Там, где адреса прячут, свой сервер выдал бы нас.
            Some((lent, true)) => Some(lent),
            lent => own.or(lent.map(|(lent, _)| lent)),
        }
    }

    /// Кому отдавать кадры экрана.
    pub(super) fn screens(&self) -> Vec<LinkId> {
        let mut links = if self.shared() { vec![SHARED] } else { self.directly(Kind::Show) };
        links.extend(self.small.shared().then_some(SMALL));
        links
    }

    /// Соединение готово к новым дорожкам: оно открыто и ведёт его движок.
    pub(super) fn takes_tracks(link: &Link) -> bool {
        link.seat.is_none() && !matches!(link.stage, Stage::Offered { .. })
    }
}

impl Online {
    /// Адреса медиасерверов, которыми мы и так пользуемся: своего и назначенного владельцем базы.
    fn trusted_servers(&self) -> Vec<SocketAddrV4> {
        let mut known = self.media.lock().cast().map(|server| server.at).unwrap_or_default();
        // Серверу группы мы доверились, когда в неё вступили.
        known.extend(self.lent_roads().into_iter().flat_map(|(_, real)| real));
        known.extend(self.media.lock().road().into_iter().flat_map(|(_, real)| real));
        if let Some(SocketAddr::V4(at)) = self.plan(Vec::new(), true).relay.map(|r| r.address) {
            known.push(at);
        }
        known
    }
}
