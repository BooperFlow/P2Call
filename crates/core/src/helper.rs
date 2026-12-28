//! Помощники: незнакомые люди одной базы, которые передают друг другу бутылки ([`crate::mesh`]).
//!
//! База знакомит их под одноразовыми именами: ни логина, ни настоящего ключа устройства сосед не
//! узнаёт. Ключ тоже одноразовый, живёт только в памяти и меняется с каждым запуском. IP-адрес
//! помощник увидит, только если человек это разрешил; иначе соединение идёт через медиасервер, а
//! если его нет, не открывается вовсе.

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use p2c_crypto::{Binding, Identity, Offer, PublicKey, Tunnel, decode, encode};
use p2c_direct::{Doors, Event as LinkEvent, Link, Plan, Way};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::Instant;
use uuid::Uuid;

use crate::core::{Core, Online, now};
use crate::mesh::{Hop, dice, shuffle};

/// Сколько помощников ищем сами и скольких терпим всего.
const WANT: usize = if cfg!(target_os = "android") { 2 } else { 3 };
const MOST: usize = 8;
/// Как часто напоминать базе о себе. Каждое соединение стоит ей двух сигналов.
const AGAIN: Duration = Duration::from_secs(2 * 60 * 60);
/// Есть что отдать, а соседей нет: ждать незачем, но и частить тоже.
const SOON: Duration = Duration::from_secs(600);
/// База старая или не отвечает.
const LATER: Duration = Duration::from_secs(6 * 60 * 60);
const ANSWER: Duration = Duration::from_secs(8);
/// Молчащего ждём недолго и зовём следующего: он, скорее всего, уже вышел. Опоздавший ответ примем.
const NEXT: Duration = Duration::from_secs(3);
/// Скольких друзей позвать, если соседей нет совсем.
const FRIENDS: usize = 3;
const LOOK: Duration = Duration::from_millis(250);
/// Старше этого приглашение — повтор чужой записи.
const STALE: i64 = 5 * 60 * 1000;

enum Stage {
    Asked { name: String, offer: Box<Offer>, doors: Box<Doors> },
    Opening,
    Open(Link),
}

struct Peer {
    stage: Stage,
    /// Какое это по счёту соединение: событие прежнего нынешнего не касается.
    turn: u64,
    up: bool,
    since: Instant,
}

#[derive(Default)]
pub(crate) struct Helpers {
    /// Одноразовый ключ.
    identity: Option<Arc<Identity>>,
    /// Одноразовое имя в этой базе.
    token: Option<String>,
    peers: HashMap<String, Peer>,
    turn: u64,
    asked: Option<Instant>,
    /// Когда сами звали друзей.
    called: Option<Instant>,
    /// Правило поменяли: базе надо сказать, что мы больше не помогаем.
    leaving: bool,
    said: u64,
    /// Уже виденные приглашения.
    seen: Vec<String>,
}

#[derive(Deserialize)]
struct Volunteers {
    me: String,
    others: Vec<Volunteer>,
}

#[derive(Deserialize)]
struct Volunteer {
    id: String,
    key: String,
}

#[derive(Serialize, Deserialize)]
struct Invitation {
    at: i64,
    way: Way,
}

impl Helpers {
    pub fn near(&self) -> Vec<String> {
        self.peers.iter().filter(|(_, peer)| peer.up).map(|(token, _)| token.clone()).collect()
    }

    pub fn say(&mut self, token: &str, word: &Value) -> bool {
        self.said += 1;
        let Some(Peer { stage: Stage::Open(link), up: true, .. }) = self.peers.get(token) else {
            return false;
        };
        serde_json::to_vec(word).is_ok_and(|data| link.send(self.said, data).is_ok())
    }

    fn put(&mut self, token: &str, stage: Stage) -> u64 {
        self.turn += 1;
        let peer = Peer { stage, turn: self.turn, up: false, since: Instant::now() };
        self.peers.insert(token.to_owned(), peer);
        self.turn
    }

    fn tidy(&mut self) {
        self.peers.retain(|_, peer| {
            matches!(peer.stage, Stage::Open(_)) || peer.since.elapsed() < 2 * ANSWER
        });
    }

    fn first_time(&mut self, name: &str) -> bool {
        let new = !self.seen.iter().any(|known| known == name);
        if new {
            self.seen.push(name.to_owned());
            let extra = self.seen.len().saturating_sub(200);
            self.seen.drain(..extra);
        }
        new
    }
}

fn is_alone(online: &Online) -> bool {
    online.mail.lock().near().is_empty() && online.helpers.lock().near().is_empty()
}

