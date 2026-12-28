//! Жизнь без аккаунта: друзья есть, а сервера нет.
//!
//! Двое, которые познакомились, знают общий секрет. Из него и времени оба вычисляют имя места
//! встречи на публичных узлах; каждый час оно новое. Через узлы идут только запечатанные сигналы,
//! а звонки и сообщения — напрямую, той же дорогой, что и у друзей из баз.
//!
//! Имя человека — отпечаток его ключа, поэтому назваться чужим именем нельзя.

mod backup;
mod circle;
mod circles;
mod line;
mod link;
mod meet;
mod profile;

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use p2c_crypto::{
    Binding, Identity, PublicKey, Secret, decode, encode, random, safety_code, seal_hello,
};
use p2c_direct::Near;
use p2c_net::{NodeNews, Nodes, node_address};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;
use uuid::Uuid;

pub(crate) use self::circle::{Circle, CircleInvite, Lend, News};
use self::line::{Line, Note, STALE};
use self::link::Invite;
pub use self::link::picture;
use self::meet::{LIVES, Meet, Turn};
use crate::core::{Core, Online, now};
use crate::mesh::Flash;
use crate::model::*;
use crate::store::{Account, Open, Person, Store};

/// Имя, которым интерфейс зовёт эту жизнь среди баз. Адресом сервера оно быть не может.
pub const OPEN: &str = "~";

/// Как часто меняется место встречи и сколько ещё слушать соседнее: часы у всех немного разные.
const PERIOD: i64 = 3_600_000;
const OVERLAP: i64 = 600_000;
/// Для соседей по сети часы сверить не с кем, зато и лишнее имя узнавать некому.
const NEAR_PERIODS: i64 = 2;
/// Сколько ждать сигнал, который должен был прийти раньше уже пришедшего.
const GAP: Duration = Duration::from_millis(700);
/// Сколько верить адресу друга в локальной сети.
const NEAR_FRESH: Duration = Duration::from_secs(1800);
/// Как часто говорить устройствам с тем же ключом, что он работает здесь.
const CLAIM: Duration = Duration::from_secs(600);
const CLAIM_PAUSE: Duration = Duration::from_secs(3);
/// Экран «Рядом» открыт, пока интерфейс напоминает об этом.
const LOOKING: Duration = Duration::from_secs(8);
const BEACON: Duration = Duration::from_secs(2);
const GONE: Duration = Duration::from_secs(7);
const MAX_NEIGHBOURS: usize = 50;
const MAX_NEAR_MEETS: usize = 4;
const MAX_NODES: usize = 8;

/// Первый байт сообщения в локальной сети.
mod near {
    /// Место встречи и сигнал, как на узлах.
    pub const PLACE: u8 = b'P';
    /// «Я рядом»: только с открытого экрана. Имени тут нет, есть лишь одноразовый ключ.
    pub const BEACON: u8 = b'B';
    /// Имя, запечатанное для этого ключа.
    pub const HELLO: u8 = b'H';
    /// Знакомство с соседом.
    pub const MEET: u8 = b'M';
}

type Tag = [u8; 32];
type Alias = [u8; 8];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn unhex(text: &str) -> Option<Tag> {
    let byte = |at: usize| u8::from_str_radix(text.get(at..at + 2)?, 16).ok();
    let bytes: Option<Vec<u8>> = (0..64).step_by(2).map(byte).collect();
    bytes?.try_into().ok().filter(|_| text.len() == 64)
}

/// Номер человека без аккаунта.
pub(crate) fn user_id(key: &PublicKey) -> String {
    let mark = key.mark();
    let half: [u8; 16] = std::array::from_fn(|at| mark[at]);
    uuid::Builder::from_custom_bytes(half).into_uuid().to_string()
}

/// Имя прислал чужой человек: лишнее из него убираем.
fn clean_name(name: &str) -> String {
    let odd = |letter: &char| {
        letter.is_control()
            || matches!(letter, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}')
    };
    let name: String = name.chars().filter(|letter| !odd(letter)).take(40).collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() { "Без имени".to_owned() } else { name }
}

/// Узлы, о которых сказал друг: только настоящие, а не адреса внутри нашей сети.
fn friend_nodes(nodes: Vec<String>) -> Vec<String> {
    let good = nodes.iter().filter_map(|node| node_address(node).ok());
    good.filter(|node| node.starts_with("wss://")).take(MAX_NODES).collect()
}

/// Кому принадлежит место встречи.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Owner {
    Friend(String),
    /// Устройства с нашим же ключом.
    Own,
    Meet(String),
    /// Дверь группы: здесь говорят для всех её участников. Рядом — номер ключа.
    Door(String, u32),
}

/// Как идёт знакомство.
enum Route {
    /// По ссылке: где слушаем мы, где — другая сторона и на каких узлах.
    Link {
        ours: Tag,
        theirs: Tag,
        nodes: Vec<String>,
    },
    Near {
        alias: Alias,
        theirs: Alias,
        at: SocketAddr,
    },
}

struct Known {
    meet: Meet,
    route: Route,
    /// Своя ссылка, пока по ней никто не пришёл.
    link: Option<LinkView>,
}

struct Neighbourhood {
    alias: Alias,
    /// Ключ на один показ экрана: для него соседи запечатывают свои имена.
    once: Identity,
    until: Instant,
    beacon: Instant,
    around: BTreeMap<Alias, Around>,
}

struct Around {
    /// Пока пусто, человека на экране нет.
    name: Option<String>,
    at: SocketAddr,
    seen: Instant,
}

impl Neighbourhood {
    /// Соседа видно. Возвращает, изменилось ли что-то на экране, и есть ли ему место.
    fn meet(&mut self, alias: Alias, at: SocketAddr, name: Option<String>) -> (bool, bool) {
        if alias == self.alias
            || self.around.len() >= MAX_NEIGHBOURS && !self.around.contains_key(&alias)
        {
            return (false, false);
        }
        let seen = Instant::now();
        let one = self.around.entry(alias).or_insert(Around { name: None, at, seen });
        (one.at, one.seen) = (at, seen);
        let news = name.is_some() && one.name != name;
        if news {
            one.name = name;
        }
        (news, true)
    }
}

