//! Доставка сообщений напрямую: сервер не видит их даже зашифрованными.
//!
//! Он — или публичный узел, если аккаунта нет, — лишь передаёт адреса устройств, запечатанные их
//! ключами. Пока собеседника нет на связи,
//! письмо ждёт здесь, в запечатанном хранилище отправителя, и уходит, когда в сети оба.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use p2c_crypto::{Binding, Offer, PublicKey, Received, decode, encode};
use p2c_direct::{Doors, Event as LinkEvent, FileId, Link, Portion, Tunnel, Way};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use uuid::Uuid;

use crate::carry::Stuck;
use crate::core::{Core, Online, channel, dm, now};
use crate::crest::GIVERS;
use crate::face::Fitting;
use crate::mesh::Hop;
use crate::model::*;
use crate::road::Road;
use crate::store::Account;

/// В группе с почтой ждать попутчика не нужно: письмо сразу ложится туда.
const POST_AFTER: Duration = Duration::from_secs(3);
/// Столько раз зовём соседа ради картинки, пока он в сети, и каждый раз ждём втрое дольше.
const OFFERS: u32 = 4;
const OFFER_PAUSE: Duration = Duration::from_secs(10);
/// Дольше письма не хранятся: человек, скорее всего, больше не вернётся.
const KEEP: i64 = 30 * 24 * 60 * 60 * 1000;
/// Отдельно для собеседников и отдельно для своих устройств.
const MAX_WAITING: usize = 2000;
/// Приглашение старше этого — повтор чужой записи.
const STALE: i64 = 15 * 60 * 1000;
/// Сколько ждать ответа на приглашение.
const ANSWER: Duration = Duration::from_secs(8);
/// Приглашение, на которое так долго молчат, могло просто не застать собеседника.
const MISSED: Duration = Duration::from_secs(3);
/// Собеседник вернулся только что: если приглашение его застало, ответ придёт за это время.
const JUST_BACK: Duration = Duration::from_secs(1);
/// Письма, файлы и звонок зовут устройство разом, а договориться о печати хватит одного раза.
const SAME_GREETING: Duration = Duration::from_millis(900);
/// Сколько приглашений без адресов ждут ответа от одного устройства.
const GREETINGS_WAITING: usize = 3;
/// Сколько опаздывают приглашения. Дольше помнить нельзя: часы собеседника могли перевести.
const OVERTAKEN: Duration = Duration::from_secs(30);
const FIRST_PAUSE: Duration = Duration::from_secs(5);
/// Сколько повторять вызов, за которым нет письма. Чуть дольше [`ANSWER`]: кого нет, того дважды не
/// зовём, а кто появился, пока приглашение было в пути, получит новое.
const CALLING: Duration = Duration::from_secs(10);
/// Реже не зовём того, кто в сети: дорога к нему может найтись в любую минуту.
const LAST_PAUSE: Duration = Duration::from_secs(60);
/// Того, кто сам скажет о своём возвращении, часто звать незачем: каждый зов — расход сервера.
const PATIENT_PAUSE: Duration = Duration::from_secs(600);
/// Того, кого список присутствующих показывает не в сети, почти не зовём: он там появится.
const ABSENT_PAUSE: Duration = Duration::from_secs(3600);
/// Сколько устройств зовём за секунду ради сообщения в канале: бесплатный сервер передаёт сто
/// сигналов в секунду на всех, а каждое приглашение с ответом — это четыре.
const CALLS: usize = 15;
const QUIET: Duration = Duration::from_secs(3600);
/// Скольким устройствам сказать, что мы снова на связи.
const GREETINGS: usize = 150;
/// Сколько раз подряд сервер может не принять приветствие, прежде чем мы замолчим.
const GREETING_TRIES: u32 = 4;
/// Столько писем подряд уходит одному устройству, остальные ждут расписок.
const FLYING: usize = 16;
/// Сколько просьб о файлах ждёт диска.
const WISHES: usize = 512;

/// Письмо, которое ещё не все получили.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Parcel {
    pub id: Uuid,
    pub at: i64,
    pub channel: Option<String>,
    letter: Letter,
    /// Кто ещё ждёт.
    to: BTreeSet<String>,
    /// Устройства, которые уже получили.
    pub(crate) done: BTreeSet<String>,
    /// Сколько раз исправили, пока оно лежало здесь.
    #[serde(default)]
    edition: u32,
}

impl Parcel {
    pub fn chat(&self) -> String {
        let person = match &self.letter {
            Letter::Own { with, .. } => with.as_ref(),
            _ => self.to.first(),
        };
        let person = || dm(person.map(String::as_str).unwrap_or_default());
        self.channel.as_deref().map_or_else(person, channel)
    }

    /// Сообщение исправили раньше, чем оно ушло: пусть уходит уже новым.
    pub fn retext(&mut self, fresh: &str) {
        if let Letter::Text(note) | Letter::Own { note, .. } = &mut self.letter {
            note.text = fresh.to_owned();
            self.edition += 1;
        }
    }

    /// Запечатывает письмо для одного устройства.
    pub fn wrap(
        &self,
        online: &Online,
        own: &str,
        device: &str,
        key: &PublicKey,
    ) -> Result<Packet> {
        let binding = Binding {
            id: &self.id.to_string(),
            place: self.channel.as_deref().unwrap_or_default(),
            from_device: own,
            to_device: device,
        };
        let text = serde_json::to_vec(&self.letter)?;
        let body = online.identity.seal(key, binding, &text)?;
        Ok(Packet { id: self.id, at: self.at, channel: self.channel.clone(), body })
    }

    /// Какое сообщение правит это письмо.
    fn changes(&self) -> Option<Uuid> {
        match &self.letter {
            Letter::Text(note) | Letter::Own { note, .. } => Some(note.change.as_ref()?.id),
            Letter::Missed => None,
        }
    }

    /// Собеседники письма ещё не получили. Своим устройствам оно идёт отдельно, и это не в счёт.
    pub fn is_waiting(&self) -> bool {
        self.done.is_empty() && !self.is_own()
    }

    /// Когда сообщение удалится само: после этого и отдавать его незачем.
    pub fn until(&self) -> Option<i64> {
        match &self.letter {
            Letter::Text(note) | Letter::Own { note, .. } => {
                note.ttl.map(|ttl| self.at + i64::from(ttl) * 1000)
            }
            Letter::Missed => None,
        }
    }

    /// Копия своего сообщения для остальных своих устройств.
    pub fn is_own(&self) -> bool {
        matches!(self.letter, Letter::Own { .. })
    }
}

/// Какими сигналами договариваются с этим человеком. Со своими устройствами — особыми: версии до
/// 0.5 приняли бы обычный за просьбу незнакомца, а этот они пропускают.
///
/// Фото и файлы идут отдельным соединением и мешать письмам не могут, звонки — тоже отдельным.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Lane {
    Letters,
    Files,
    Media,
}

impl Lane {
    pub fn kind(self, online: &Online, user: &str) -> &'static str {
        match (self, user == online.user) {
            (Self::Letters, true) => "self",
            (Self::Letters, false) => "mail",
            (Self::Files, true) => "self-files",
            (Self::Files, false) => "files",
            (Self::Media, true) => "self-media",
            (Self::Media, false) => "media",
        }
    }

    pub fn of(online: &Online, user: &str, kind: &Value) -> Option<Self> {
        [Self::Letters, Self::Files, Self::Media]
            .into_iter()
            .find(|lane| *kind == lane.kind(online, user))
    }
}

/// Письмо внутри прямого соединения. Отправителя подтверждает само соединение.
#[derive(Serialize, Deserialize)]
pub(crate) struct Packet {
    pub id: Uuid,
    pub at: i64,
    channel: Option<String>,
    body: String,
}

impl Packet {
    /// Письмо от этого устройства. Кто его прислал, должно быть уже проверено.
    pub fn open_from(self, own: &str, user: &str, device: &str) -> Envelope {
        let Self { id, at, channel, body } = self;
        Envelope {
            id,
            to: own.to_owned(),
            from: user.to_owned(),
            device: device.to_owned(),
            channel,
            body,
            // Часы отправителя могут врать, но не письма из будущего же показывать.
            at: if at > now() - KEEP { at.min(now()) } else { now() },
        }
    }
}

/// Что запечатано в приглашении.
#[derive(Serialize, Deserialize)]
struct Invitation {
    at: i64,
    #[serde(flatten)]
    way: Way,
    /// Адресов здесь нет: сначала договоримся о печати. Версии до 0.11 этого слова не знают и
    /// отвечают как на обычное приглашение — по ответу их и видно.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    first: bool,
}

/// Приглашение без адресов, на которое ждём ответа.
struct Greeting {
    name: String,
    offer: Offer,
    since: Instant,
}

