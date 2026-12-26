//! Доставка сообщений напрямую: сервер не видит их даже зашифрованными.
//!
//! Он — или публичный узел, если аккаунта нет, — лишь передаёт адреса устройств, запечатанные их
//! ключами. Пока собеседника нет на связи,
//! письмо ждёт здесь, в запечатанном хранилище отправителя, и уходит, когда в сети оба.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use p2c_crypto::{Binding, Offer, PublicKey, decode, encode};
use p2c_direct::{Doors, Event as LinkEvent, FileId, Link, Portion, Tunnel, Way};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use uuid::Uuid;

use crate::core::{Core, Online, channel, dm, now};
use crate::face::Fitting;
use crate::model::*;
use crate::road::Road;
use crate::store::{Account, Trust};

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
/// Сколько опаздывают приглашения. Дольше помнить нельзя: часы собеседника могли перевести.
const OVERTAKEN: Duration = Duration::from_secs(30);
const FIRST_PAUSE: Duration = Duration::from_secs(5);
const LAST_PAUSE: Duration = Duration::from_secs(60);
const PATIENT_PAUSE: Duration = Duration::from_secs(600);
const QUIET: Duration = Duration::from_secs(3600);
/// Скольким устройствам сказать, что мы снова на связи.
const GREETINGS: usize = 150;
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
    done: BTreeSet<String>,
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
struct Packet {
    id: Uuid,
    at: i64,
    channel: Option<String>,
    body: String,
}

/// Что запечатано в приглашении.
#[derive(Serialize, Deserialize)]
struct Invitation {
    at: i64,
    #[serde(flatten)]
    way: Way,
}

#[derive(Default)]
pub(crate) struct Post {
    /// Сигналы идут через публичные узлы.
    pub patient: bool,
    peers: HashMap<(String, Lane), Peer>,
    /// Устройства, с которыми сейчас идёт разговор.
    pub roads: BTreeMap<String, Road>,
    /// Виденные приглашения: повторно на них не отвечают.
    seen: VecDeque<String>,
    /// Метки недавних сигналов: один мог прийти и напрямую, и через сервер. Отдельно от
    /// приглашений, чтобы поток сигналов не вытеснил их и старое не приняли снова.
    marks: VecDeque<String>,
    /// Когда мы в последний раз договорились с устройством о соединении.
    agreed: HashMap<(String, Lane), (i64, Instant)>,
    /// Кого уже звали посмотреть на новую аватарку: пока устройство молчит, второй раз не зовём.
    offered: BTreeSet<String>,
    next: u64,
}

struct Peer {
    user: String,
    stage: Stage,
    /// Номер попытки: новости о прошлых уже ничего не значат.
    turn: u64,
    retry: Instant,
    pause: Duration,
    /// Реже этого не пробуем.
    last_pause: Duration,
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
    fn new(user: &str, last_pause: Duration) -> Self {
        let now = Instant::now();
        Self {
            user: user.to_owned(),
            stage: Stage::Idle,
            turn: 0,
            retry: now,
            pause: FIRST_PAUSE,
            last_pause,
            patience: ANSWER,
            former: Vec::new(),
            since: now,
            lost: 0,
            up: false,
            flying: BTreeMap::new(),
            told: BTreeMap::new(),
            modern: false,
            fitting: Fitting::default(),
        }
    }

    /// Попытка не удалась: следующая будет позже, и каждый раз — реже.
    fn rest(&mut self) {
        (self.stage, self.up) = (Stage::Idle, false);
        self.flying.clear();
        self.told.clear();
        self.retry = Instant::now() + self.pause;
        self.pause = (self.pause * 2).min(self.last_pause);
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
        if matches!(self.stage, Stage::Asked { .. }) {
            self.patience = self.patience.min(self.since.elapsed() + JUST_BACK);
        }
    }
}

impl Post {
    fn peer(&mut self, user: &str, device: &str, lane: Lane, own: bool) -> &mut Peer {
        // Лишний раз чужие узлы не беспокоим: человек сам скажет, что вернулся. Своё устройство
        // может молчать месяцами, а вернувшись, тоже скажет само.
        let last = if self.patient || own { PATIENT_PAUSE } else { LAST_PAUSE };
        self.peers.entry((device.to_owned(), lane)).or_insert_with(|| Peer::new(user, last))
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
        if !peer.up || !peer.modern {
            return None;
        }
        link.send(tag, serde_json::to_vec(&json!({ "signal": body })).ok()?).ok()?;
        let (done, told) = oneshot::channel();
        peer.told.insert(tag, done);
        Some(told)
    }