#[derive(Default)]
struct Inside {
    lines: HashMap<String, Line>,
    places: HashMap<Tag, Owner>,
    /// Для какого часа посчитаны места.
    period: i64,
    meets: BTreeMap<String, Known>,
    looking: Option<Neighbourhood>,
    claimed: Option<Instant>,
    rounds: HashMap<String, circles::Round>,
}

/// Заявка устройства на ключ.
#[derive(Serialize, Deserialize)]
struct Claim {
    install: String,
    since: i64,
    at: i64,
}

pub(crate) struct Rendezvous {
    pub nodes: Nodes,
    near: Arc<Near>,
    store: Arc<Store>,
    usual: Vec<String>,
    own: Secret,
    /// Запуск приложения: по нему друзья отличают новые сигналы от повторов.
    run: String,
    paused: AtomicBool,
    inside: Mutex<Inside>,
    /// Есть дело: не ждать своего часа.
    bell: Notify,
    /// Запасная дорога для сигналов: через соседей.
    flashes: mpsc::UnboundedSender<Flash>,
}

impl Rendezvous {
    pub fn check(&self) -> Result<()> {
        if self.paused.load(Ordering::Relaxed) {
            bail!("Этот ключ сейчас работает на другом устройстве");
        }
        Ok(())
    }

    fn profile<T>(&self, look: impl FnOnce(&Open) -> T) -> T {
        self.store.read(|saved| look(saved.open.as_ref().unwrap_or(&Open::default())))
    }

    fn account<T>(&self, look: impl FnOnce(&Account) -> T) -> T {
        self.store.read(|saved| look(saved.accounts.get(OPEN).unwrap_or(&Account::default())))
    }

    fn own_nodes(&self) -> Vec<String> {
        self.profile(|open| open.nodes.clone()).unwrap_or_else(|| self.usual.clone())
    }

    fn name(&self) -> String {
        self.account(|account| account.me.as_ref().map(|me| me.name.clone())).unwrap_or_default()
    }

    /// Что друзья должны знать о нас.
    pub fn card(&self) -> Value {
        json!({ "name": self.name(), "nodes": self.own_nodes() })
    }

    pub fn network_changed(&self) {
        self.inside.lock().lines.values_mut().for_each(|line| line.address = None);
        self.near.refresh();
        self.nodes.reconnect();
        self.bell.notify_one();
    }

    /// Места встречи другие: состав группы или её ключ сменился.
    fn places_moved(&self) {
        self.inside.lock().period = 0;
        self.bell.notify_one();
    }

    /// Друзей стало больше или меньше: места встречи другие, а копия устарела.
    pub fn friends_changed(&self) {
        self.store.change(|saved| {
            if let Some(open) = &mut saved.open {
                open.unsaved = true;
            }
        });
        self.places_moved();
    }

    pub fn view(&self, identity: &Identity, own: &str) -> OpenView {
        let (backup, unsaved, usual) =
            self.profile(|open| (open.backup, open.unsaved, open.nodes.is_none()));
        let inside = self.inside.lock();
        let shown = inside.meets.iter().filter(|(_, known)| {
            !known.meet.is_done() && known.meet.mine != Some(false) && known.link.is_none()
        });
        let meets = shown.filter_map(|(id, Known { meet, .. })| {
            let peer = meet.peer.as_ref();
            // Кто-то взял ссылку, но ещё не представился.
            if peer.is_none() && !meet.is_first() {
                return None;
            }
            let keys = std::slice::from_ref(&identity.public);
            let code = peer.map(|peer| {
                safety_code((own, keys), (&user_id(&peer.key), std::slice::from_ref(&peer.key)))
            });
            Some(MeetView {
                id: id.clone(),
                name: peer.map(|peer| peer.name.clone()),
                code,
                near: meet.is_near(),
                came: meet.is_first(),
                asks: peer.is_some() && meet.mine.is_none(),
            })
        });
        OpenView {
            paused: self.paused.load(Ordering::Relaxed),
            link: inside.meets.values().find_map(|known| known.link.clone()),
            meets: meets.collect(),
            near: inside.looking.as_ref().map(|looking| {
                let around = looking.around.iter();
                around
                    .filter_map(|(id, one)| {
                        Some(Neighbour { id: hex(id), name: one.name.clone()? })
                    })
                    .collect()
            }),
            nodes: self
                .nodes
                .status()
                .into_iter()
                .map(|(address, ready)| NodeView { address, ready })
                .collect(),
            usual_nodes: usual,
            backup,
            unsaved,
        }
    }

    // ---------------------------------------------------------------- места встречи