#[derive(Default)]
pub(crate) struct Post {
    /// Сигналы идут через публичные узлы.
    pub patient: bool,
    peers: HashMap<(String, Lane), Peer>,
    /// Устройства, с которыми сейчас идёт разговор.
    pub roads: BTreeMap<String, Road>,
    greetings: HashMap<String, Vec<Greeting>>,
    /// Кто и когда появился в сети: для кого лежат чужие письма, того пора позвать.
    seen_now: HashMap<String, Instant>,
    /// Устройства с версией до 0.11: о печати до встречи с ними не договориться. Подделать такой
    /// ответ сервер не может, он запечатан ключом устройства.
    plain: HashSet<String>,
    /// Виденные приглашения: повторно на них не отвечают.
    seen: VecDeque<String>,
    /// Метки недавних сигналов: один мог прийти и напрямую, и через сервер. Отдельно от
    /// приглашений, чтобы поток сигналов не вытеснил их и старое не приняли снова.
    marks: VecDeque<String>,
    /// Когда мы в последний раз договорились с устройством о соединении.
    agreed: HashMap<(String, Lane), (i64, Instant)>,
    /// Кого уже звали посмотреть на новую аватарку: пока устройство молчит, второй раз не зовём.
    offered: BTreeMap<String, (u32, Instant)>,
    /// Когда звали за последнюю секунду.
    calls: VecDeque<Instant>,
    next: u64,
    /// Письма, которые появились после запуска и не ушли ещё никому; `true` — своим устройствам.
    unsent: BTreeSet<(Uuid, bool)>,
    /// Кого позвали без письма: соединение нужно ради чужих.
    calling: HashMap<(String, String), Instant>,
    /// Какие редакции писем уже нельзя отдавать: в очереди может лежать прежняя.
    least: HashMap<(Uuid, bool), u32>,
}

struct Peer {
    user: String,
    stage: Stage,
    /// Номер попытки: новости о прошлых уже ничего не значат.
    turn: u64,
    retry: Instant,
    pause: Duration,
    /// Реже этого не пробуем: первое — пока устройство молчит, второе — если отвечает, но
    /// соединиться не вышло.
    rare: (Duration, Duration),
    /// Его точно нет в сети: это видно по общему серверу.
    absent: bool,
    since: Instant,
    /// Сколько ждать ответа на нынешнее приглашение.
    patience: Duration,
    /// Прежние приглашения: ответ на них ещё может прийти. Их помнит только устройство с меньшим
    /// номером, поэтому, когда зовут друг друга разом, оба останавливаются на его приглашении.
    former: Vec<Former>,
    /// Сколько раз подряд устройство отвечало, но дорога к нему не нашлась.
    lost: u32,
    /// Соединение не только начато, но и отвечает.
    up: bool,
    /// Попытка, в которой собеседника уже слышно: ответить ему можно, не дожидаясь `up`.
    heard: u64,
    /// Метки писем, которые сейчас в пути.
    flying: BTreeMap<u64, Uuid>,
    /// Сигналы в пути: кто ждёт, что они дошли.
    told: BTreeMap<u64, oneshot::Sender<()>>,
    /// Понимает ли собеседник сигналы внутри соединения: это умеют с 0.6.
    modern: bool,
    fitting: Fitting,
}

struct Former {
    since: Instant,
    name: String,
    offer: Box<Offer>,
    doors: Box<Doors>,
}

impl Online {
    /// Отложенные приглашения держат открытыми сокеты: дольше, чем ждём ответа, они не нужны.
    fn forget_former(self: &Arc<Self>, device: &str, lane: Lane) {
        let (session, place) = (Arc::downgrade(self), (device.to_owned(), lane));
        tokio::spawn(async move {
            tokio::time::sleep(ANSWER + JUST_BACK).await;
            let Some(online) = session.upgrade() else { return };
            if let Some(peer) = online.mail.lock().peers.get_mut(&place) {
                peer.former.retain(|former| former.since.elapsed() < ANSWER);
            }
        });
    }
}

enum Stage {
    Idle,
    /// Договариваемся о печати.
    Greeting,
    /// Готовим приглашение.
    Opening,
    Asked {
        name: String,
        offer: Box<Offer>,
        doors: Box<Doors>,
    },
    Open(Link),
}

impl Peer {
    fn new(user: &str) -> Self {
        let now = Instant::now();
        Self {
            user: user.to_owned(),
            stage: Stage::Idle,
            turn: 0,
            retry: now,
            pause: FIRST_PAUSE,
            rare: (LAST_PAUSE, LAST_PAUSE),
            absent: false,
            patience: ANSWER,
            former: Vec::new(),
            since: now,
            lost: 0,
            up: false,
            heard: 0,
            flying: BTreeMap::new(),
            told: BTreeMap::new(),
            modern: false,
            fitting: Fitting::default(),
        }
    }

    /// Попытка не удалась: следующая будет позже, и каждый раз — реже.
    fn rest(&mut self, answered: bool) {
        (self.stage, self.up) = (Stage::Idle, false);
        self.flying.clear();
        self.told.clear();
        let last = if answered { self.rare.1 } else { self.rare.0 };
        let pause = self.pause.min(last);
        let absent = self.absent && !answered;
        self.retry = Instant::now() + if absent { ABSENT_PAUSE } else { pause };
        self.pause = (pause * 2).min(last);
    }

    /// Для человека есть новое письмо. Он мог появиться незаметно, но звать на каждое письмо
    /// незачем, и паузы от этого короче не становятся.
    fn nudge(&mut self) {
        if !self.absent && self.since.elapsed() > LAST_PAUSE {
            self.retry = self.retry.min(Instant::now());
        }
    }

    /// Дойдёт ли до него слово. Сказанное чуть раньше `up` соединение придержит само.
    fn answers(&self) -> bool {
        self.up || self.heard == self.turn
    }

    fn hurry(&mut self) {
        self.retry = Instant::now();
        self.pause = FIRST_PAUSE;
    }

    /// Откладывает нынешнее приглашение: ответ на него, возможно, уже в пути.
    fn set_aside(&mut self) {
        self.former.retain(|former| former.since.elapsed() < ANSWER);
        if let Stage::Asked { name, offer, doors } = std::mem::replace(&mut self.stage, Stage::Idle)
        {
            self.former.push(Former { since: Instant::now(), name, offer, doors });
        }
    }

    /// Одна из сторон только что вернулась на связь, и отправленное приглашение могло пропасть.
    fn again(&mut self) {
        self.hurry();
        if matches!(self.stage, Stage::Asked { .. } | Stage::Greeting) {
            self.patience = self.patience.min(self.since.elapsed() + JUST_BACK);
        }
    }
}

impl Post {
    /// `own` — своё ли это устройство, `polite` — скажет ли человек сам, что вернулся.
    fn peer(
        &mut self,
        (user, device): (&str, &str),
        lane: Lane,
        own: bool,
        polite: bool,
    ) -> &mut Peer {
        // Своё устройство может молчать месяцами, а чужие узлы лишний раз не беспокоим вовсе.
        let calm = self.patient || own;
        let pause = |rare| if rare { PATIENT_PAUSE } else { LAST_PAUSE };
        let peer = self.peers.entry((device.to_owned(), lane)).or_insert_with(|| Peer::new(user));
        peer.rare = (pause(calm || polite), pause(calm));
        peer
    }

    /// Эти устройства только что появились в сети: ждать следующей попытки незачем.
    pub fn wake(&mut self, devices: &BTreeSet<String>) {
        self.offered.retain(|device, _| !devices.contains(device));
        self.see(devices);
        for (_, peer) in self.peers.iter_mut().filter(|((device, _), _)| devices.contains(device)) {
            (peer.lost, peer.absent) = (0, false);
            peer.again();
        }
    }