/// Ждёт, не удерживая приложение в памяти.
async fn wait(session: &Weak<Online>, limit: Duration, check: impl Fn(&Online) -> bool) -> bool {
    let end = Instant::now() + limit;
    loop {
        if session.upgrade().is_none_or(|online| check(&online)) {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        tokio::time::sleep(LOOK).await;
    }
}

impl Core {
    /// Как соединяться с незнакомыми помощниками; пусто — никак.
    fn helper_plan(&self, online: &Online) -> Option<Plan> {
        let settings = self.settings();
        let open = settings.strangers == Some(true) && !settings.hide_address;
        let able = settings.carry && online.open().is_none() && (open || online.has_relay());
        able.then(|| online.plan(self.voice.stun(online), open))
    }

    /// Ответ на вопрос, соединяться ли с незнакомыми людьми своих баз.
    pub fn let_strangers(self: &Arc<Self>, on: bool) -> Result<()> {
        self.set_settings(crate::Settings { strangers: Some(on), ..self.settings() })
    }

    /// Стоит ли спросить человека: без ответа и медиасервера помощников в базе не будет.
    pub(crate) fn asks_about_strangers(&self, online: &Online) -> bool {
        let settings = self.settings();
        settings.carry
            && settings.strangers.is_none()
            && !settings.hide_address
            && online.open().is_none()
            && online.lacks_relay()
    }

    pub(crate) fn helper_rule_changed(&self, online: &Online) {
        // Прежние соединения открыты по прежнему правилу.
        *online.helpers.lock() = Helpers { leaving: true, ..Helpers::default() };
        online.relays.notify_one();
    }

    pub(crate) fn keep_helpers(
        self: &Arc<Self>,
        online: &Arc<Online>,
    ) -> tokio::task::JoinHandle<()> {
        let (core, session) = (Arc::downgrade(self), Arc::downgrade(online));
        let bell = online.relays.clone();
        tokio::spawn(async move {
            // Пусть сначала узнаются ключи, знакомые и медиасервер.
            tokio::time::sleep(Duration::from_secs(2)).await;
            loop {
                // Пока ждём ответов, приложение не держим: его могут закрыть.
                let pause = Self::seek_helpers(&core, &session).await.unwrap_or_else(|error| {
                    tracing::info!("помощники: {}", p2c_net::explain(&error));
                    if p2c_net::is_missing(&error) { LATER } else { SOON }
                });
                if let Err(error) = Self::seek_friends(&core, &session).await {
                    tracing::info!("соседи: {error:#}");
                }
                if session.strong_count() == 0 {
                    return;
                }
                tokio::select! {
                    () = tokio::time::sleep(pause) => {}
                    () = bell.notified() => {}
                }
            }
        })
    }

    async fn seek_helpers(core: &Weak<Self>, session: &Weak<Online>) -> Result<Duration> {
        let (own, others) = {
            let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) else {
                return Ok(AGAIN);
            };
            match core.ask_volunteers(&online).await? {
                Ok(found) => found,
                Err(pause) => return Ok(pause),
            }
        };
        for Volunteer { id, key } in others {
            {
                let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) else {
                    return Ok(AGAIN);
                };
                let (near, known) = {
                    let helpers = online.helpers.lock();
                    (helpers.near().len(), helpers.peers.contains_key(&id))
                };
                if near >= WANT {
                    break;
                }
                if known {
                    continue;
                }
                if let Err(error) = core.invite_helper(&online, &own, &id, &key).await {
                    tracing::info!("помощник: {}", p2c_net::explain(&error));
                    continue;
                }
            }
            // По одному: вдруг хватит первого.
            wait(session, NEXT, |online| online.helpers.lock().near().contains(&id)).await;
        }
        // Все сразу к базе не придут.
        Ok(AGAIN + Duration::from_secs(dice(1200) as u64))
    }

    /// Записывается в помощники и узнаёт о других. Если ещё рано или нельзя, говорит, когда зайти
    /// снова.
    async fn ask_volunteers(
        &self,
        online: &Online,
    ) -> Result<std::result::Result<(String, Vec<Volunteer>), Duration>> {
        let Some(own) = online.device().filter(|_| *online.connected.lock()) else {
            return Ok(Err(Duration::from_secs(5)));
        };
        if self.helper_plan(online).is_none() {
            let leaving = std::mem::take(&mut online.helpers.lock().leaving);
            if leaving && online.open().is_none() {
                let arguments = json!({ "p_device": own });
                online.client()?.call::<Value>("leave_relays", arguments).await?;
            }
            return Ok(Err(AGAIN));
        }
        let identity = {
            let mut helpers = online.helpers.lock();
            helpers.tidy();
            let pause = if helpers.near().len() < WANT { SOON } else { AGAIN };
            let left = helpers.asked.and_then(|at| pause.checked_sub(at.elapsed()));
            if let Some(left) = left.filter(|left| !left.is_zero()) {
                return Ok(Err(left));
            }
            helpers.asked = Some(Instant::now());
            match &helpers.identity {
                Some(identity) => identity.clone(),
                None => helpers.identity.insert(Arc::new(Identity::generate()?)).clone(),
            }
        };
        let arguments = json!({ "p_device": own, "p_key": identity.public.to_text() });
        let Volunteers { me, mut others } = online.client()?.call("join_relays", arguments).await?;
        online.helpers.lock().token = Some(me);
        shuffle(&mut others);
        Ok(Ok((own, others)))
    }

    /// Соединения открываются по делу, а бутылка для нас может лежать у друга, которому сказать
    /// нечего. Поэтому без единого соседа зовём кого-нибудь сами.
    async fn seek_friends(core: &Weak<Self>, session: &Weak<Online>) -> Result<()> {
        let friends = {
            let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) else {
                return Ok(());
            };
            core.lonely_choice(&online)
        };
        for (user, device, key) in &friends {
            {
                let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) else {
                    return Ok(());
                };
                let Some(own) = online.device() else { return Ok(()) };
                core.call_over(&online, &own, (user, device), key)?;
            }
            if wait(session, ANSWER / 2, |online| !is_alone(online)).await {
                break;
            }
        }
        Ok(())
    }

    /// Кого позвать, если соседей нет совсем.
    fn lonely_choice(&self, online: &Online) -> Vec<(String, String, PublicKey)> {
        let Some(own) = online.device().filter(|_| self.carries()) else { return Vec::new() };
        let early = online.helpers.lock().called.is_some_and(|at| at.elapsed() < SOON);
        if early || !*online.connected.lock() || !is_alone(online) {
            return Vec::new();
        }
        online.helpers.lock().called = Some(Instant::now());
        let mut friends: Vec<(String, String, PublicKey)> = self.account(online, |account| {
            let people = account.people.iter().filter(|(user, person)| {
                !person.blocked && (person.contact || **user == online.user)
            });
            let devices = people.flat_map(|(user, person)| {
                person.devices.iter().filter_map(move |(device, key)| {
                    Some((user.clone(), device.clone(), PublicKey::parse(key).ok()?))
                })
            });
            devices.collect()
        });
        friends.retain(|(user, device, _)| {
            *device != own && self.can_meet(online, user) && !self.is_absent(online, user, device)
        });
        shuffle(&mut friends);
        friends.truncate(FRIENDS);
        friends
    }

    async fn invite_helper(
        self: &Arc<Self>,
        online: &Arc<Online>,
        own: &str,
        to: &str,
        key: &str,
    ) -> Result<()> {
        let plan = self.helper_plan(online).context("помощники выключены")?;
        let (identity, me) = self.helper_self(online)?;
        let doors = Doors::open(&plan).await?;
        let name = Uuid::new_v4().to_string();
        let note = serde_json::to_vec(&Invitation { at: now(), way: doors.way() })?;
        let binding = Binding { id: &name, place: "relay", from_device: &me, to_device: to };
        let (offer, text) = identity.offer(&PublicKey::parse(key)?, binding, &note, None)?;
        let stage =
            Stage::Asked { name: name.clone(), offer: Box::new(offer), doors: Box::new(doors) };
        online.helpers.lock().put(to, stage);
        self.signal_helper(online, own, to, json!({ "link": name, "hs": text })).await
    }

    fn helper_self(&self, online: &Online) -> Result<(Arc<Identity>, String)> {
        let helpers = online.helpers.lock();
        let identity = helpers.identity.clone().context("ключа помощника ещё нет")?;
        Ok((identity, helpers.token.clone().context("имени помощника ещё нет")?))
    }

    async fn signal_helper(&self, online: &Online, own: &str, to: &str, body: Value) -> Result<()> {
        let arguments = json!({ "p_device": own, "p_to": to, "p_body": body });
        online.client()?.call::<bool>("signal_relay", arguments).await.map(drop)
    }

    /// Сигнал помощника. База могла подставить любого, но бутылкам это не вредит.
    pub(crate) async fn on_relay(
        self: &Arc<Self>,
        online: &Arc<Online>,
        payload: Value,
    ) -> Result<()> {
        let text = |value: &Value| value.as_str().map(str::to_owned).context("неполный сигнал");
        let (identity, me) = self.helper_self(online)?;
        if text(&payload["to"])? != me {
            // Это другому нашему устройству.
            return Ok(());
        }
        let (from, body) = (text(&payload["from"])?, &payload["body"]);
        let name = text(&body["link"])?;
        if let Ok(answer) = text(&body["yes"]) {
            let (offer, doors) = {
                let mut helpers = online.helpers.lock();
                let Some(peer) = helpers.peers.get_mut(&from) else { return Ok(()) };
                match std::mem::replace(&mut peer.stage, Stage::Opening) {
                    Stage::Asked { name: known, offer, doors } if known == name => (offer, doors),
                    other => {
                        peer.stage = other;
                        return Ok(());
                    }
                }
            };
            let mut tunnel = Tunnel::new(&offer.finish(&answer)?, true);
            let way = serde_json::from_slice(&tunnel.open(&decode(&text(&body["box"])?)?)?)?;
            self.open_helper(online, &from, *doors, tunnel, way);
            return Ok(());
        }
        let Some(plan) = self.helper_plan(online) else { return Ok(()) };
        let key = PublicKey::parse(&text(&payload["key"])?)?;
        let binding = Binding { id: &name, place: "relay", from_device: &from, to_device: &me };
        let (received, note) = identity.receive(&key, binding, &text(&body["hs"])?, None)?;
        let note: Invitation = serde_json::from_slice(&note)?;
        if (now() - note.at).abs() > STALE {
            bail!("приглашение просрочено или часы сбиты");
        }
        {
            let mut helpers = online.helpers.lock();
            helpers.tidy();
            let asked = helpers.peers.get(&from).is_some_and(|peer| !peer.up);
            // Позвали друг друга разом: начинает тот, чьё имя меньше.
            if !helpers.first_time(&name)
                || asked && me < from
                || helpers.peers.len() >= MOST && !helpers.peers.contains_key(&from)
            {
                return Ok(());
            }
            helpers.put(&from, Stage::Opening);
        }
        let own = online.device().context("нет устройства")?;
        let doors = Doors::open(&plan).await?;
        let (secret, answer) = received.accept()?;
        let mut tunnel = Tunnel::new(&secret, false);
        let ours = encode(&tunnel.seal(&serde_json::to_vec(&doors.way())?)?);
        self.open_helper(online, &from, doors, tunnel, note.way);
        let reply = json!({ "link": name, "yes": answer, "box": ours });
        self.signal_helper(online, &own, &from, reply).await
    }

    fn open_helper(
        self: &Arc<Self>,
        online: &Arc<Online>,
        token: &str,
        doors: Doors,
        tunnel: Tunnel,
        way: Way,
    ) {
        let (sender, mut events) = mpsc::unbounded_channel();
        let link = Link::start(doors, tunnel, way, move |event| drop(sender.send(event)));
        let turn = online.helpers.lock().put(token, Stage::Open(link));
        let (core, session) = (Arc::downgrade(self), Arc::downgrade(online));
        let hop = Hop::Helper(online.base.clone(), token.to_owned());
        let token = token.to_owned();
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) else {
                    return;
                };
                let current = |online: &Online| {
                    online.helpers.lock().peers.get(&token).is_some_and(|peer| peer.turn == turn)
                };
                match event {
                    LinkEvent::Up if current(&online) => {
                        if let Some(peer) = online.helpers.lock().peers.get_mut(&token) {
                            peer.up = true;
                        }
                        tracing::info!("помощник на связи");
                        core.mesh_up(&hop);
                    }
                    LinkEvent::Message(data, receipt) => {
                        receipt.confirm();
                        // Раз слышно, можно и отвечать: сказанное раньше срока соединение придержит.
                        if current(&online)
                            && let Some(peer) = online.helpers.lock().peers.get_mut(&token)
                        {
                            peer.up = true;
                        }
                        // Больше ничего помощнику не позволено.
                        let word = serde_json::from_slice::<Value>(&data).unwrap_or_default();
                        if word["t"] == "mesh"
                            && let Err(error) = core.on_mesh(hop.clone(), word).await
                        {
                            tracing::info!("слово помощника: {error:#}");
                        }
                    }
                    LinkEvent::Down { .. } => {
                        if current(&online) {
                            online.helpers.lock().peers.remove(&token);
                        }
                        return;
                    }
                    _ => {}
                }
            }
        });
    }
}