    /// Пересчитывает места, если прошёл час или сменились друзья, и подписывается на них.
    fn settle(&self, own: &str) {
        let now = self.nodes.now();
        let period = now.div_euclid(PERIOD);
        let (friends, doors) = self.account(|account| {
            let friends = account.people.iter().filter(|(_, person)| person.contact);
            let friends = friends
                .filter_map(|(id, one)| Some((id.clone(), Secret::parse(&one.secret).ok()?)));
            let mut friends: Vec<(String, Secret)> = friends.collect();
            let mut doors = Vec::new();
            for (id, circle) in &account.circles {
                for (epoch, hall) in circle.halls() {
                    doors.push((Owner::Door(id.clone(), epoch), hall.door(id)));
                    if circle.closed_at.is_some() {
                        // Осталось только сказать о роспуске тем, кто о нём не слышал.
                        continue;
                    }
                    let others = circle.cards().keys().filter(|user| *user != own);
                    friends.extend(others.map(|user| (user.clone(), hall.pair(id, own, user))));
                }
            }
            (friends, doors)
        });
        let paused = self.paused.load(Ordering::Relaxed);
        let mut inside = self.inside.lock();
        if inside.period != period {
            inside.period = period;
            let mut places = HashMap::new();
            for period in period - NEAR_PERIODS..=period + NEAR_PERIODS {
                places.insert(self.own.place("own", "", period), Owner::Own);
                for (id, secret) in friends.iter().filter(|_| !paused) {
                    places.insert(secret.place("signal", own, period), Owner::Friend(id.clone()));
                }
                for (owner, secret) in doors.iter().filter(|_| !paused) {
                    places.insert(secret.place("door", "", period), owner.clone());
                }
            }
            inside.lines.retain(|id, _| friends.iter().any(|(known, _)| known == id));
            inside.places = places;
        }
        inside.places.retain(|_, owner| !matches!(owner, Owner::Meet(_)));
        let links: Vec<(Tag, Owner)> = inside
            .meets
            .iter()
            .filter_map(|(id, known)| match &known.route {
                Route::Link { ours, .. } => Some((*ours, Owner::Meet(id.clone()))),
                Route::Near { .. } => None,
            })
            .collect();
        inside.places.extend(links.iter().cloned());

        // Узлам называем только те имена, которые нужны сейчас: соседний час — лишь у границы.
        let mut periods = vec![period];
        if now.rem_euclid(PERIOD) < OVERLAP {
            periods.push(period - 1);
        } else if now.rem_euclid(PERIOD) > PERIOD - OVERLAP {
            periods.push(period + 1);
        }
        let mut tags: Vec<String> = links.iter().map(|(tag, _)| hex(tag)).collect();
        for period in periods {
            tags.push(hex(&self.own.place("own", "", period)));
            let friends = friends.iter().filter(|_| !paused);
            tags.extend(friends.map(|(_, secret)| hex(&secret.place("signal", own, period))));
            let doors = doors.iter().filter(|_| !paused);
            tags.extend(doors.map(|(_, secret)| hex(&secret.place("door", "", period))));
        }
        // Порядок не должен ничего говорить о том, чьё это место.
        tags.sort_unstable();
        self.nodes.listen(tags);
    }

    /// Отправляет другу сигнал: по локальной сети, если он там, и через узлы.
    pub async fn signal(&self, identity: &Identity, to: &str, body: &Value) -> Result<()> {
        self.check()?;
        let person = self.account(|account| account.people.get(to).cloned());
        let person = person.context("Такого друга больше нет")?;
        let key = PublicKey::parse(person.devices.get(to).context("ключ друга неизвестен")?)?;
        let at = self.nodes.now();
        let secrets = self.secrets_with(&person, &user_id(&identity.public), to);
        tracing::debug!("{}: сигнал для {to}, мест {}", user_id(&identity.public), secrets.len());
        ensure!(!secrets.is_empty(), "встречаться с этим человеком негде");
        let places = secrets.iter().map(|one| one.place("signal", to, at.div_euclid(PERIOD)));
        let places: Vec<Tag> = places.collect();
        let (n, address) = {
            let mut inside = self.inside.lock();
            let line = inside.lines.entry(to.to_owned()).or_default();
            line.address.take_if(|(_, heard)| heard.elapsed() > NEAR_FRESH);
            (line.number(), line.address.map(|(address, _)| address))
        };
        let note = Note { run: self.run.clone(), n, at, body: body.clone() };
        let from = user_id(&identity.public);
        let (note, hello) = (serde_json::to_vec(&note)?, body["hi"] == true);
        let mut result = Ok(());
        for place in &places {
            let sealed = seal(identity, &key, place, (&from, to), &note)?;
            result = self.put(place, &sealed, address, hello, &person.nodes).await;
        }
        result
    }

    /// Кладёт запечатанное на место встречи: в локальной сети и на узлах.
    async fn put(
        &self,
        place: &Tag,
        sealed: &[u8],
        address: Option<SocketAddr>,
        hello: bool,
        nodes: &[String],
    ) -> Result<()> {
        // Узлы могут не работать, а цепочка соседей — дотянуться.
        let (seen, data) = (hex(place), encode(sealed));
        let _ = self.flashes.send(Flash { place: seen, data, hops: u8::MAX });

        let ready = self.nodes.is_ready();
        let mut heard = Ok(());
        if address.is_some() {
            heard = self.say_near(place, sealed, address);
        }
        // Пока адреса нет, всю сеть зовём, только если иначе никак или чтобы найти друг друга.
        if !ready || address.is_none() && hello {
            heard = self.say_near(place, sealed, None);
        }
        if !ready && heard.is_ok() {
            // Ждать узлы незачем, но если связь вот-вот появится, сигнал уйдёт и туда.
            return Ok(());
        }
        let far = self.nodes.publish(&hex(place), &encode(sealed), nodes).await;
        if address.is_some() { Ok(()) } else { far }
    }

    fn say_near(&self, place: &Tag, data: &[u8], to: Option<SocketAddr>) -> Result<()> {
        self.near.send(&[&[near::PLACE], &place[..], data].concat(), to)
    }

    /// Говорит устройствам с этим же ключом, что он работает здесь.
    async fn claim(&self, identity: &Identity) -> Result<()> {
        let at = self.nodes.now();
        let claim =
            self.profile(|open| Claim { install: open.install.clone(), since: open.since, at });
        let place = self.own.place("own", "", at.div_euclid(PERIOD));
        let data = serde_json::to_vec(&claim)?;
        let sealed = seal(identity, &identity.public, &place, ("own", "own"), &data)?;
        let _ = self.say_near(&place, &sealed, None);
        self.nodes.publish(&hex(&place), &encode(&sealed), &[]).await
    }
}

fn seal(
    identity: &Identity,
    to: &PublicKey,
    place: &Tag,
    (from, addressee): (&str, &str),
    data: &[u8],
) -> Result<Vec<u8>> {
    let id = Uuid::new_v4();
    let binding = Binding {
        id: &id.to_string(),
        place: &hex(place),
        from_device: from,
        to_device: addressee,
    };
    Ok([id.as_bytes(), &identity.seal_signal(to, binding, data)?[..]].concat())
}