    /// Эти устройства, похоже, в сети.
    pub fn see<'a>(&mut self, devices: impl IntoIterator<Item = &'a String>) {
        self.seen_now.retain(|_, at| at.elapsed() < QUIET);
        self.seen_now.extend(devices.into_iter().map(|device| (device.clone(), Instant::now())));
    }

    /// Как давно устройство появилось; `None` — не появлялось или прошло больше `limit`.
    pub fn seen_lately(&self, device: &str, limit: Duration) -> Option<Duration> {
        self.seen_now.get(device).map(Instant::elapsed).filter(|passed| *passed < limit)
    }

    pub fn forget_seen(&mut self, device: &str) {
        self.seen_now.remove(device);
    }

    /// Эти письма уже у других: исправить их здесь незаметно больше нельзя.
    pub fn sent(&mut self, parcels: &[(Uuid, bool)]) {
        self.unsent.retain(|parcel| !parcels.contains(parcel));
    }

    /// Кого позвали без письма и ещё не дождались.
    fn still_calling(&mut self) -> Vec<(String, String)> {
        let near = self.near();
        self.calling.retain(|who, at| at.elapsed() < CALLING && !near.contains(who));
        self.calling.keys().cloned().collect()
    }

    /// Сколько подождать, если за последнюю секунду уже позвали многих.
    pub fn rush(&mut self) -> Option<Duration> {
        let second = Duration::from_secs(1);
        while self.calls.front().is_some_and(|at| at.elapsed() >= second) {
            self.calls.pop_front();
        }
        let first = self.calls.front().filter(|_| self.calls.len() >= CALLS)?;
        Some(second.saturating_sub(first.elapsed()))
    }

    fn known(&mut self, device: &str, lane: Lane, turn: u64) -> Option<&mut Peer> {
        self.peers.get_mut(&(device.to_owned(), lane)).filter(|peer| peer.turn == turn)
    }

    /// Готово ли соединение для файлов.
    pub fn is_up(&self, device: &str) -> bool {
        self.peers.get(&(device.to_owned(), Lane::Files)).is_some_and(|peer| peer.up)
    }

    /// Просит файл; `false` — соединения уже нет.
    pub fn fetch(
        &self,
        device: &str,
        file: FileId,
        (size, from): (u64, u64),
        sink: mpsc::Sender<Portion>,
    ) -> bool {
        match self.peers.get(&(device.to_owned(), Lane::Files)).map(|peer| &peer.stage) {
            Some(Stage::Open(link)) => link.fetch(file, size, from, sink),
            _ => return false,
        }
        true
    }

    /// Отправляет сигнал по готовому соединению; `None` — его нет.
    pub fn tell(&mut self, device: &str, body: &Value) -> Option<oneshot::Receiver<()>> {
        let tag = self.turn();
        let peer = self.peers.get_mut(&(device.to_owned(), Lane::Letters))?;
        let Stage::Open(link) = &peer.stage else { return None };
        if !peer.answers() || !peer.modern {
            return None;
        }
        link.send(tag, serde_json::to_vec(&json!({ "signal": body })).ok()?).ok()?;
        let (done, told) = oneshot::channel();
        peer.told.insert(tag, done);
        Some(told)
    }

    /// Номер соединения, по которому дойдёт слово. Новое соединение — новый номер.
    pub fn road(&self, device: &str) -> Option<u64> {
        let peer = self.peers.get(&(device.to_owned(), Lane::Letters));
        let open = |peer: &&Peer| matches!(peer.stage, Stage::Open(_));
        peer.filter(|peer| peer.answers() && peer.modern).filter(open).map(|peer| peer.turn)
    }

    /// Говорит устройству то, что повторять незачем: не дошло сейчас — скажем при новой встрече.
    /// `false` — сказать сейчас некому.
    pub fn whisper(&mut self, device: &str, body: &Value) -> bool {
        let tag = self.turn();
        let peer = self.peers.get(&(device.to_owned(), Lane::Letters));
        if let Some(peer) = peer.filter(|peer| peer.answers() && peer.modern)
            && let Stage::Open(link) = &peer.stage
            && let Ok(data) = serde_json::to_vec(&json!({ "signal": body }))
        {
            return link.send(tag, data).is_ok();
        }
        false
    }

    pub fn fitting(&mut self, device: &str) -> &mut Fitting {
        let known = self.peers.entry((device.to_owned(), Lane::Letters));
        &mut known.or_insert_with(|| Peer::new("")).fitting
    }

    /// Убранную картинку сервера могут вернуть, и тогда она понадобится соседям снова.
    pub fn forget_crests(&mut self) {
        self.peers.values_mut().for_each(|peer| peer.fitting.crests.clear());
    }

    /// Внешность сменилась: возвращает, кому сказать сразу, а остальных можно позвать снова.
    pub fn show_again(&mut self) -> Vec<(String, String)> {
        self.offered.clear();
        self.near()
    }

    /// Отзывает письмо, если его ещё никто не видел: теперь уйдёт только редакция `least` и новее.
    fn recall(&mut self, id: Uuid, own: bool, least: u32) -> bool {
        let unseen = self.unsent.contains(&(id, own));
        if unseen {
            self.least.insert((id, own), least);
        }
        unseen
    }

    fn is_old(&self, parcel: &Parcel) -> bool {
        let least = self.least.get(&(parcel.id, parcel.is_own()));
        least.is_some_and(|least| parcel.edition < *least)
    }

    fn is_open(&self, device: &str, lane: Lane) -> bool {
        let peer = self.peers.get(&(device.to_owned(), lane));
        peer.is_some_and(|peer| matches!(peer.stage, Stage::Open(_)))
    }

    /// С кем сейчас есть соединение для писем: человек и устройство.
    pub fn near(&self) -> Vec<(String, String)> {
        let peers = self.peers.iter().filter(|((_, lane), peer)| *lane == Lane::Letters && peer.up);
        peers.map(|((device, _), peer)| (peer.user.clone(), device.clone())).collect()
    }

    /// Стоит ли звать устройство ради одной только аватарки.
    fn may_offer(&mut self, device: &str) -> bool {
        match self.peers.get(&(device.to_owned(), Lane::Letters)) {
            Some(Peer { stage: Stage::Open(_), .. }) => false,
            Some(Peer {
                stage: Stage::Greeting | Stage::Opening | Stage::Asked { .. }, ..
            }) => true,
            Some(peer) if peer.retry > Instant::now() => false,
            _ => {
                let now = Instant::now();
                let (tries, after) = self.offered.entry(device.to_owned()).or_insert((0, now));
                let may = *tries < OFFERS && *after <= now;
                if may {
                    *after = now + OFFER_PAUSE * 3u32.pow(*tries);
                    *tries += 1;
                }
                may
            }
        }
    }

    /// Когда позвать его ради картинки снова: один вызов мог и потеряться.
    fn next_offer(&self, device: &str) -> Option<Duration> {
        let peer = self.peers.get(&(device.to_owned(), Lane::Letters));
        if peer.is_some_and(|peer| matches!(peer.stage, Stage::Open(_))) {
            return None;
        }
        let (_, after) = self.offered.get(device).filter(|(tries, _)| *tries < OFFERS)?;
        let after = peer.map_or(*after, |peer| peer.retry.max(*after));
        Some(after.saturating_duration_since(Instant::now()).max(Duration::from_millis(100)))
    }

    /// Ведёт мост для звонка по соединению с этим устройством, если есть и то и другое.
    pub fn join(&self, device: &str) {
        let peer = self.peers.get(&(device.to_owned(), Lane::Media));
        if let (Some(road), Some(Stage::Open(link))) =
            (self.roads.get(device), peer.map(|peer| &peer.stage))
        {
            road.bridge.attach(link.carrier());
        }
    }

    /// Разговор с этим устройством закончился.
    pub fn close_road(&mut self, device: &str) {
        self.roads.remove(device);
        self.peers.remove(&(device.to_owned(), Lane::Media));
    }

    /// Рвёт соединения: сменилась сеть или человека заблокировали.
    pub fn hang_up(&mut self, user: Option<&str>) {
        self.peers.retain(|_, peer| user.is_some_and(|user| peer.user != user));
    }

    /// Устройство отвязали: говорить с ним больше не о чем.
    pub fn hang_up_device(&mut self, device: &str) {
        self.peers.retain(|(known, _), _| known != device);
    }

    /// Проверяет открытые соединения: адрес мог смениться у нас или у собеседника.
    pub fn check(&self) {
        for peer in self.peers.values() {
            if let Stage::Open(link) = &peer.stage {
                link.check();
            }
        }
    }

    /// Человек, похоже, перезапустил программу: живо ли соединение с ним. `false` — его и нет.
    pub fn doubt(&self, device: &str) -> bool {
        let peer = self.peers.get(&(device.to_owned(), Lane::Letters)).filter(|peer| peer.up);
        let Some(Peer { stage: Stage::Open(link), .. }) = peer else { return false };
        link.check();
        true
    }

    /// Связь с сервером вернулась: приглашения, которые в неё не попали, пора послать снова.
    pub fn retry(&mut self) {
        for peer in self.peers.values_mut() {
            peer.again();
        }
    }

    /// Устройства человека отвечают, но напрямую до них не достучаться.
    pub fn is_lost(&self, user: &str) -> bool {
        self.peers
            .iter()
            .any(|((_, lane), peer)| *lane == Lane::Letters && peer.user == user && peer.lost >= 2)
    }

    /// Можно ли отправить этому устройству адреса без печати.
    fn is_plain(&self, device: &str) -> bool {
        self.plain.contains(device)
    }

    /// Договорились или узнали, что не выйдет: приглашения с адресами могут уходить.
    /// Возвращает, для чего их ждали.
    fn greeted(&mut self, device: &str) -> Vec<(String, Lane)> {
        self.greetings.remove(device);
        let peers = self.peers.iter_mut().filter(|((known, _), _)| known == device);
        let waiting = peers.filter(|(_, peer)| matches!(peer.stage, Stage::Greeting));
        waiting
            .map(|((_, lane), peer)| {
                peer.stage = Stage::Idle;
                peer.hurry();
                (peer.user.clone(), *lane)
            })
            .collect()
    }

    fn turn(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Последнее, о чём договорились с устройством; время — по его часам.
    fn agreed(&mut self, device: &str, lane: Lane, at: i64) {
        self.agreed.retain(|_, (_, when)| when.elapsed() < OVERTAKEN);
        self.agreed.insert((device.to_owned(), lane), (at, Instant::now()));
    }

    /// Приглашение отправлено раньше, чем мы договорились: оно опоздало, и собеседник сам о нём
    /// уже забыл.
    fn is_overtaken(&self, device: &str, lane: Lane, at: i64) -> bool {
        let agreed = self.agreed.get(&(device.to_owned(), lane));
        agreed.is_some_and(|(last, when)| at < *last && when.elapsed() < OVERTAKEN)
    }

    fn first_time(&mut self, name: &str) -> bool {
        note(&mut self.seen, name)
    }

    pub fn is_news(&mut self, mark: &str) -> bool {
        note(&mut self.marks, mark)
    }
}