    /// Говорит устройству то, что повторять незачем: не дошло сейчас — скажем при новой встрече.
    pub fn whisper(&mut self, device: &str, body: &Value) {
        let tag = self.turn();
        let peer = self.peers.get(&(device.to_owned(), Lane::Letters));
        if let Some(peer) = peer.filter(|peer| peer.up && peer.modern)
            && let Stage::Open(link) = &peer.stage
            && let Ok(data) = serde_json::to_vec(&json!({ "signal": body }))
        {
            let _ = link.send(tag, data);
        }
    }

    pub fn fitting(&mut self, device: &str) -> &mut Fitting {
        let known = self.peers.entry((device.to_owned(), Lane::Letters));
        &mut known.or_insert_with(|| Peer::new("", LAST_PAUSE)).fitting
    }

    /// Внешность сменилась: возвращает, кому сказать сразу, а остальных можно позвать снова.
    pub fn show_again(&mut self) -> Vec<(String, String)> {
        self.offered.clear();
        let peers = self.peers.iter().filter(|((_, lane), peer)| *lane == Lane::Letters && peer.up);
        peers.map(|((device, _), peer)| (peer.user.clone(), device.clone())).collect()
    }

    /// Стоит ли звать устройство ради одной только аватарки.
    fn may_offer(&mut self, device: &str) -> bool {
        match self.peers.get(&(device.to_owned(), Lane::Letters)) {
            Some(Peer { stage: Stage::Open(_), .. }) => false,
            Some(Peer { stage: Stage::Opening | Stage::Asked { .. }, .. }) => true,
            Some(peer) if peer.retry > Instant::now() => false,
            _ => self.offered.insert(device.to_owned()),
        }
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

    /// Проверяет открытые соединения: адрес мог смениться у нас или у собеседника.
    pub fn check(&self) {
        for peer in self.peers.values() {
            if let Stage::Open(link) = &peer.stage {
                link.check();
            }
        }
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
        let (people, channel) = self.addressees(online, chat)?;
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
        let mut parcels = Vec::new();
        if let Letter::Text(note) = &letter
            && !self.own_others(online).is_empty()
        {
            let with = people.first().filter(|_| channel.is_none()).cloned();
            let letter = Letter::Own { with, note: note.clone() };
            parcels.push((letter, BTreeSet::from([online.user.clone()])));
        }
        if !people.is_empty() {
            parcels.push((letter, people.into_iter().collect()));
        }
        let at = now();
        self.change_account(online, |account| {
            let outbox = &mut account.outbox;
            if outbox.iter().filter(|parcel| !parcel.is_own()).count() >= MAX_WAITING {
                bail!("Слишком много недоставленных сообщений: дождитесь, пока они уйдут");
            }
            // Из-за выключенного телефона разговор останавливать незачем: старое он пропустит.
            if outbox.iter().filter(|parcel| parcel.is_own()).count() >= MAX_WAITING {
                let oldest = outbox.iter().position(Parcel::is_own);
                oldest.map(|oldest| outbox.remove(oldest));
            }
            for (letter, to) in parcels {
                for peer in online.mail.lock().peers.values_mut() {
                    // Человек мог появиться только что; но и дёргать его на каждую букву незачем.
                    if to.contains(&peer.user) && peer.since.elapsed() > FIRST_PAUSE {
                        peer.hurry();
                    }
                }
                let channel = channel.clone();
                outbox.push(Parcel { id, at, channel, letter, to, done: BTreeSet::new() });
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
        let idle = waiting.is_empty() && unseen.is_empty();
        let Some(own) = online.device().filter(|_| !idle) else { return Ok(QUIET) };
        let users: BTreeSet<&String> = waiting.iter().flat_map(|parcel| &parcel.to).collect();
        let users: Vec<String> = users.into_iter().cloned().collect();
        if let Err(error) = self.learn(online, &users, false).await {
            tracing::info!("ключи: {}", p2c_net::explain(&error));
        }
        self.tidy(online)?;

        let mut next = QUIET;
        for user in &users {
            // После сверки новому ключу молча не доверяем: письма подождут решения человека.
            let Ok(keys) = self.trusted(online, user) else { continue };
            if self.person(online, user).is_some_and(|person| person.blocked) {
                continue;
            }
            for (device, key) in keys.into_iter().filter(|(device, _)| *device != own) {
                let wanted =
                    |parcel: &&Parcel| parcel.to.contains(user) && !parcel.done.contains(&device);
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
                }
            }
        }
        for (user, device, key) in &unseen {
            if online.mail.lock().may_offer(device) {
                let who = (user.as_str(), device.as_str());
                let pause = self.hand_over(online, &own, who, key, Lane::Letters, &[])?;
                next = next.min(pause);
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
                    let devices = account.people.get(user).map(|person| &person.devices);
                    let waits = devices.is_none_or(|devices| {
                        let mut left = devices.keys().filter(|id| !parcel.done.contains(*id));
                        devices.is_empty() || left.any(|id| Some(id) != own.as_ref())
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
        let mut mail = online.mail.lock();
        let turn = mail.turn();
        let mut tag = turn;
        let peer = mail.peer(user, device, lane, user == online.user);
        match &peer.stage {
            Stage::Open(link) => {
                for parcel in parcels {
                    if peer.flying.len() >= FLYING {
                        break;
                    }
                    if peer.flying.values().any(|id| *id == parcel.id) {
                        continue;
                    }
                    let binding = Binding {
                        id: &parcel.id.to_string(),
                        place: parcel.channel.as_deref().unwrap_or_default(),
                        from_device: own,
                        to_device: device,
                    };
                    let text = serde_json::to_vec(&parcel.letter)?;
                    let packet = Packet {
                        id: parcel.id,
                        at: parcel.at,
                        channel: parcel.channel.clone(),
                        body: online.identity.seal(key, binding, &text)?,
                    };
                    tag += 1;
                    link.send(tag, serde_json::to_vec(&packet)?)?;
                    peer.flying.insert(tag, parcel.id);
                }
                mail.next = tag;
                Ok(QUIET)
            }
            Stage::Opening | Stage::Asked { .. } if peer.since.elapsed() < peer.patience => {
                Ok(peer.patience.saturating_sub(peer.since.elapsed()))
            }
            Stage::Asked { .. } if peer.patience < ANSWER => {
                // Приглашение его не застало: зовём заново без паузы.
                if own < device {
                    peer.set_aside();
                    online.forget_former(device, lane);
                }
                peer.rest();
                peer.hurry();
                peer.patience = ANSWER;
                Ok(Duration::from_millis(10))
            }
            Stage::Opening | Stage::Asked { .. } => {
                peer.rest();
                Ok(peer.retry - Instant::now())
            }
            Stage::Idle if peer.retry > Instant::now() => Ok(peer.retry - Instant::now()),
            Stage::Idle => {
                (peer.stage, peer.turn, peer.since) = (Stage::Opening, turn, Instant::now());
                peer.patience = ANSWER;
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
        let doors = Doors::open(&self.plan_for(online, user)).await?;
        let name = Uuid::new_v4().to_string();
        let note = Invitation { at: now(), way: doors.way() };
        let binding = Binding { id: &name, place: kind, from_device: &own, to_device: device };
        let (offer, sealed) = online.identity.offer(key, binding, &serde_json::to_vec(&note)?)?;
        {
            let mut mail = online.mail.lock();
            let Some(peer) = mail.known(device, lane, turn) else { return Ok(()) };
            peer.since = Instant::now();
            peer.stage =
                Stage::Asked { name: name.clone(), offer: Box::new(offer), doors: Box::new(doors) };
        }
        online.signal(&own, device, &json!({ "t": kind, "link": name, "hs": sealed })).await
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
        let (received, note) = online.identity.receive(&key, binding, text("hs")?)?;
        let note: Invitation = serde_json::from_slice(&note)?;
        if (now() - note.at).abs() > STALE {
            bail!("приглашение просрочено или часы сбиты");
        }
        // Соединение раскрывает сетевой адрес, поэтому незнакомым его сначала разрешают.
        if user == online.user {
            if self.has_stranger(online) {
                return Ok(());
            }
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
        let turn = {
            let mut mail = online.mail.lock();
            if !mail.first_time(name) || mail.is_overtaken(&device, lane, note.at) {
                return Ok(());
            }
            let turn = mail.turn();
            let peer = mail.peer(&user, &device, lane, user == online.user);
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
            let link = Link::start(doors, tunnel, way, tell);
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
            let mut data: Value = serde_json::from_slice(&data)?;
            if data["signal"].is_object() {
                receipt.confirm();
                let body = data["signal"].take();
                if body["t"] == "look" {
                    // Только отсюда: такому же сигналу с сервера верить нельзя.
                    let known = lane == Lane::Letters;
                    return if known { self.on_look(online, (user, device), body) } else { Ok(()) };
                }
                let signal = json!({ "to": own, "from": user, "device": device, "body": body });
                self.on_signal(online, signal).await;
                return Ok(());
            }
            let Packet { id, at, channel, body } = serde_json::from_value(data)?;
            let letter = Envelope {
                mail: String::new(),
                id,
                to: own.clone(),
                from: user.to_owned(),
                device: device.to_owned(),
                channel,
                body,
                // Часы отправителя могут врать, но не письма из будущего же показывать.
                at: if at > now() - KEEP { at.min(now()) } else { now() },
            };
            self.read(online, &own, letter).await?;
            receipt.confirm();
            return Ok(());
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
                    peer.rest();
                    peer.retry = Instant::now() + Duration::from_secs(1);
                }
                LinkEvent::Down { reached: false } => {
                    peer.lost += 1;
                    peer.rest();
                    self.touch();
                }
                LinkEvent::Message(..) | LinkEvent::Wish(_) | LinkEvent::Frame(_) => {}
            }
        }
        if meet {
            self.say_look(online, user, device);
        }
        if gone {
            // Пропал собеседник или это у нас другой адрес? Заодно узнаем, жива ли связь, по
            // которой пойдут новые адреса.
            online.recheck();
        }
        if let Some(id) = got {
            let first = self.change_account(online, |account| {
                let own = user == online.user;
                let mut parcels = account.outbox.iter_mut();
                let parcel = parcels.find(|p| p.id == id && p.is_own() == own)?;
                let first = parcel.is_waiting().then(|| parcel.chat());
                parcel.done.insert(device.to_owned());
                first
            })?;
            if let Some(chat) = first {
                self.emit(Event::Delivered { base: online.base.clone(), chat, id });
            }
        }
        match lane {
            Lane::Letters => online.mailbox.notify_one(),
            Lane::Files => online.lorry.notify_one(),
            Lane::Media => online.roads.notify_one(),
        }
        Ok(())
    }

    /// Незнакомый человек хочет написать: показываем его и ждём, что решит хозяин.
    pub(crate) fn ask_permission(&self, online: &Online, user: &str) -> Result<()> {
        let person = self.person(online, user).unwrap_or_default();
        if person.blocked || person.asks || person.trust == Trust::Changed {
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
        }));
        Ok(())
    }

    /// Говорит знакомым, что мы на связи: у кого есть для нас письма, те отдадут их сразу.
    pub(crate) fn greet(self: &Arc<Self>, online: &Arc<Online>, user: Option<&str>) {
        let Some(own) = online.device() else { return };
        let devices: Vec<(String, &str)> = self.account(online, |account| {
            let neighbours = account.servers.iter().flat_map(|server| &server.members);
            let neighbours: BTreeSet<&String> = neighbours.map(|member| &member.id).collect();
            let wanted = account.people.iter().filter(|(id, person)| {
                let near = person.contact || neighbours.contains(id) || **id == online.user;
                !person.blocked && user.map_or(near, |user| user == *id)
            });
            let mut devices: Vec<_> = wanted
                .flat_map(|(id, person)| {
                    let kind = Lane::Letters.kind(online, id);
                    person.devices.keys().map(move |device| (device.clone(), kind))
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
            for (device, kind) in devices {
                hello["t"] = json!(kind);
                if online.signal(&own, &device, &hello).await.is_err() {
                    return;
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
        Parcel { id: Uuid::new_v4(), at: now(), channel, letter, to, done }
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