fn unseal(
    identity: &Identity,
    from_key: &PublicKey,
    place: &Tag,
    (from, addressee): (&str, &str),
    sealed: &[u8],
) -> Result<Vec<u8>> {
    let (id, sealed) = sealed.split_first_chunk::<16>().context("сигнал обрезан")?;
    let binding = Binding {
        id: &Uuid::from_bytes(*id).to_string(),
        place: &hex(place),
        from_device: from,
        to_device: addressee,
    };
    identity.open_signal(from_key, binding, sealed)
}

type Heard = mpsc::Receiver<(SocketAddr, Vec<u8>)>;

impl Core {
    pub(crate) fn rendezvous(&self) -> Result<(Arc<Online>, Arc<Rendezvous>)> {
        let online = self.online(OPEN).context("Сначала выберите имя в разделе «Без аккаунта»")?;
        let open = online.open().context("это не база")?.clone();
        Ok((online, open))
    }

    /// Ведёт жизнь без аккаунта: слушает узлы и сеть, меняет места встречи, повторяет несказанное.
    fn keep_open(
        self: &Arc<Self>,
        online: &Arc<Online>,
        mut nodes: mpsc::UnboundedReceiver<NodeNews>,
        mut heard: Heard,
    ) -> tokio::task::JoinHandle<()> {
        let (core, session) = (Arc::downgrade(self), Arc::downgrade(online));
        let open = online.open().cloned();
        tokio::spawn(async move {
            let Some(open) = open else { return };
            let mut wake = Instant::now();
            loop {
                enum Got {
                    Node(NodeNews),
                    Near(SocketAddr, Vec<u8>),
                    Time,
                }
                let got = tokio::select! {
                    Some(news) = nodes.recv() => Got::Node(news),
                    Some((from, data)) = heard.recv() => Got::Near(from, data),
                    () = open.bell.notified() => Got::Time,
                    () = tokio::time::sleep_until(wake) => Got::Time,
                };
                let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) else {
                    return;
                };
                match got {
                    Got::Node(NodeNews::Event { tag, content }) => {
                        if let (Some(tag), Ok(data)) = (unhex(&tag), decode(&content)) {
                            core.on_place(&online, &open, tag, &data, None).await;
                        }
                    }
                    Got::Node(NodeNews::Ready) => {
                        core.open_connected(&online, &open);
                        // Друзья должны узнать, что мы вернулись, а устройства с тем же ключом —
                        // что он занят. Узлы подключаются по одному, и хватит одного раза на всех.
                        let first = open.nodes.status().iter().filter(|(_, r)| *r).count() == 1;
                        if first && open.check().is_ok() {
                            core.back_online(&online);
                            core.greet(&online, None);
                            online.mailbox.notify_one();
                        }
                        if first {
                            let mut inside = open.inside.lock();
                            inside.claimed = None;
                            // Что сказали без узла, того дальние участники не слышали.
                            inside.rounds.values_mut().for_each(circles::Round::again);
                            drop(inside);
                            wake = Instant::now();
                        }
                    }
                    Got::Node(NodeNews::Lost) => core.open_connected(&online, &open),
                    Got::Near(from, data) => core.on_near(&online, &open, from, &data).await,
                    Got::Time => wake = core.open_chores(&online, &open),
                }
            }
        })
    }

    fn open_connected(&self, online: &Online, open: &Rendezvous) {
        *online.connected.lock() = open.nodes.is_ready() || open.near.is_ready();
        self.touch();
    }

    /// Всё, что делается по часам. Возвращает, когда зайти снова.
    fn open_chores(self: &Arc<Self>, online: &Arc<Online>, open: &Arc<Rendezvous>) -> Instant {
        let now = Instant::now();
        let mut wake = now + Duration::from_secs(120);
        let connected = open.nodes.is_ready() || open.near.is_ready();
        if *online.connected.lock() != connected {
            self.open_connected(online, open);
        }

        // Знакомства: просроченные забываем, остальным повторяем сказанное.
        let (mut expired, mut say) = (Vec::new(), Vec::new());
        {
            let mut inside = open.inside.lock();
            inside.meets.retain(|_, known| {
                let alive = known.meet.expires > now;
                if !alive {
                    let failed = known.meet.is_first() && !known.meet.is_done();
                    expired.push(failed && known.meet.mine != Some(false));
                }
                alive
            });
            for known in inside.meets.values_mut() {
                let (words, again) = known.meet.due();
                wake = wake.min(again).min(known.meet.expires);
                say.extend(words.into_iter().map(|word| (destination(&known.route), word)));
            }
        }
        for failed in &expired {
            if *failed {
                self.notice(true, "Познакомиться не вышло: ссылку уже использовали, её срок истёк или друг не в сети");
            }
        }

        // «Рядом»: пока экран открыт, показываемся сами и забываем ушедших.
        let mut beacon = None;
        let mut moved = !expired.is_empty();
        {
            let mut inside = open.inside.lock();
            if inside.looking.take_if(|looking| looking.until <= now).is_some() {
                moved = true;
            }
            if let Some(looking) = &mut inside.looking {
                let before = looking.around.len();
                looking.around.retain(|_, one| one.seen.elapsed() < GONE);
                moved |= looking.around.len() != before;
                if looking.beacon <= now {
                    looking.beacon = now + BEACON;
                    beacon = Some((looking.alias, looking.once.public.clone()));
                }
                wake = wake.min(looking.beacon);
            }
        }
        if let Some((alias, once)) = beacon {
            let word = [&[near::BEACON], &alias[..], once.as_bytes()].concat();
            let _ = open.near.send(&word, None);
        }

        open.settle(&online.user);
        wake = wake.min(self.circle_chores(online, open));
        if !say.is_empty() {
            let open = open.clone();
            tokio::spawn(async move {
                for (to, word) in say {
                    open.say(to, &word).await;
                }
            });
        }
        let claim = {
            let mut inside = open.inside.lock();
            let due = inside.claimed.is_none_or(|at| at.elapsed() >= CLAIM);
            if due && open.check().is_ok() {
                inside.claimed = Some(now);
            }
            due && open.check().is_ok()
        };
        if claim {
            self.claim_key(online, open);
        }
        if moved {
            self.touch();
        }
        wake
    }

    fn claim_key(&self, online: &Arc<Online>, open: &Arc<Rendezvous>) {
        let (online, open) = (online.clone(), open.clone());
        tokio::spawn(async move {
            if let Err(error) = open.claim(&online.identity).await {
                tracing::info!("заявка на ключ: {error:#}");
            }
        });
    }

    /// Что-то пришло на одно из наших мест встречи. `near` — из локальной сети.
    pub(crate) async fn on_place(
        self: &Arc<Self>,
        online: &Arc<Online>,
        open: &Arc<Rendezvous>,
        tag: Tag,
        data: &[u8],
        near: Option<SocketAddr>,
    ) {
        let owner = open.inside.lock().places.get(&tag).cloned();
        let result = match owner {
            None => return,
            Some(Owner::Own) => self.on_claim(online, open, &tag, data),
            Some(Owner::Meet(id)) => self.on_meet(online, open, &id, data),
            Some(Owner::Door(id, epoch)) => self.on_door(online, open, (&id, epoch), &tag, data),
            Some(Owner::Friend(user)) => {
                self.on_friend(online, open, &user, (&tag, data), near).await
            }
        };
        if let Err(error) = result {
            tracing::info!("место встречи: {error:#}");
        }
    }

    async fn on_friend(
        self: &Arc<Self>,
        online: &Arc<Online>,
        open: &Arc<Rendezvous>,
        user: &str,
        (tag, data): (&Tag, &[u8]),
        near: Option<SocketAddr>,
    ) -> Result<()> {
        let person = self.person(online, user).context("друга больше нет")?;
        if person.blocked {
            return Ok(());
        }
        let key = PublicKey::parse(person.devices.get(user).context("нет ключа")?)?;
        let note = unseal(&online.identity, &key, tag, (user, &online.user), data)?;
        let note: Note = serde_json::from_slice(&note)?;
        let hello = note.body["hi"] == true;
        let (ready, waiting, found, met) = {
            let mut inside = open.inside.lock();
            let line = inside.lines.entry(user.to_owned()).or_default();
            let ready = line.accept(note, open.nodes.now());
            tracing::debug!("{}: сигнал от {user}, годных {}", online.user, ready.len());
            let mut found = false;
            if let Some(from) = near.filter(|_| !ready.is_empty() || line.is_waiting()) {
                found = line.address.replace((from, Instant::now())).is_none();
            }
            let waiting = line.is_waiting();
            // Раз друг пишет как друг, знакомство состоялось у обоих.
            let before = inside.meets.len();
            inside.meets.retain(|_, known| {
                let same = known.meet.peer.as_ref().is_some_and(|peer| peer.key == key);
                !(same && known.meet.is_done())
            });
            (ready, waiting, found, before != inside.meets.len())
        };
        if hello && !ready.is_empty() && (found || met) {
            // Чтобы и он знал, где нас искать, и что мы его услышали.
            self.greet(online, Some(&[user.to_owned()]));
        }
        for body in ready {
            self.hand_signal(online, user, body).await;
        }
        if waiting {
            let (core, online) = (Arc::downgrade(self), Arc::downgrade(online));
            let (open, user) = (open.clone(), user.to_owned());
            tokio::spawn(async move {
                tokio::time::sleep(GAP).await;
                let (Some(core), Some(online)) = (core.upgrade(), online.upgrade()) else { return };
                let late = open.inside.lock().lines.get_mut(&user).map(Line::flush);
                for body in late.unwrap_or_default() {
                    core.hand_signal(&online, &user, body).await;
                }
            });
        }
        Ok(())
    }

    /// Дальше сигнал идёт той же дорогой, что и сигнал из базы.
    async fn hand_signal(self: &Arc<Self>, online: &Arc<Online>, user: &str, body: Value) {
        let signal = json!({ "to": online.user, "from": user, "device": user, "body": body });
        self.on_signal(online, signal).await;
    }

    /// Друг сказал, как его теперь зовут и какие узлы он слушает.
    pub(crate) fn on_card(&self, online: &Online, user: &str, card: &Value) {
        let name = clean_name(card["name"].as_str().unwrap_or_default());
        let nodes =
            serde_json::from_value(card["nodes"].clone()).map(friend_nodes).unwrap_or_default();
        let same = |person: &Person| person.name == name && person.nodes == nodes;
        if self.person(online, user).is_none_or(|person| same(&person)) {
            return;
        }
        let _ = self.change_account(online, |account| {
            if let Some(person) = account.people.get_mut(user) {
                (person.name, person.nodes) = (name, nodes);
            }
        });
    }

    // ---------------------------------------------------------------- один ключ — одно устройство

    fn on_claim(
        self: &Arc<Self>,
        online: &Arc<Online>,
        open: &Arc<Rendezvous>,
        tag: &Tag,
        data: &[u8],
    ) -> Result<()> {
        let claim = unseal(&online.identity, &online.identity.public, tag, ("own", "own"), data)?;
        let claim: Claim = serde_json::from_slice(&claim)?;
        let (install, since) = open.profile(|open| (open.install.clone(), open.since));
        if claim.install == install || (open.nodes.now() - claim.at).abs() > STALE {
            return Ok(());
        }
        if (claim.since, &claim.install) > (since, &install) {
            if open.paused.swap(true, Ordering::Relaxed) {
                return Ok(());
            }
            tracing::info!("ключ заработал на другом устройстве, здесь останавливаемся");
            open.store.change(|saved| {
                if let Some(open) = &mut saved.open {
                    open.paused = true;
                }
            });
            online.mail.lock().hang_up(None);
            {
                let mut inside = open.inside.lock();
                inside.period = 0;
                inside.meets.clear();
                inside.looking = None;
            }
            open.bell.notify_one();
            let (core, online) = (self.clone(), online.clone());
            tokio::spawn(async move { core.voice.quit(&online).await });
            self.notice(
                true,
                "Ваш ключ заработал на другом устройстве. Здесь режим без аккаунта остановлен",
            );
            self.touch();
            return Ok(());
        }
        // Тому устройству надо сказать, что ключ занят; но не чаще, чем нужно.
        let answer = {
            let mut inside = open.inside.lock();
            let due = inside.claimed.is_none_or(|at| at.elapsed() >= CLAIM_PAUSE);
            if due {
                inside.claimed = Some(Instant::now());
            }
            due
        };
        if answer && open.check().is_ok() {
            self.claim_key(online, open);
        }
        Ok(())
    }

    /// Ключ снова работает здесь, а на другом устройстве остановится.
    pub fn take_key(self: &Arc<Self>) -> Result<()> {
        let (online, open) = self.rendezvous()?;
        let at = open.nodes.now();
        self.vault()?.store.change(|saved| {
            if let Some(open) = &mut saved.open {
                open.since = at.max(open.since + 1);
                open.paused = false;
            }
        });
        open.paused.store(false, Ordering::Relaxed);
        {
            let mut inside = open.inside.lock();
            inside.period = 0;
            inside.claimed = None;
        }
        open.bell.notify_one();
        self.greet(&online, None);
        online.mailbox.notify_one();
        self.touch();
        Ok(())
    }

    // ---------------------------------------------------------------- знакомство

    /// Создаёт одноразовую ссылку. Прежняя, если по ней никто не пришёл, больше не действует.
    pub fn make_link(&self) -> Result<LinkView> {
        let (online, open) = self.rendezvous()?;
        open.check()?;
        self.drop_link()?;
        let secret = Secret::generate()?;
        let until = open.nodes.now() + LIVES.as_millis() as i64;
        let nodes = open.own_nodes();
        // Обычный список есть у всех, а ссылка чем короче, тем лучше.
        let special = if nodes == open.usual { Vec::new() } else { nodes.clone() };
        let invite =
            Invite { secret: secret.clone(), until: (until / 1000) as u32, nodes: special };
        let text = invite.write();
        let link = LinkView { qr: picture(&text)?, text, until };
        let route = Route::Link {
            ours: secret.place("meet", "host", 0),
            theirs: secret.place("meet", "guest", 0),
            nodes: Vec::new(),
        };
        let meet = Meet::new(&online.identity, Some(secret), false, (open.name(), nodes))?;
        self.start_meet(&open, meet, route, Some(link.clone()));
        Ok(link)
    }

    /// Отзывает ссылку, по которой ещё никто не пришёл.
    pub fn drop_link(&self) -> Result<()> {
        let (_, open) = self.rendezvous()?;
        open.inside.lock().meets.retain(|_, known| known.link.is_none());
        open.bell.notify_one();
        self.touch();
        Ok(())
    }

    /// Приходит по ссылке друга. Дальше решает он.
    pub fn use_link(&self, text: &str) -> Result<()> {
        let invite = Invite::read(text)?;
        let (online, open) = self.rendezvous()?;
        open.check()?;
        if i64::from(invite.until) * 1000 < open.nodes.now() {
            bail!("Срок ссылки истёк: попросите новую");
        }
        let secret = invite.secret;
        let (ours, theirs) = (secret.place("meet", "guest", 0), secret.place("meet", "host", 0));
        {
            let inside = open.inside.lock();
            let known = |tag: &Tag| {
                inside
                    .meets
                    .values()
                    .any(|known| matches!(&known.route, Route::Link { ours, .. } if ours == tag))
            };
            if known(&theirs) {
                bail!("Это ваша собственная ссылка: отправьте её другу");
            }
            if known(&ours) {
                bail!("По этой ссылке вы уже знакомитесь");
            }
        }
        let route = Route::Link { ours, theirs, nodes: friend_nodes(invite.nodes) };
        let own = (open.name(), open.own_nodes());
        let meet = Meet::new(&online.identity, Some(secret), true, own)?;
        self.start_meet(&open, meet, route, None);
        Ok(())
    }

    fn start_meet(&self, open: &Rendezvous, meet: Meet, route: Route, link: Option<LinkView>) {
        let id = Uuid::new_v4().to_string();
        open.inside.lock().meets.insert(id, Known { meet, route, link });
        open.bell.notify_one();
        self.touch();
    }

    /// Экран «Рядом» открыт. Просьбу надо повторять: без неё устройство снова станет невидимым.
    pub fn look_near(&self, on: bool) -> Result<()> {
        let (_, open) = self.rendezvous()?;
        open.check()?;
        let now = Instant::now();
        {
            let mut inside = open.inside.lock();
            match (&mut inside.looking, on) {
                (Some(looking), true) => {
                    looking.until = now + LOOKING;
                    return Ok(());
                }
                (looking, true) => {
                    let alias = random()?;
                    let (once, around) = (Identity::generate()?, BTreeMap::new());
                    let until = now + LOOKING;
                    *looking = Some(Neighbourhood { alias, once, until, beacon: now, around });
                }
                (looking, false) => *looking = None,
            }
        }
        open.near.refresh();
        open.bell.notify_one();
        self.touch();
        Ok(())
    }

    /// Знакомится с соседом, которого видно на экране «Рядом».
    pub fn meet_near(&self, id: &str) -> Result<()> {
        let (online, open) = self.rendezvous()?;
        open.check()?;
        let (alias, theirs, at) = {
            let inside = open.inside.lock();
            let looking = inside.looking.as_ref().context("Экран «Рядом» закрыт")?;
            let mut around = looking.around.iter();
            let (theirs, one) = around
                .find(|(known, one)| hex(&known[..]) == id && one.name.is_some())
                .context("Этого человека рядом уже нет")?;
            (looking.alias, *theirs, one.at)
        };
        let known =
            |known: &Known| matches!(&known.route, Route::Near { theirs: t, .. } if *t == theirs);
        if open.inside.lock().meets.values().any(known) {
            return Ok(());
        }
        let own = (open.name(), open.own_nodes());
        let meet = Meet::new(&online.identity, None, true, own)?;
        self.start_meet(&open, meet, Route::Near { alias, theirs, at }, None);
        Ok(())
    }

    /// Решение человека: добавлять или нет.
    pub fn answer_meet(self: &Arc<Self>, id: &str, yes: bool) -> Result<()> {
        let (online, open) = self.rendezvous()?;
        let turn = {
            let mut inside = open.inside.lock();
            let known = inside.meets.get_mut(id).context("Это знакомство уже закончилось")?;
            if known.meet.peer.is_none() && !yes {
                // Передумали раньше, чем друг ответил: говорить ещё не с кем.
                inside.meets.remove(id);
                Turn::Nothing
            } else {
                known.meet.decide(yes)?
            }
        };
        self.on_turn(&online, &open, id, turn)
    }

    fn on_meet(
        self: &Arc<Self>,
        online: &Arc<Online>,
        open: &Arc<Rendezvous>,
        id: &str,
        data: &[u8],
    ) -> Result<()> {
        let turn = {
            let mut inside = open.inside.lock();
            let Some(known) = inside.meets.get_mut(id) else { return Ok(()) };
            let turn = known.meet.hear(&online.identity, data)?;
            if !known.meet.is_unused() {
                known.link = None;
            }
            turn
        };
        self.on_turn(online, open, id, turn)
    }

    fn on_turn(
        self: &Arc<Self>,
        online: &Arc<Online>,
        open: &Arc<Rendezvous>,
        id: &str,
        turn: Turn,
    ) -> Result<()> {
        open.bell.notify_one();
        self.touch();
        match turn {
            Turn::Nothing => {}
            Turn::Met => {
                let asks = {
                    let inside = open.inside.lock();
                    inside.meets.get(id).and_then(|known| {
                        let peer = known.meet.peer.as_ref()?;
                        if peer.key == online.identity.public {
                            return Some(Err(()));
                        }
                        known.meet.mine.is_none().then(|| Ok(peer.name.clone()))
                    })
                };
                match asks {
                    Some(Err(())) => {
                        open.inside.lock().meets.remove(id);
                        bail!("знакомство с самим собой");
                    }
                    Some(Ok(name)) => self.emit(Event::Alert(Alert {
                        base: OPEN.to_owned(),
                        chat: String::new(),
                        title: name,
                        text: "Хочет добавиться в друзья".to_owned(),
                        quote: false,
                    })),
                    None => {}
                }
            }
            Turn::Refused => {
                let mut inside = open.inside.lock();
                if let Some(known) = inside.meets.get_mut(id) {
                    if known.meet.mine == Some(false) {
                        // Отказ ещё нужно успеть сказать.
                        known.meet.expires = Instant::now() + Duration::from_secs(15);
                    } else {
                        let name = known.meet.peer.as_ref().map(|peer| peer.name.clone());
                        inside.meets.remove(id);
                        drop(inside);
                        self.notice(
                            true,
                            format!("{} не хочет добавляться", name.unwrap_or_default()),
                        );
                    }
                }
            }
            Turn::Friends => {
                let friend = {
                    let inside = open.inside.lock();
                    let known = inside.meets.get(id).context("знакомство пропало")?;
                    let peer = known.meet.peer.as_ref().context("неизвестно, с кем")?;
                    let pair = known.meet.pair.as_ref().context("нет общего секрета")?;
                    (peer.key.clone(), peer.name.clone(), peer.nodes.clone(), pair.to_text())
                };
                self.befriend(online, open, friend)?;
            }
        }
        Ok(())
    }

    fn befriend(
        self: &Arc<Self>,
        online: &Arc<Online>,
        open: &Arc<Rendezvous>,
        (key, name, nodes, secret): (PublicKey, String, Vec<String>, String),
    ) -> Result<()> {
        let user = user_id(&key);
        self.change_account(online, |account| {
            let person = account.people.entry(user.clone()).or_default();
            // Если познакомились заново, сверенный код остаётся в силе: ключ тот же.
            (person.name, person.nodes, person.secret) = (name.clone(), nodes, secret);
            (person.contact, person.blocked, person.asks) = (true, false, false);
            person.devices = BTreeMap::from([(user.clone(), key.to_text())]);
            let chat = account.chats.entry(crate::core::dm(&user)).or_default();
            chat.last = chat.last.max(now());
        })?;
        open.friends_changed();
        open.settle(&online.user);
        self.notice(false, format!("{name} теперь у вас в друзьях"));
        self.greet(online, Some(std::slice::from_ref(&user)));
        online.mailbox.notify_one();
        Ok(())
    }

    // ---------------------------------------------------------------- локальная сеть

    async fn on_near(
        self: &Arc<Self>,
        online: &Arc<Online>,
        open: &Arc<Rendezvous>,
        from: SocketAddr,
        data: &[u8],
    ) {
        match data.split_first() {
            Some((&near::PLACE, rest)) => {
                if let Some((tag, data)) = rest.split_first_chunk::<32>() {
                    self.on_place(online, open, *tag, data, Some(from)).await;
                }
            }
            Some((&near::BEACON, rest)) => {
                let Some((alias, once)) = rest.split_first_chunk::<8>() else { return };
                let Ok(once) = PublicKey::from_bytes(once) else { return };
                let ours = {
                    let mut inside = open.inside.lock();
                    let Some(looking) = &mut inside.looking else { return };
                    if !looking.meet(*alias, from, None).1 {
                        return;
                    }
                    looking.alias
                };
                // Своё имя говорим только тому, кто сам открыл этот экран.
                let ends = [&alias[..], &ours].concat();
                match seal_hello(&once, &ends, &open.name()) {
                    Ok(sealed) => {
                        let word = [&[near::HELLO], &ends[..], &sealed].concat();
                        let _ = open.near.send(&word, Some(from));
                    }
                    Err(error) => tracing::info!("рядом: {error:#}"),
                }
            }
            Some((&near::HELLO, rest)) => {
                let Some((ends, sealed)) = rest.split_first_chunk::<16>() else { return };
                let (to, theirs) = ends.split_at(8);
                let news = {
                    let mut inside = open.inside.lock();
                    let Some(looking) = &mut inside.looking else { return };
                    if looking.alias != to {
                        return;
                    }
                    let Ok(name) = looking.once.open_hello(ends, sealed) else { return };
                    let theirs = theirs.try_into().expect("половина от шестнадцати");
                    looking.meet(theirs, from, Some(clean_name(&name))).0
                };
                if news {
                    self.touch();
                }
            }
            Some((&near::MEET, rest)) => {
                let Some((to, rest)) = rest.split_first_chunk::<8>() else { return };
                let Some((theirs, word)) = rest.split_first_chunk::<8>() else { return };
                let id = match self.near_meet(online, open, (to, theirs), from) {
                    Ok(id) => id,
                    Err(error) => return tracing::info!("рядом: {error:#}"),
                };
                if let Some(id) = id
                    && let Err(error) = self.on_meet(online, open, &id, word)
                {
                    tracing::info!("рядом: {error:#}");
                }
            }
            _ => {}
        }
    }

    /// Знакомство, к которому относится весть соседа. Новое начинается, только если экран открыт.
    fn near_meet(
        &self,
        online: &Online,
        open: &Rendezvous,
        (to, from): (&Alias, &Alias),
        at: SocketAddr,
    ) -> Result<Option<String>> {
        let (name, nodes) = (open.name(), open.own_nodes());
        let mut inside = open.inside.lock();
        let known = inside.meets.iter().find(|(_, known)| {
            matches!(&known.route, Route::Near { alias, theirs, .. } if alias == to && theirs == from)
        });
        if let Some((id, _)) = known {
            return Ok(Some(id.clone()));
        }
        let near = inside.meets.values().filter(|known| known.meet.is_near()).count();
        let visible = inside.looking.as_ref().is_some_and(|looking| looking.alias == *to);
        if !visible || near >= MAX_NEAR_MEETS || open.check().is_err() {
            return Ok(None);
        }
        let meet = Meet::new(&online.identity, None, false, (name, nodes))?;
        let id = Uuid::new_v4().to_string();
        let route = Route::Near { alias: *to, theirs: *from, at };
        inside.meets.insert(id.clone(), Known { meet, route, link: None });
        Ok(Some(id))
    }
}