/// Запоминает имя; `false` — его уже видели.
fn note(seen: &mut VecDeque<String>, name: &str) -> bool {
    if seen.iter().any(|known| known == name) {
        return false;
    }
    seen.push_back(name.chars().take(64).collect());
    if seen.len() > 1000 {
        seen.pop_front();
    }
    true
}

impl Core {
    /// Кладёт письмо в очередь. Дальше оно дойдёт само, когда собеседник будет на связи.
    pub(crate) async fn mail(
        &self,
        online: &Online,
        chat: &str,
        id: Uuid,
        letter: Letter,
    ) -> Result<()> {
        online.open().map_or(Ok(()), |open| open.check())?;
        let (mut people, channel) = self.addressees(online, chat)?;
        let everyone: Vec<String> = people.iter().chain([&online.user]).cloned().collect();
        if let Err(error) = self.learn(online, &everyone, false).await {
            // Без связи письмо подождёт, а ключи узнаем перед отправкой.
            tracing::info!("ключи: {}", p2c_net::explain(&error));
        }
        if channel.is_none() {
            for user in &people {
                self.trusted(online, user)?;
            }
        }
        let change = match &letter {
            Letter::Text(note) => note.change.clone(),
            _ => None,
        };
        let changes = change.as_ref().map(|change| change.id);
        // Сообщение ещё никуда не уходило: править его у других незачем, и звать их тоже.
        let (quiet, alone) = change.map_or((false, false), |Change { id, text }| {
            let editions = self.account(online, |account| {
                let parcels = account.outbox.iter().filter(|parcel| parcel.id == id);
                parcels.map(|parcel| parcel.edition).max().unwrap_or_default()
            });
            let least = text.map_or(u32::MAX, |_| editions + 1);
            let mut mail = online.mail.lock();
            [false, true].map(|own| mail.recall(id, own, least)).into()
        });
        if quiet {
            people.clear();
        }
        let mut parcels = Vec::new();
        if let Letter::Text(note) = &letter
            && !alone
            && !self.own_others(online).is_empty()
        {
            let with = chat.strip_prefix("dm:").map(str::to_owned);
            let letter = Letter::Own { with, note: note.clone() };
            parcels.push((letter, BTreeSet::from([online.user.clone()])));
        }
        if !people.is_empty() {
            parcels.push((letter, people.into_iter().collect()));
        }
        if parcels.is_empty() {
            return Ok(());
        }
        let at = now();
        self.change_account(online, |account| {
            let outbox = &mut account.outbox;
            // Прежнюю правку новая заменяет: отсутствующему хватит последней.
            outbox.retain(|parcel| changes.is_none() || parcel.changes() != changes);
            let crowded = outbox.iter().filter(|parcel| !parcel.is_own()).count() >= MAX_WAITING;
            if crowded && !quiet {
                bail!("Слишком много недоставленных сообщений: дождитесь, пока они уйдут");
            }
            // Из-за выключенного телефона разговор останавливать незачем: старое он пропустит.
            if outbox.iter().filter(|parcel| parcel.is_own()).count() >= MAX_WAITING {
                let oldest = outbox.iter().position(Parcel::is_own);
                oldest.map(|oldest| outbox.remove(oldest));
            }
            for (letter, to) in parcels {
                let mut mail = online.mail.lock();
                mail.peers.values_mut().filter(|p| to.contains(&p.user)).for_each(Peer::nudge);
                mail.unsent.insert((id, matches!(letter, Letter::Own { .. })));
                drop(mail);
                let channel = channel.clone();
                let done = BTreeSet::new();
                outbox.push(Parcel { id, at, channel, letter, to, done, edition: 0 });
            }
            Ok(())
        })??;
        online.mailbox.notify_one();
        Ok(())
    }