/// Куда говорить знакомящимся.
enum To {
    Place(Tag, Vec<String>),
    Neighbour(Vec<u8>, SocketAddr),
}

fn destination(route: &Route) -> To {
    match route {
        Route::Link { theirs, nodes, .. } => To::Place(*theirs, nodes.clone()),
        Route::Near { alias, theirs, at } => {
            To::Neighbour([&[near::MEET], &theirs[..], &alias[..]].concat(), *at)
        }
    }
}

impl Rendezvous {
    async fn say(&self, to: To, word: &[u8]) {
        match to {
            To::Neighbour(head, at) => {
                let _ = self.near.send(&[&head, word].concat(), Some(at));
            }
            To::Place(tag, nodes) => {
                // Друг со ссылкой может оказаться и в этой же сети, где интернета нет.
                let _ = self.say_near(&tag, word, None);
                if let Err(error) = self.nodes.publish(&hex(&tag), &encode(word), &nodes).await {
                    tracing::info!("знакомство: {error:#}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use p2c_direct::Scope;

    use super::*;
    use crate::keys::Guard;
    use crate::{Options, files};

    fn core(dir: &std::path::Path) -> Arc<Core> {
        let port = 20_000 + (Uuid::new_v4().as_u128() % 20_000) as u16;
        let near = Scope::Computer(port);
        let options = Options { nodes: Vec::new(), near, ..Options::new(dir.into(), Guard::File) };
        Core::new(options, Box::new(|_| {})).unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn links_expire_on_both_sides() {
        let dir = files::tests::folder();
        let core = core(&dir);
        core.start_open("Анна").unwrap();
        let (_, open) = core.rendezvous().unwrap();

        // Гость: по дате внутри ссылки.
        let secret = Secret::generate().unwrap();
        let until = (now() / 1000) as u32 - 1;
        let old = Invite { secret, until, nodes: Vec::new() }.write();
        assert!(core.use_link(&old).unwrap_err().to_string().contains("истёк"));

        // Хозяин: по своим часам, что бы ни было написано в ссылке.
        let link = core.make_link().unwrap();
        let left = link.until - now();
        assert!((590_000..=600_000).contains(&left), "{left}");
        open.inside.lock().meets.values_mut().for_each(|known| known.meet.expires = Instant::now());
        open.bell.notify_one();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let inside = open.inside.lock();
        assert!(inside.meets.is_empty());
        assert!(!inside.places.values().any(|owner| matches!(owner, Owner::Meet(_))));
        drop(inside);
        drop((open, core));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn names_and_nodes_of_strangers_are_cleaned() {
        assert_eq!(clean_name("  Анна\u{202E}\n  Б \u{0007}"), "Анна Б");
        assert_eq!(clean_name("\u{200B}"), "Без имени");
        assert_eq!(clean_name(&"я".repeat(100)).chars().count(), 40);
        let nodes = ["wss://good.example", "ws://127.0.0.1:80", "http://x", "му сор"];
        assert_eq!(friend_nodes(nodes.map(str::to_owned).to_vec()), ["wss://good.example"]);
        let tag: Tag = random().unwrap();
        assert_eq!(unhex(&hex(&tag)), Some(tag));
        assert!(unhex("абв").is_none() && unhex(&"я".repeat(32)).is_none());
    }
}