    /// Держит очередь: зовёт тех, кому есть что отдать, и отдаёт.
    pub(crate) fn keep_mail(self: &Arc<Self>, online: &Arc<Online>) -> tokio::task::JoinHandle<()> {
        let (core, session) = (Arc::downgrade(self), Arc::downgrade(online));
        let bell = online.mailbox.clone();
        tokio::spawn(async move {
            let mut pause = Duration::ZERO;
            loop {
                let _ = tokio::time::timeout(pause, bell.notified()).await;
                let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) else {
                    return;
                };
                pause = match core.deliver(&online).await {
                    Ok(pause) => pause.max(Duration::from_millis(200)),
                    Err(error) => {
                        tracing::info!("почта: {}", p2c_net::explain(&error));
                        FIRST_PAUSE
                    }
                };
            }
        })
    }

    /// Один обход очереди. Возвращает, когда зайти снова.
    async fn deliver(self: &Arc<Self>, online: &Arc<Online>) -> Result<Duration> {
        let waiting = self.account(online, |account| account.outbox.clone());
        let unseen = self.unseen(online);
        let givers = self.crest_givers(online);
        let loads = self.has_loads(online);
        let calling = online.mail.lock().still_calling();
        let idle = waiting.is_empty()
            && unseen.is_empty()
            && givers.is_empty()
            && calling.is_empty()
            && !loads;
        let Some(own) = online.device().filter(|_| !idle) else { return Ok(QUIET) };
        let users: BTreeSet<&String> = waiting.iter().flat_map(|parcel| &parcel.to).collect();
        let users: Vec<String> = users.into_iter().cloned().collect();
        if let Err(error) = self.learn(online, &users, false).await {
            tracing::info!("ключи: {}", p2c_net::explain(&error));
        }
        self.tidy(online)?;

        let mut next = QUIET;
        let mut stuck = Vec::new();
        for user in &users {
            // После сверки новому ключу молча не доверяем: письма подождут решения человека.
            let Ok(keys) = self.trusted(online, user) else { continue };
            if self.person(online, user).is_some_and(|person| person.blocked) {
                continue;
            }
            for (device, key) in keys.into_iter().filter(|(device, _)| *device != own) {
                // На сервере письма получают только устройства, доказавшие, что они участники.
                let key_text = key.to_text();
                let places: BTreeSet<String> = self.account(online, |account| {
                    let servers = account.servers.iter();
                    let ours = servers.filter(|server| {
                        *user == online.user || account.admits(server, user, &key_text)
                    });
                    ours.flat_map(|s| &s.channels).map(|channel| channel.id.clone()).collect()
                });
                let wanted = |parcel: &&Parcel| {
                    parcel.to.contains(user)
                        && !parcel.done.contains(&device)
                        && parcel.channel.as_ref().is_none_or(|id| places.contains(id))
                };
                let parcels: Vec<&Parcel> = waiting.iter().filter(wanted).collect();
                if !parcels.is_empty() {
                    let pause = self.hand_over(
                        online,
                        &own,
                        (user, &device),
                        &key,
                        Lane::Letters,
                        &parcels,
                    )?;
                    next = next.min(pause);
                    if online.mail.lock().is_open(&device, Lane::Letters) {
                        continue;
                    }
                    // Совсем свежее письмо, возможно, сейчас уйдёт и само.
                    let after = match self.has_post(online, user) {
                        true => self.options.lend_after.min(POST_AFTER),
                        false => self.options.lend_after,
                    };
                    let (ripe, fresh): (Vec<&Parcel>, Vec<&Parcel>) =
                        parcels.into_iter().partition(|p| p.at + after.as_millis() as i64 <= now());
                    if !fresh.is_empty() {
                        next = next.min(after);
                    }
                    if !ripe.is_empty() {
                        let parcels = ripe.into_iter().cloned().collect();
                        stuck.push(Stuck { user: user.clone(), device, key, parcels });
                    }
                }
            }
        }
        for (user, device) in &calling {
            if let Some(key) = self.known_key(online, user, device) {
                let who = (user.as_str(), device.as_str());
                let pause = self.hand_over(online, &own, who, &key, Lane::Letters, &[])?;
                next = next.min(pause);
            }
        }
        self.cast(online, &own, &stuck)?;
        let lent = self.lend(online, &own, stuck)?;
        let called = self.call_for_loads(online, &own)?;
        next = lent.into_iter().chain(called).fold(next, Duration::min);
        for (user, device, key) in &unseen {
            // Придёт — покажем.
            if self.is_absent(online, user, device) {
                continue;
            }
            if let Some(wait) = online.mail.lock().rush() {
                next = next.min(wait);
                break;
            }
            if online.mail.lock().may_offer(device) {
                let who = (user.as_str(), device.as_str());
                let pause = self.hand_over(online, &own, who, key, Lane::Letters, &[])?;
                next = next.min(pause);
            } else if let Some(wait) = online.mail.lock().next_offer(device) {
                next = next.min(wait);
            }
        }
        let mut called = 0;
        for (user, device, key) in &givers {
            if called == GIVERS {
                break;
            }
            if let Some(wait) = online.mail.lock().rush() {
                next = next.min(wait);
                break;
            }
            if online.mail.lock().may_offer(device) {
                called += 1;
                let who = (user.as_str(), device.as_str());
                let pause = self.hand_over(online, &own, who, key, Lane::Letters, &[])?;
                next = next.min(pause);
            } else if let Some(wait) = online.mail.lock().next_offer(device) {
                next = next.min(wait);
            }
        }
        Ok(next)
    }

    /// Убирает письма, которые все получили или которым больше некуда идти.
    fn tidy(&self, online: &Online) -> Result<()> {
        let expired = now() - KEEP;
        let own = online.device();
        let look = |account: &Account| {
            let mut left = Vec::new();
            for parcel in &account.outbox {
                let mut parcel = parcel.clone();
                let server = parcel.channel.as_ref().map(|id| {
                    account.servers.iter().find(|s| s.channels.iter().any(|c| c.id == *id))
                });
                parcel.to.retain(|user| {
                    let member = server.is_none_or(|server| {
                        server.is_some_and(|s| s.members.iter().any(|m| m.id == *user))
                    });
                    // Новое устройство, возможно, ещё признают: письмо его подождёт.
                    let place = server.flatten().filter(|_| online.user != *user);
                    let devices: Option<Vec<&String>> = account.people.get(user).map(|person| {
                        let all = person.devices.iter().chain(&person.strangers);
                        let ours = all
                            .filter(|(_, key)| place.is_none_or(|s| account.admits(s, user, key)));
                        ours.map(|(device, _)| device).collect()
                    });
                    let waits = devices.is_none_or(|devices| {
                        let mut left = devices.iter().filter(|id| !parcel.done.contains(**id));
                        devices.is_empty() || left.any(|id| Some(*id) != own.as_ref())
                    });
                    member && waits
                });
                let over = parcel.until().is_some_and(|until| until <= now());
                if !parcel.to.is_empty() && parcel.at > expired && !over {
                    left.push(parcel);
                }
            }
            left
        };
        let same = |account: &Account, left: &[Parcel]| {
            account.outbox.len() == left.len()
                && account.outbox.iter().zip(left).all(|(a, b)| a.to.len() == b.to.len())
        };
        // Хранилище переписывается целиком, поэтому без нужды его не трогаем.
        if !self.account(online, |account| same(account, &look(account))) {
            self.change_account(online, |account| account.outbox = look(account))?;
        }
        Ok(())
    }

    /// Скажет ли человек сам, что вернулся в сеть. Незнакомый не скажет: о нас он ещё не знает.
    fn is_polite(&self, online: &Online, user: &str) -> bool {
        self.account(online, |account| {
            let mut neighbours = account.servers.iter().flat_map(|server| &server.members);
            account.people.get(user).is_some_and(|person| person.met)
                || neighbours.any(|member| member.id == user)
        })
    }

    /// Точно ли устройства нет в сети: общий сервер показывает нас, но не его.
    pub(crate) fn is_absent(&self, online: &Online, user: &str, device: &str) -> bool {
        let Some(own) = online.device() else { return false };
        let lists: Vec<String> = {
            let here = online.here.lock();
            if here.values().any(|list| list.contains_key(device)) {
                return false;
            }
            here.iter().filter(|(_, l)| l.contains_key(&own)).map(|(id, _)| id.clone()).collect()
        };
        self.account(online, |account| {
            let mut shared = account.servers.iter().filter(|server| lists.contains(&server.id));
            shared.any(|server| server.members.iter().any(|member| member.id == user))
        })
    }

    /// Зовёт устройство, хотя отдать ему нечего.
    pub(crate) fn call_over(
        self: &Arc<Self>,
        online: &Arc<Online>,
        own: &str,
        (user, device): (&str, &str),
        key: &PublicKey,
    ) -> Result<()> {
        let place = (user.to_owned(), device.to_owned());
        online.mail.lock().calling.insert(place, Instant::now());
        self.hand_over(online, own, (user, device), key, Lane::Letters, &[])?;
        online.mailbox.notify_one();
        Ok(())
    }

    /// Отдаёт письма, если соединение есть, а если нет — зовёт устройство.
    pub(crate) fn hand_over(
        self: &Arc<Self>,
        online: &Arc<Online>,
        own: &str,
        (user, device): (&str, &str),
        key: &PublicKey,
        lane: Lane,
        parcels: &[&Parcel],
    ) -> Result<Duration> {
        // В разговоре ждать нельзя: там зовём часто, даже если устройство молчит.
        let polite = lane != Lane::Media && self.is_polite(online, user);
        let absent = lane != Lane::Media && self.is_absent(online, user, device);
        // Личное не ждёт, а рассылка на большой сервер идёт порциями.
        let crowd = !parcels.is_empty()
            && lane == Lane::Letters
            && parcels.iter().all(|p| p.channel.is_some());
        let mut mail = online.mail.lock();
        let rush = mail.rush().filter(|_| crowd);
        let turn = mail.turn();
        let mut tag = turn;
        let parcels: Vec<&Parcel> =
            parcels.iter().filter(|parcel| !mail.is_old(parcel)).copied().collect();
        if mail.is_open(device, lane) {
            for parcel in &parcels {
                mail.unsent.remove(&(parcel.id, parcel.is_own()));
            }
        }
        let peer = mail.peer((user, device), lane, user == online.user, polite);
        peer.absent = absent;
        match &peer.stage {
            Stage::Open(link) => {
                for parcel in parcels {
                    if peer.flying.len() >= FLYING {
                        break;
                    }
                    if peer.flying.values().any(|id| *id == parcel.id) {
                        continue;
                    }
                    let packet = parcel.wrap(online, own, device, key)?;
                    tag += 1;
                    link.send(tag, serde_json::to_vec(&packet)?)?;
                    peer.flying.insert(tag, parcel.id);
                }
                mail.next = tag;
                Ok(QUIET)
            }
            Stage::Greeting | Stage::Opening | Stage::Asked { .. }
                if peer.since.elapsed() < peer.patience =>
            {
                Ok(peer.patience.saturating_sub(peer.since.elapsed()))
            }
            Stage::Greeting | Stage::Asked { .. } if peer.patience < ANSWER => {
                // Приглашение его не застало: зовём заново без паузы.
                if own < device {
                    peer.set_aside();
                    online.forget_former(device, lane);
                }
                peer.rest(false);
                peer.hurry();
                peer.patience = ANSWER;
                Ok(Duration::from_millis(10))
            }
            Stage::Greeting | Stage::Opening | Stage::Asked { .. } => {
                peer.rest(false);
                Ok(peer.retry - Instant::now())
            }
            Stage::Idle if peer.retry > Instant::now() => Ok(peer.retry - Instant::now()),
            Stage::Idle => {
                if let Some(wait) = rush {
                    return Ok(wait);
                }
                (peer.stage, peer.turn, peer.since) = (Stage::Opening, turn, Instant::now());
                peer.patience = ANSWER;
                mail.calls.push_back(Instant::now());
                let (core, online) = (self.clone(), online.clone());
                let (device, key) = (device.to_owned(), key.clone());
                let user = user.to_owned();
                tokio::spawn(async move {
                    let invited = core.invite(&online, lane, (&user, &device), &key, turn);
                    if let Err(error) = invited.await {
                        tracing::info!("приглашение: {}", p2c_net::explain(&error));
                    }
                });
                Ok(ANSWER)
            }
        }
    }

    async fn invite(
        self: &Arc<Self>,
        online: &Arc<Online>,
        lane: Lane,
        (user, device): (&str, &str),
        key: &PublicKey,
        turn: u64,
    ) -> Result<()> {
        let own = online.device().context("Нет связи с сервером")?;
        let kind = lane.kind(online, user);
        if !self.has_seal(online, device) && !online.mail.lock().is_plain(device) {
            return self.invite_first(online, lane, (&own, device), kind, key, turn).await;
        }
        let doors = Doors::open(&self.plan_for(online, user)).await?;
        let name = Uuid::new_v4().to_string();
        let note = Invitation { at: now(), way: doors.way(), first: false };
        let binding = Binding { id: &name, place: kind, from_device: &own, to_device: device };
        let sealed = self.seal_offer(online, device, key, binding, &serde_json::to_vec(&note)?)?;
        if sealed.seal.is_none() && !online.mail.lock().is_plain(device) {
            // Печать пропала, пока открывались сокеты.
            bail!("общего секрета уже нет");
        }
        {
            let mut mail = online.mail.lock();
            let Some(peer) = mail.known(device, lane, turn) else { return Ok(()) };
            peer.since = Instant::now();
            peer.stage = Stage::Asked {
                name: name.clone(),
                offer: Box::new(sealed.offer),
                doors: Box::new(doors),
            };
        }
        let body = json!({ "t": kind, "link": name, "hs": sealed.text, "seal": sealed.seal });
        online.signal(&own, device, &body).await
    }

    /// Зовёт устройство, с которым ещё нет общего секрета: без адресов.
    async fn invite_first(
        &self,
        online: &Online,
        lane: Lane,
        (own, device): (&str, &str),
        kind: &str,
        key: &PublicKey,
        turn: u64,
    ) -> Result<()> {
        let name = Uuid::new_v4().to_string();
        let way = Way { hard: Some(false), ..Way::default() };
        let note = serde_json::to_vec(&Invitation { at: now(), way, first: true })?;
        let binding = Binding { id: &name, place: kind, from_device: own, to_device: device };
        let (offer, text) = online.identity.offer(key, binding, &note, None)?;
        {
            let mut mail = online.mail.lock();
            let Some(peer) = mail.known(device, lane, turn) else { return Ok(()) };
            (peer.stage, peer.since) = (Stage::Greeting, Instant::now());
            let waiting = mail.greetings.entry(device.to_owned()).or_default();
            waiting.retain(|one| one.since.elapsed() < ANSWER);
            if waiting.last().is_some_and(|one| one.since.elapsed() < SAME_GREETING) {
                return Ok(());
            }
            if waiting.len() >= GREETINGS_WAITING {
                waiting.remove(0);
            }
            waiting.push(Greeting { name: name.clone(), offer, since: Instant::now() });
        }
        online.signal(own, device, &json!({ "t": kind, "link": name, "hs": text })).await
    }

    /// Нас позвали без адресов: отвечаем только печатью.
    async fn on_first(
        &self,
        online: &Online,
        (own, device): (&str, &str),
        kind: &str,
        name: &str,
        received: Received,
    ) -> Result<()> {
        let (secret, answer) = received.accept()?;
        let key = self.first_seal(online, device, name)?;
        online.mail.lock().plain.remove(device);
        let word = serde_json::to_vec(&json!({ "seal": key }))?;
        let sealed = encode(&Tunnel::new(&secret, false).seal(&word)?);
        let reply = json!({ "t": kind, "link": name, "yes": answer, "box": sealed });
        online.signal(own, device, &reply).await
    }

    /// Ответ на приглашение без адресов: в нём печать или, у старых версий, их адреса.
    fn on_first_answer(
        self: &Arc<Self>,
        online: &Arc<Online>,
        device: &str,
        (name, offer): (&str, Offer),
        answer: &str,
        sealed: &str,
    ) -> Result<()> {
        let mut tunnel = Tunnel::new(&offer.finish(answer)?, true);
        let word: Value = serde_json::from_slice(&tunnel.open(&decode(sealed)?)?)?;
        match word["seal"].as_str() {
            Some(key) => self.take_seal(online, device, name, key)?,
            None => drop(online.mail.lock().plain.insert(device.to_owned())),
        }
        let own = online.device().context("нет устройства")?;
        let waiting = online.mail.lock().greeted(device);
        for (user, lane) in waiting {
            // Продолжаем сами: звать могли и без писем, например ради новой аватарки.
            let keys = self.trusted(online, &user)?;
            if let Some(key) = keys.get(device) {
                self.hand_over(online, &own, (&user, device), key, lane, &[])?;
            }
        }
        Ok(())
    }

    /// Сигнал о прямом соединении. Отправителя подставил сервер, а ключи проверит рукопожатие.
    pub(crate) async fn on_mail(
        self: &Arc<Self>,
        online: &Arc<Online>,
        user: String,
        device: String,
        key: PublicKey,
        lane: Lane,
        body: &Value,
    ) -> Result<()> {
        if body["hi"] == true {
            let mut mail = online.mail.lock();
            mail.offered.remove(&device);
            mail.see([&device]);
            for (_, peer) in mail.peers.iter_mut().filter(|((known, _), _)| *known == device) {
                peer.lost = 0;
                peer.again();
            }
            online.mailbox.notify_one();
            online.lorry.notify_one();
            online.roads.notify_one();
            return Ok(());
        }
        let text = |name: &str| body[name].as_str().context("неполный сигнал");
        let name = text("link")?;
        Uuid::parse_str(name).context("непонятное имя соединения")?;
        if let Ok(answer) = text("yes") {
            return self.on_answer(online, &device, lane, name, answer, text("box")?);
        }

        let own = online.device().context("нет устройства")?;
        let kind = lane.kind(online, &user);
        let binding = Binding { id: name, place: kind, from_device: &device, to_device: &own };
        let opened = self.open_offer(online, &device, &key, binding, text("hs")?, &body["seal"])?;
        let Some((received, note)) = opened else { return Ok(()) };
        let note: Invitation = serde_json::from_slice(&note)?;
        if (now() - note.at).abs() > STALE {
            bail!("приглашение просрочено или часы сбиты");
        }
        // Соединение раскрывает сетевой адрес, поэтому незнакомым его сначала разрешают.
        if user == online.user {
            // Своё устройство уже подтвердили: ключей остальных здесь нет.
        } else if lane == Lane::Media {
            // Во время разговора вопрос уже решён, а без него спрашивать не о чем.
            let talking = online.mail.lock().roads.get(&device).is_some_and(|r| r.user == user);
            if !talking && !self.may_ring(online, &user) {
                return Ok(());
            }
        } else if !self.may_ring(online, &user) {
            return self.ask_permission(online, &user);
        }
        if !self.can_meet(online, &user) {
            return Ok(());
        }
        if note.first {
            if !online.mail.lock().first_time(name) {
                return Ok(());
            }
            return self.on_first(online, (&own, &device), kind, name, received).await;
        }
        let polite = lane != Lane::Media && self.is_polite(online, &user);
        let turn = {
            let mut mail = online.mail.lock();
            if !mail.first_time(name) || mail.is_overtaken(&device, lane, note.at) {
                return Ok(());
            }
            let turn = mail.turn();
            let peer = mail.peer((&user, &device), lane, user == online.user, polite);
            let asking = matches!(peer.stage, Stage::Opening | Stage::Asked { .. });
            // Позвали друг друга разом: соединение начинает устройство с меньшим номером.
            if asking && own < device && peer.since.elapsed() < MISSED {
                return Ok(());
            }
            if own < device {
                peer.set_aside();
                online.forget_former(&device, lane);
            }
            (peer.stage, peer.turn, peer.since) = (Stage::Opening, turn, Instant::now());
            peer.patience = ANSWER;
            peer.up = false;
            peer.flying.clear();
            peer.told.clear();
            mail.agreed(&device, lane, note.at);
            turn
        };
        let way = note.way;
        let doors = Doors::open(&self.plan_for(online, &user)).await?;
        let (secret, answer) = received.accept()?;
        let mut tunnel = Tunnel::new(&secret, false);
        // Версии до 0.6 ждут просто список адресов.
        let ours = match way.hard {
            Some(_) => {
                let mut ours = serde_json::to_value(doors.way())?;
                ours["at"] = json!(now());
                serde_json::to_vec(&ours)?
            }
            None => serde_json::to_vec(&doors.addresses)?,
        };
        let addresses = encode(&tunnel.seal(&ours)?);
        let reply = json!({ "t": kind, "link": name, "yes": answer, "box": addresses });
        // Стучаться начинаем сразу: пока ответ в пути, наш роутер уже откроет дорогу.
        self.open_link(online, &device, lane, turn, (doors, tunnel, way));
        online.signal(&own, &device, &reply).await
    }

    fn on_answer(
        self: &Arc<Self>,
        online: &Arc<Online>,
        device: &str,
        lane: Lane,
        link: &str,
        answer: &str,
        sealed: &str,
    ) -> Result<()> {
        let place = (device.to_owned(), lane);
        let greeting = {
            let mut mail = online.mail.lock();
            let waiting = mail.greetings.get_mut(device);
            waiting.and_then(|list| {
                let index = list.iter().position(|one| one.name == link)?;
                Some(list.remove(index).offer)
            })
        };
        if let Some(offer) = greeting {
            return self.on_first_answer(online, device, (link, offer), answer, sealed);
        }
        let (former, turn, offer, doors) = {
            let mut mail = online.mail.lock();
            let Some(peer) = mail.peers.get_mut(&place) else { return Ok(()) };
            if let Some(index) = peer.former.iter().position(|former| former.name == link) {
                let former = peer.former.remove(index);
                (true, 0, former.offer, former.doors)
            } else {
                let turn = peer.turn;
                match std::mem::replace(&mut peer.stage, Stage::Opening) {
                    Stage::Asked { name, offer, doors } if name == link => {
                        (false, turn, offer, doors)
                    }
                    other => {
                        peer.stage = other;
                        return Ok(());
                    }
                }
            }
        };
        let mut tunnel = Tunnel::new(&offer.finish(answer)?, true);
        let theirs: Value = serde_json::from_slice(&tunnel.open(&decode(sealed)?)?)?;
        let at = theirs["at"].as_i64();
        let way = match theirs.is_array() {
            true => serde_json::from_value::<Vec<SocketAddr>>(theirs)?.into(),
            false => serde_json::from_value(theirs)?,
        };
        let turn = {
            let mut mail = online.mail.lock();
            // После этого ответа собеседник позвал нас сам, и мы уже согласились.
            if former && at.is_some_and(|at| mail.is_overtaken(device, lane, at)) {
                return Ok(());
            }
            if let Some(at) = at {
                mail.agreed(device, lane, at);
            }
            if former {
                let fresh = mail.turn();
                let Some(peer) = mail.peers.get_mut(&place) else { return Ok(()) };
                // Ответ может прийти и на нынешнее: он будет новее и возьмёт верх.
                peer.set_aside();
                (peer.stage, peer.turn) = (Stage::Opening, fresh);
                (peer.since, peer.up) = (Instant::now(), false);
                peer.flying.clear();
                peer.told.clear();
                fresh
            } else {
                if let Some(peer) = mail.peers.get_mut(&place) {
                    peer.former.clear();
                }
                turn
            }
        };
        self.open_link(online, device, lane, turn, (*doors, tunnel, way));
        Ok(())
    }

    fn open_link(
        self: &Arc<Self>,
        online: &Arc<Online>,
        device: &str,
        lane: Lane,
        turn: u64,
        (doors, tunnel, way): (Doors, Tunnel, Way),
    ) {
        let (sender, mut events) = mpsc::unbounded_channel();
        let (asks, wishes) = mpsc::channel(WISHES);
        let user = {
            let mut mail = online.mail.lock();
            let Some(peer) = mail.known(device, lane, turn) else { return };
            // Просьбы о файлах идут сразу к тому, кто читает диск. Не успевает — просьба пропадёт,
            // и её повторят.
            let (session, other) = (Arc::downgrade(online), device.to_owned());
            let tell = move |event| match event {
                LinkEvent::Wish(wish) if lane == Lane::Files => drop(asks.try_send(wish)),
                LinkEvent::Frame(frame) => {
                    if let Some(online) = session.upgrade().filter(|_| lane == Lane::Media)
                        && let Some(road) = online.mail.lock().roads.get(&other)
                    {
                        road.bridge.deliver(&frame);
                    }
                }
                event => drop(sender.send(event)),
            };
            peer.modern = way.hard.is_some();
            peer.fitting = Fitting::default();
            let guest = way.guest.clone().zip(self.visits_in(online, device, &doors));
            let link = Link::start(doors, tunnel, way, tell);
            if let Some((guest, wait)) = guest {
                self.visit(online, guest, wait, link.detour());
            }
            if lane == Lane::Files {
                self.serve(online, &peer.user, link.giver(), wishes);
            }
            peer.stage = Stage::Open(link);
            let user = peer.user.clone();
            mail.join(device);
            user
        };
        online.mailbox.notify_one();
        let (core, session) = (Arc::downgrade(self), Arc::downgrade(online));
        let device = device.to_owned();
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) else {
                    return;
                };
                if let Err(error) = core.on_link(&online, (&user, &device), lane, turn, event).await
                {
                    tracing::warn!("прямое письмо: {error:#}");
                }
            }
        });
    }

    async fn on_link(
        self: &Arc<Self>,
        online: &Arc<Online>,
        (user, device): (&str, &str),
        lane: Lane,
        turn: u64,
        event: LinkEvent,
    ) -> Result<()> {
        // Собеседник вправе отдать письмо и по соединению, которое мы уже сменили на новое.
        if let LinkEvent::Message(data, receipt) = event {
            let own = online.device().context("нет устройства")?;
            if let Some(peer) = online.mail.lock().known(device, lane, turn) {
                peer.heard = turn;
            }
            let mut data: Value = serde_json::from_slice(&data)?;
            if data["signal"].is_object() {
                receipt.confirm();
                let body = data["signal"].take();
                if body["t"] == "crest" {
                    let known = lane == Lane::Letters;
                    return if known {
                        self.on_crest(online, (user, device), body)
                    } else {
                        Ok(())
                    };
                }
                if body["t"] == "vouch" {
                    let known = lane == Lane::Letters;
                    return if known { self.on_vouch(online, user, &body) } else { Ok(()) };
                }
                if body["t"] == "seal" {
                    let known = lane == Lane::Letters;
                    return if known { self.on_seal(online, device, &body) } else { Ok(()) };
                }
                if body["t"] == "carry" {
                    let known = lane == Lane::Letters;
                    let who = (user, device);
                    return if known { self.on_carry(online, who, body).await } else { Ok(()) };
                }
                if body["t"] == "mesh" {
                    let hop = Hop::Known(online.base.clone(), device.to_owned());
                    let known = lane == Lane::Letters;
                    return if known { self.on_mesh(hop, body).await } else { Ok(()) };
                }
                if body["t"] == "book" {
                    let own = lane == Lane::Letters && user == online.user;
                    return if own { self.on_book(online, device, &body) } else { Ok(()) };
                }
                if body["t"] == "circle" {
                    let known = lane == Lane::Letters && online.open().is_some();
                    return if known { self.on_circle(online, user, body) } else { Ok(()) };
                }
                if body["t"] == "friend" {
                    let known = lane == Lane::Letters && online.open().is_some();
                    return if known { self.on_friend_secret(online, user, &body) } else { Ok(()) };
                }
                if body["t"] == "past" {
                    let own = lane == Lane::Letters && user == online.user;
                    return if own { self.on_past(online, device, &body) } else { Ok(()) };
                }
                if body["t"] == "look" {
                    // Только отсюда: такому же сигналу с сервера верить нельзя.
                    let known = lane == Lane::Letters;
                    return if known { self.on_look(online, (user, device), body) } else { Ok(()) };
                }
                let signal = json!({ "to": own, "from": user, "device": device, "body": body });
                self.on_signal(online, signal).await;
                return Ok(());
            }
            let packet: Packet = serde_json::from_value(data)?;
            self.read(online, &own, packet.open_from(&own, user, device)).await?;
            receipt.confirm();
            return Ok(());
        }
        if matches!(event, LinkEvent::Up)
            && self.person(online, user).is_some_and(|person| !person.met)
        {
            self.change_account(online, |account| {
                account.people.entry(user.to_owned()).or_default().met = true;
            })?;
        }
        let mut got = None;
        let meet = matches!(event, LinkEvent::Up) && lane == Lane::Letters;
        let gone = matches!(event, LinkEvent::Down { reached: true });
        {
            let mut mail = online.mail.lock();
            let Some(peer) = mail.known(device, lane, turn) else { return Ok(()) };
            match event {
                LinkEvent::Up => {
                    tracing::info!("прямое соединение установлено: {lane:?}");
                    peer.up = true;
                    peer.lost = 0;
                    peer.pause = FIRST_PAUSE;
                }
                LinkEvent::Delivered(tag) => match peer.told.remove(&tag) {
                    Some(told) => drop(told.send(())),
                    None => got = peer.flying.remove(&tag),
                },
                LinkEvent::Down { reached: true } => {
                    peer.rest(true);
                    peer.retry = Instant::now() + Duration::from_secs(1);
                }
                LinkEvent::Down { reached: false } => {
                    peer.lost += 1;
                    peer.rest(true);
                    self.touch();
                }
                LinkEvent::Message(..) | LinkEvent::Wish(_) | LinkEvent::Frame(_) => {}
            }
        }
        if meet {
            self.vouch_to(online, device);
            self.renew_seal(online, device)?;
            self.say_look(online, user, device);
            self.meet_member(online, user);
            self.ask_crests(online, user, device);
            self.give(online, device);
            self.mesh_up(&Hop::Known(online.base.clone(), device.to_owned()));
            if user == online.user {
                self.say_book(online, device, false);
            }
        }
        if gone {
            // Пропал собеседник или это у нас другой адрес? Заодно узнаем, жива ли связь, по
            // которой пойдут новые адреса.
            online.recheck();
        }
        if let Some(id) = got {
            self.delivered(online, device, id, user == online.user)?;
        }
        match lane {
            Lane::Letters => online.mailbox.notify_one(),
            Lane::Files => online.lorry.notify_one(),
            Lane::Media => online.roads.notify_one(),
        }
        Ok(())
    }

    /// Устройство получило письмо: напрямую или через попутчика.
    pub(crate) fn delivered(
        &self,
        online: &Online,
        device: &str,
        id: Uuid,
        own: bool,
    ) -> Result<()> {
        self.receipt(online, device, id, own)?;
        self.uncast(online, id, own, device);
        Ok(())
    }

    /// Помечает письмо дошедшим. О бутылке, в которой оно плыло, заботится тот, кто позвал.
    pub(crate) fn receipt(&self, online: &Online, device: &str, id: Uuid, own: bool) -> Result<()> {
        let first = self.change_account(online, |account| {
            let mut parcels = account.outbox.iter_mut();
            let parcel = parcels.find(|p| p.id == id && p.is_own() == own)?;
            let first = parcel.is_waiting().then(|| parcel.chat());
            parcel.done.insert(device.to_owned());
            first
        })?;
        if let Some(chat) = first {
            self.emit(Event::Delivered { base: online.base.clone(), chat, id });
        }
        self.unlend(online, id, own, device);
        online.mailbox.notify_one();
        Ok(())
    }

    /// Незнакомый человек хочет написать: показываем его и ждём, что решит хозяин.
    pub(crate) fn ask_permission(&self, online: &Online, user: &str) -> Result<()> {
        let person = self.person(online, user).unwrap_or_default();
        if person.blocked || person.asks {
            return Ok(());
        }
        self.change_account(online, |account| {
            account.people.entry(user.to_owned()).or_default().asks = true;
            let chat = account.chats.entry(dm(user)).or_default();
            chat.last = chat.last.max(now());
        })?;
        self.emit(Event::Alert(Alert {
            base: online.base.clone(),
            chat: dm(user),
            title: person.name,
            text: "Хочет написать вам".to_owned(),
            quote: false,
        }));
        Ok(())
    }

    /// Говорит знакомым, а если они названы — только этим людям, что мы на связи: у кого есть для
    /// нас письма, те отдадут их сразу.
    pub(crate) fn greet(self: &Arc<Self>, online: &Arc<Online>, users: Option<&[String]>) {
        let Some(own) = online.device() else { return };
        let devices: Vec<(String, &str)> = self.account(online, |account| {
            // Соседи по серверу увидят нас в списке присутствующих, отдельно их не зовём.
            let wanted = account.people.iter().filter(|(id, person)| {
                let near = person.contact || **id == online.user;
                !person.blocked && users.map_or(near, |users| users.contains(id))
            });
            let mut devices: Vec<_> = wanted
                .flat_map(|(id, person)| {
                    let kind = Lane::Letters.kind(online, id);
                    // Свои неподтверждённые тоже должны узнать, что в аккаунт вошли: кроме самого
                    // приветствия им ничего не говорим.
                    let strangers = (**id == online.user).then_some(&person.strangers);
                    let devices = person.devices.keys();
                    let devices = devices.chain(strangers.into_iter().flat_map(|all| all.keys()));
                    devices.map(move |device| (device.clone(), kind))
                })
                .filter(|(device, _)| *device != own)
                .collect();
            // Свои устройства первыми: их немного, и они не должны потеряться в толпе.
            devices.sort_by_key(|(_, kind)| *kind == "mail");
            devices.truncate(GREETINGS);
            devices
        });
        let online = online.clone();
        let mut hello = json!({ "hi": true });
        if let Some(open) = online.open() {
            hello["card"] = open.card();
        }
        tokio::spawn(async move {
            let mut chances = GREETING_TRIES;
            for (device, kind) in devices {
                hello["t"] = json!(kind);
                // Без этого слова письма для нас подождут лишние минуты.
                while online.signal(&own, &device, &hello).await.is_err() {
                    chances -= 1;
                    if chances == 0 {
                        return;
                    }
                    tokio::time::sleep(MISSED).await;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parcel(letter: Letter, channel: Option<&str>, to: &str) -> Parcel {
        let channel = channel.map(str::to_owned);
        let (to, done) = (BTreeSet::from([to.to_owned()]), BTreeSet::new());
        Parcel { id: Uuid::new_v4(), at: now(), channel, letter, to, done, edition: 0 }
    }

    /// Кого как часто зовём в худшем случае.
    #[test]
    fn silent_friends_are_called_rarely_and_unreachable_ones_often() {
        let settle = |post: &mut Post, own, polite, answered| {
            let peer = post.peer(("anna", "phone"), Lane::Letters, own, polite);
            peer.hurry();
            (0..12).for_each(|_| peer.rest(answered));
            peer.pause
        };
        let mut post = Post::default();
        assert_eq!(settle(&mut post, false, true, false), PATIENT_PAUSE);
        assert_eq!(settle(&mut post, false, true, true), LAST_PAUSE, "в сети, но не достучаться");
        // Долго молчал, вернулся, но соединиться сразу не вышло: следующая попытка скоро.
        settle(&mut post, false, true, false);
        let peer = post.peer(("anna", "phone"), Lane::Letters, false, true);
        peer.rest(true);
        assert!(peer.retry <= Instant::now() + LAST_PAUSE);
        assert_eq!(settle(&mut post, false, false, false), LAST_PAUSE, "незнакомый");
        assert_eq!(settle(&mut post, true, false, false), PATIENT_PAUSE, "своё устройство");
        // Появился на общем сервере — зовём сразу.
        settle(&mut post, false, true, false);
        let retry = |post: &Post| post.peers[&("phone".to_owned(), Lane::Letters)].retry;
        post.wake(&BTreeSet::from(["tablet".to_owned()]));
        assert!(retry(&post) > Instant::now() + LAST_PAUSE);
        post.wake(&BTreeSet::from(["phone".to_owned()]));
        assert!(retry(&post) <= Instant::now());
        // Нет в сети наверняка: почти не зовём, даже когда ему пишут, но появление видим сразу.
        let peer = post.peer(("anna", "phone"), Lane::Letters, false, true);
        peer.absent = true;
        peer.rest(false);
        peer.nudge();
        assert!(retry(&post) > Instant::now() + PATIENT_PAUSE);
        post.wake(&BTreeSet::from(["phone".to_owned()]));
        assert!(retry(&post) <= Instant::now());
        post.patient = true;
        assert_eq!(settle(&mut post, false, false, true), PATIENT_PAUSE, "чужие узлы");
    }

    #[test]
    fn a_new_letter_does_not_make_pauses_short_again() {
        let mut post = Post::default();
        let peer = post.peer(("anna", "phone"), Lane::Letters, false, true);
        (0..12).for_each(|_| peer.rest(false));
        peer.nudge();
        assert!(peer.retry > Instant::now(), "звали только что");
        peer.since = Instant::now().checked_sub(LAST_PAUSE * 2).unwrap();
        peer.nudge();
        assert!(peer.retry <= Instant::now());
        assert_eq!(peer.pause, PATIENT_PAUSE);
    }

    #[test]
    fn a_big_server_is_called_in_portions() {
        let mut post = Post::default();
        post.calls.extend([Instant::now(); CALLS - 1]);
        assert!(post.rush().is_none());
        post.calls.push_back(Instant::now());
        assert!(post.rush().unwrap() <= Duration::from_secs(1));
        let past = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        post.calls = VecDeque::from([past; CALLS]);
        assert!(post.rush().is_none());
    }

    #[test]
    fn copy_for_own_devices_belongs_to_the_same_chat_but_is_not_waited_for() {
        let note = || Note { text: "привет".to_owned(), ..Note::default() };
        let sent = parcel(Letter::Text(note()), None, "friend");
        let own = Letter::Own { with: Some("friend".into()), note: note() };
        let own = parcel(own, None, "me");
        assert_eq!((sent.chat(), own.chat()), ("dm:friend".into(), "dm:friend".into()));
        assert!(sent.is_waiting() && !own.is_waiting());
        let own = parcel(Letter::Own { with: None, note: note() }, Some("c1"), "me");
        assert_eq!(own.chat(), "ch:c1");
    }

    #[test]
    fn mail_kept_by_older_versions_is_still_read() {
        let old = r#"{"id":"6f2a2d0e-58a1-4a63-b0c5-0f8f7a0c9d11","at":5,"channel":null,
            "letter":{"kind":"text","text":"a"},"to":["friend"],"done":[]}"#;
        assert!(serde_json::from_str::<Parcel>(old).unwrap().is_waiting());
        // И наоборот: обычное письмо выглядит так же, как у версий до 0.6.
        let own = Letter::Own { with: None, note: Note { text: "a".into(), ..Note::default() } };
        let own = serde_json::to_value(own).unwrap();
        assert_eq!(own, json!({ "kind": "own", "with": null, "text": "a" }));
    }
}
