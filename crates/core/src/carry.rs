//! Попутчики: письмо для того, кого нет в сети, могут довезти другие люди.
//!
//! Обычно письмо ждёт у отправителя, и если тот ушёл раньше, чем вернулся получатель, они
//! разминулись. Поэтому запечатанная копия ложится ещё и к одному-двум людям, с которыми соединение
//! уже есть. Кто первым встретит получателя, тот и отдаст.
//!
//! Попутчик видит только, от кого, кому и какого размера письмо. Открыть его может лишь устройство
//! получателя, и оно же проверяет, что запечатал его отправитель. Договариваются обо всём внутри
//! прямых соединений: сервер об этом не узнаёт, и звать никого лишнего не нужно.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use p2c_crypto::{Binding, PublicKey, Secret, digest, encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;
use uuid::Uuid;

use crate::core::{Core, Online, dm, now};
use crate::files;
use crate::mail::{Lane, Packet, Parcel};

/// Скольким людям отдаём одно письмо.
const CARRIERS: usize = 2;
/// Дольше чужое письмо не храним.
const KEEP: i64 = 14 * 24 * 60 * 60 * 1000;
/// Сколько чужого хранит одно устройство: всего и от одного человека.
const MAX_LOADS: usize = 1500;
const MAX_FROM_ONE: usize = 300;
const MAX_BYTES: usize = 3 << 20;
const MAX_BYTES_FROM_ONE: usize = 512 << 10;
const MAX_LOAD: usize = 56 << 10;
/// Столько помещается в одно слово внутри соединения.
const WORD: usize = 60 << 10;
/// О скольких устройствах спрашиваем за раз.
const MARKS: usize = 64;
/// Отказавшего спрашиваем снова не скоро.
const ASK_AGAIN: Duration = Duration::from_secs(1800);
/// Одного и того же человека ради просьбы зовём не чаще.
const CALL_AGAIN: Duration = Duration::from_secs(6 * 60 * 60);
/// Скольких друзей позвать подряд, если просить некого, и как часто звать следующих.
const QUICK: usize = 3;
const SEARCH: Duration = Duration::from_secs(300);
/// Получатель вернулся. Отправитель, если он в сети, отдаст письмо сам, поэтому попутчики ждут, а
/// второй — дольше первого.
const TURNS: [Duration; CARRIERS] = [Duration::from_secs(10), Duration::from_secs(120)];
/// Кого видели давнее этого, того уже может не быть.
const SEEN: Duration = Duration::from_secs(600);

/// Чужое письмо, которое ждёт получателя.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Load {
    id: Uuid,
    /// Отправитель. Попутчик ставит его сам, по соединению.
    #[serde(default)]
    from: (String, String),
    /// Устройство получателя.
    to: String,
    until: i64,
    data: String,
    /// Номер общего секрета отправителя и получателя, которым письмо закрыто сверх ключей.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seal: Option<String>,
    /// Каким по счёту попутчиком мы стали.
    #[serde(default)]
    turn: usize,
    /// Звать ради него получателя не стоит: отдадим, если встретимся.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    quiet: bool,
}

/// Что внутри.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Inside {
    Letter(Packet),
    /// Расписка: эти письма получены. Второе — было ли оно своему устройству.
    Got(Vec<(Uuid, bool)>),
}

#[derive(Default)]
pub(crate) struct Carry {
    /// Чужие письма.
    loads: Vec<Load>,
    /// Кто согласился везти письма этому устройству.
    carriers: HashMap<String, Vec<String>>,
    /// Когда спрашивали попутчика об этом устройстве.
    asked: HashMap<(String, String), Instant>,
    /// Что значат метки в последнем вопросе каждому попутчику.
    marks: HashMap<String, HashMap<String, String>>,
    /// У кого лежат наши письма.
    lent: HashMap<Uuid, BTreeSet<String>>,
    /// Кого звали нарочно, чтобы попросить.
    tried: HashMap<String, Instant>,
}

/// Письма одному устройству, которого сейчас не достать.
pub(crate) struct Stuck {
    pub user: String,
    pub device: String,
    pub key: PublicKey,
    pub parcels: Vec<Parcel>,
}

/// Номер один и тот же, сколько раз письмо ни отдавай: повтор заменит прежнее.
fn load_id(id: Uuid, own: bool, device: &str) -> Uuid {
    let mark = digest(format!("p2call/carry/1/{id}/{own}/{device}").as_bytes());
    Uuid::from_bytes(mark[..16].try_into().expect("половина отпечатка"))
}

/// По такой метке узнает устройство только тот, кто его и так знает.
fn mark(nonce: &Secret, device: &str) -> String {
    encode(&nonce.place("carry", device, 0)[..16])
}

impl Carry {
    /// Принимает письмо на хранение; `false` — места нет.
    fn put(&mut self, load: Load) -> bool {
        self.loads.retain(|known| known.id != load.id || known.from != load.from);
        let size = |list: &mut dyn Iterator<Item = &Load>| {
            list.fold((0, 0), |(count, bytes), one| (count + 1, bytes + one.data.len()))
        };
        let all = size(&mut self.loads.iter());
        let his = size(&mut self.loads.iter().filter(|one| one.from.0 == load.from.0));
        let long = load.data.len();
        let fits = long <= MAX_LOAD
            && all.0 < MAX_LOADS
            && all.1 + long <= MAX_BYTES
            && his.0 < MAX_FROM_ONE
            && his.1 + long <= MAX_BYTES_FROM_ONE;
        if fits {
            self.loads.push(load);
        }
        fits
    }

    fn drop_old(&mut self) -> bool {
        let before = self.loads.len();
        self.loads.retain(|load| load.until > now());
        self.loads.len() < before
    }
}

/// Делит список на слова, которые пройдут через соединение.
pub(crate) fn words(kind: &str, name: &str, list: Vec<Value>) -> Vec<Value> {
    let (mut words, mut part, mut size) = (Vec::new(), Vec::new(), 0);
    for one in list {
        let long = one.to_string().len();
        if size + long > WORD && !part.is_empty() {
            words.push(json!({ "t": kind, name: std::mem::take(&mut part) }));
            size = 0;
        }
        size += long;
        part.push(one);
    }
    if !part.is_empty() {
        words.push(json!({ "t": kind, name: part }));
    }
    words
}

impl Core {
    fn carry_label(id: Uuid) -> String {
        format!("carry/{id}")
    }

    fn carry_path(&self, id: Uuid) -> std::path::PathBuf {
        self.options.dir.join("carry").join(format!("{id}.bin"))
    }

    /// Достаёт чужие письма, которые мы не успели отдать до выхода.
    pub(crate) fn load_carry(&self, online: &Online) {
        let read = || -> Result<Vec<Load>> {
            let Some(id) = self.account(online, |account| account.carry) else {
                return Ok(Vec::new());
            };
            let Some(sealed) = files::read(&self.carry_path(id))? else { return Ok(Vec::new()) };
            let data = self.vault()?.store.sealer().open(&Self::carry_label(id), &sealed)?;
            Ok(serde_json::from_slice(&data)?)
        };
        match read() {
            Ok(loads) => {
                if !loads.is_empty() {
                    tracing::info!("чужих писем: {}", loads.len());
                }
                // Пока нас не было, получатели могли вернуться.
                online.mail.lock().see(loads.iter().map(|load| &load.to));
                online.carry.lock().loads = loads;
            }
            Err(error) => tracing::warn!("чужие письма: {error:#}"),
        }
    }

    fn save_carry(&self, online: &Online) -> Result<()> {
        let id = match self.account(online, |account| account.carry) {
            Some(id) => id,
            None => self.change_account(online, |account| {
                *account.carry.get_or_insert_with(Uuid::new_v4)
            })?,
        };
        let carry = online.carry.lock();
        let path = self.carry_path(id);
        files::folder(path.parent().expect("папка задана выше"))?;
        let data = serde_json::to_vec(&carry.loads)?;
        // Замок держим и во время записи: иначе старый список мог бы лечь поверх нового.
        files::write(&path, &self.vault()?.store.sealer().seal(&Self::carry_label(id), &data)?)
    }

    pub(crate) fn erase_carry(&self, id: Option<Uuid>) {
        if let Some(id) = id {
            let _ = std::fs::remove_file(self.carry_path(id));
        }
    }

    /// Участвует ли это устройство: и отдаёт свои письма, и возит чужие.
    pub(crate) fn carries(&self) -> bool {
        self.settings().carry
    }

    /// Выключатель повернули: чужое больше не храним, своё просим забыть.
    pub(crate) fn carry_rule_changed(&self) {
        if self.carries() {
            return;
        }
        for online in self.everywhere() {
            let lent = {
                let mut carry = online.carry.lock();
                carry.loads.clear();
                carry.carriers.clear();
                std::mem::take(&mut carry.lent)
            };
            let mut back: HashMap<String, Vec<Value>> = HashMap::new();
            for (id, helpers) in lent {
                for helper in helpers {
                    back.entry(helper).or_default().push(json!(id));
                }
            }
            for (helper, ids) in back {
                self.whisper_all(&online, &helper, words("carry", "drop", ids));
            }
            if self.account(&online, |account| account.carry.is_some())
                && let Err(error) = self.save_carry(&online)
            {
                tracing::warn!("чужие письма: {error:#}");
            }
        }
    }

    fn whisper_all(&self, online: &Online, device: &str, words: Vec<Value>) -> bool {
        let mut mail = online.mail.lock();
        words.iter().all(|word| mail.whisper(device, word))
    }

    // ---------------------------------------------------------------- отправитель

    /// Отдаёт попутчикам письма тех, до кого не достучались. Возвращает, когда зайти снова.
    pub(crate) fn lend(
        self: &Arc<Self>,
        online: &Arc<Online>,
        own: &str,
        stuck: Vec<Stuck>,
    ) -> Result<Option<Duration>> {
        if stuck.is_empty() || !self.carries() {
            return Ok(None);
        }
        let near = online.mail.lock().near();
        let ranks: Vec<HashMap<&str, u8>> =
            stuck.iter().map(|one| self.rank_helpers(online, &near, one)).collect();
        let nonce = Secret::generate()?;
        let mut takes: HashMap<String, Vec<(Uuid, Load)>> = HashMap::new();
        let mut asks: HashMap<String, HashMap<String, String>> = HashMap::new();
        let mut needy = Vec::new();
        for (one, ranks) in stuck.iter().zip(&ranks) {
            let here = |helper: &str| near.iter().any(|(_, device)| device == helper);
            let (ready, wanted) = {
                let mut carry = online.carry.lock();
                let list = carry.carriers.entry(one.device.clone()).or_default();
                // Кто ушёл, у того письма и остались, но новые отдаём другому.
                list.retain(|helper| here(helper));
                let list = list.clone();
                let ready: Vec<(usize, String, Vec<&Parcel>)> = list
                    .iter()
                    .enumerate()
                    .map(|(turn, helper)| {
                        let fresh = one.parcels.iter().filter(|parcel| {
                            let id = load_id(parcel.id, parcel.is_own(), &one.device);
                            let lent = carry.lent.get(&id);
                            lent.is_none_or(|l| !l.contains(helper) && l.len() < CARRIERS)
                        });
                        (turn, helper.clone(), fresh.collect())
                    })
                    .collect();
                let mut free: Vec<(&&str, &u8)> = ranks
                    .iter()
                    .filter(|(helper, _)| {
                        let place = (helper.to_string(), one.device.clone());
                        let lately = carry.asked.get(&place);
                        !list.iter().any(|known| known == *helper)
                            && lately.is_none_or(|at| at.elapsed() > ASK_AGAIN)
                    })
                    .collect();
                free.sort_by_key(|(helper, rank)| (**rank, **helper));
                let lent = |parcel: &Parcel| {
                    let id = load_id(parcel.id, parcel.is_own(), &one.device);
                    carry.lent.get(&id).is_some_and(|helpers| helpers.len() >= CARRIERS)
                };
                let enough = list.len() >= CARRIERS || one.parcels.iter().all(lent);
                if free.is_empty() && list.is_empty() && !enough {
                    needy.push(one);
                }
                (ready, free.first().filter(|_| !enough).map(|(helper, _)| helper.to_string()))
            };
            for (turn, helper, parcels) in ready {
                for parcel in parcels {
                    let id = load_id(parcel.id, parcel.is_own(), &one.device);
                    let inside = Inside::Letter(parcel.wrap(online, own, &one.device, &one.key)?);
                    let until = parcel.until().unwrap_or(i64::MAX).min(now() + KEEP);
                    let to = (one.device.as_str(), &one.key);
                    let load = Load { turn, until, ..self.pack(online, own, to, id, &inside)? };
                    takes.entry(helper.clone()).or_default().push((id, load));
                }
            }
            if let Some(helper) = wanted {
                let marks = asks.entry(helper).or_default();
                if marks.len() < MARKS {
                    marks.insert(mark(&nonce, &one.device), one.device.clone());
                }
            }
        }

        for (helper, loads) in takes {
            let list = loads.iter().map(|(_, load)| json!(load)).collect();
            if !self.whisper_all(online, &helper, words("carry", "take", list)) {
                continue;
            }
            {
                let mut carry = online.carry.lock();
                for (id, _) in &loads {
                    carry.lent.entry(*id).or_default().insert(helper.clone());
                }
            }
            tracing::info!("попутчику отдано писем: {}", loads.len());
        }
        // Письмо ушло из рук: правку теперь надо отправлять отдельно.
        let given: Vec<(Uuid, bool)> = {
            let carry = online.carry.lock();
            let all = stuck.iter().flat_map(|one| one.parcels.iter().map(move |p| (one, p)));
            all.filter(|(one, p)| carry.lent.contains_key(&load_id(p.id, p.is_own(), &one.device)))
                .map(|(_, p)| (p.id, p.is_own()))
                .collect()
        };
        online.mail.lock().sent(&given);

        let asked = !asks.is_empty();
        for (helper, marks) in asks {
            let list: Vec<&String> = marks.keys().collect();
            let word = json!({ "t": "carry", "ask": nonce.to_text(), "for": list });
            if online.mail.lock().whisper(&helper, &word) {
                let mut carry = online.carry.lock();
                carry.asked.retain(|_, at| at.elapsed() < ASK_AGAIN);
                for device in marks.values() {
                    carry.asked.insert((helper.clone(), device.clone()), Instant::now());
                }
                carry.marks.insert(helper, marks);
            }
        }
        if asked {
            // Согласие разбудит очередь само, а после отказа спросим следующего.
            return Ok(Some(Duration::from_secs(5)));
        }
        if needy.is_empty() {
            return Ok(None);
        }
        self.search_helper(online, own, &needy).map(Some)
    }

    /// Кого просить: сначала свои устройства, потом остальные устройства получателя, потом тех,
    /// кто состоит с ним в одном сервере, и только потом остальных. Чем меньше число, тем раньше.
    fn rank_helpers<'a>(
        &self,
        online: &Online,
        near: &'a [(String, String)],
        one: &Stuck,
    ) -> HashMap<&'a str, u8> {
        self.account(online, |account| {
            let member = |user: &str| {
                let mut servers = account.servers.iter();
                servers.any(|server| {
                    let has = |id: &str| server.members.iter().any(|member| member.id == id);
                    has(user) && has(&one.user)
                })
            };
            let helpers = near.iter().filter(|(user, device)| {
                *device != one.device && account.people.get(user).is_none_or(|p| !p.blocked)
            });
            let rank = |user: &str| match user {
                _ if user == online.user => 0,
                _ if user == one.user => 1,
                _ if member(user) => 2,
                _ => 3,
            };
            helpers.map(|(user, device)| (device.as_str(), rank(user))).collect()
        })
    }

    /// Просить больше некого. Зовёт ещё одного: своё устройство, соседа по общему с получателем
    /// серверу или друга. Каждый зов — расход сервера, поэтому после первых попыток пауза долгая.
    fn search_helper(
        self: &Arc<Self>,
        online: &Arc<Online>,
        own: &str,
        needy: &[&Stuck],
    ) -> Result<Duration> {
        let (tried, left) = {
            let mut carry = online.carry.lock();
            carry.tried.retain(|_, at| at.elapsed() < CALL_AGAIN);
            let pause = if carry.tried.len() < QUICK { self.options.lend_after } else { SEARCH };
            let last = carry.tried.values().map(Instant::elapsed).min();
            let left = last.and_then(|passed| pause.checked_sub(passed));
            (carry.tried.keys().cloned().collect::<BTreeSet<_>>(), left)
        };
        if let Some(left) = left.filter(|left| !left.is_zero()) {
            return Ok(left);
        }
        let here: HashMap<String, BTreeSet<String>> = {
            let here = online.here.lock();
            here.iter().map(|(id, list)| (id.clone(), list.keys().cloned().collect())).collect()
        };
        let near: BTreeSet<String> =
            online.mail.lock().near().into_iter().map(|(_, device)| device).collect();
        // Кого знаем: чем меньше первое число, тем раньше позовём, а среди равных — кто писал позже.
        let mut known: Vec<(u8, i64, String, String, PublicKey)> =
            self.account(online, |account| {
                let people = account.people.iter().filter(|(_, person)| !person.blocked);
                let rank = |user: &String, device: &String, key: &str| {
                    let beside = account.servers.iter().any(|server| {
                        let has = |id: &str| server.members.iter().any(|member| member.id == id);
                        here.get(&server.id).is_some_and(|list| list.contains(device))
                            && needy.iter().any(|one| has(&one.user))
                            && account.admits(server, user, key)
                    });
                    match account.people.get(user).is_some_and(|person| person.contact) {
                        _ if *user == online.user => Some(0),
                        _ if beside => Some(1),
                        true => Some(2),
                        false => None,
                    }
                };
                let devices = people.flat_map(|(user, person)| {
                    let last = account.chats.get(&dm(user)).map_or(0, |chat| chat.last);
                    person.devices.iter().filter_map(move |(device, key)| {
                        let place = rank(user, device, key)?;
                        let key = PublicKey::parse(key).ok()?;
                        Some((place, -last, user.clone(), device.clone(), key))
                    })
                });
                devices.collect()
            });
        known.retain(|(_, _, user, device, _)| {
            device != own
                && !near.contains(device)
                && !tried.contains(device)
                && needy.iter().all(|one| one.device != *device)
                && self.can_meet(online, user)
                && !self.is_absent(online, user, device)
        });
        known.sort_by(|one, two| (one.0, one.1, &one.3).cmp(&(two.0, two.1, &two.3)));
        let Some((_, _, user, device, key)) = known.first() else { return Ok(SEARCH) };
        online.carry.lock().tried.insert(device.clone(), Instant::now());
        tracing::info!("зовём попутчика");
        self.hand_over(online, own, (user, device), key, Lane::Letters, &[])?;
        Ok(self.options.lend_after)
    }

    /// Запечатывает для устройства получателя то, что повезут чужие руки.
    fn pack(
        &self,
        online: &Online,
        own: &str,
        (device, key): (&str, &PublicKey),
        id: Uuid,
        inside: &Inside,
    ) -> Result<Load> {
        let (name, data) = (id.to_string(), serde_json::to_vec(inside)?);
        let binding = Binding { id: &name, place: "carry", from_device: own, to_device: device };
        let (seal, secret) = self.common_secret(online, device, None).unzip();
        let data = online.identity.seal_carried(key, binding, &data, secret.as_ref())?;
        let until = now() + KEEP;
        let (from, to) = (Default::default(), device.to_owned());
        Ok(Load { id, from, to, until, data, seal, turn: 0, quiet: false })
    }

    /// Письмо дошло: копии у попутчиков больше не нужны.
    pub(crate) fn unlend(&self, online: &Online, id: Uuid, own: bool, device: &str) {
        let id = load_id(id, own, device);
        let helpers = online.carry.lock().lent.remove(&id);
        for helper in helpers.into_iter().flatten() {
            online.mail.lock().whisper(&helper, &json!({ "t": "carry", "drop": [id] }));
        }
    }

    // ---------------------------------------------------------------- попутчик

    /// Чьё это устройство и какой у него ключ.
    pub(crate) fn owner_of(&self, online: &Online, device: &str) -> Option<(String, PublicKey)> {
        self.account(online, |account| {
            account.people.iter().find_map(|(user, person)| {
                let key = person.devices.get(device)?;
                Some((user.clone(), PublicKey::parse(key).ok()?))
            })
        })
    }

    /// Человек и ключ устройства, если мы вправе с ним соединиться.
    fn may_reach(&self, online: &Online, device: &str) -> Option<(String, PublicKey)> {
        let (user, key) = self.owner_of(online, device)?;
        let fine =
            user == online.user || self.may_ring(online, &user) && self.can_meet(online, &user);
        fine.then_some((user, key))
    }

    fn known_key(&self, online: &Online, user: &str, device: &str) -> Option<PublicKey> {
        PublicKey::parse(self.person(online, user)?.devices.get(device)?).ok()
    }

    /// Слово о письмах через попутчика. Годится только изнутри соединения.
    pub(crate) async fn on_carry(
        self: &Arc<Self>,
        online: &Arc<Online>,
        (user, device): (&str, &str),
        mut body: Value,
    ) -> Result<()> {
        let ids = |list: &Value| -> BTreeSet<Uuid> {
            let list = list.as_array().into_iter().flatten().take(MAX_LOADS);
            list.filter_map(|id| Uuid::parse_str(id.as_str()?).ok()).collect()
        };
        // Незнакомому не скажем, кого знаем, и возить его письма не станем.
        let stranger = user != online.user && !self.may_ring(online, user);
        if stranger && (body["ask"].is_string() || body["take"].is_array()) {
            return Ok(());
        }
        if let Some(nonce) = body["ask"].as_str() {
            return self.on_ask(online, device, &Secret::parse(nonce)?, &body["for"]);
        }
        if let Some(list) = body["can"].as_array() {
            let mut carry = online.carry.lock();
            let marks = carry.marks.remove(device).unwrap_or_default();
            for target in list.iter().filter_map(|mark| marks.get(mark.as_str()?)) {
                let helpers = carry.carriers.entry(target.clone()).or_default();
                if helpers.len() < CARRIERS && !helpers.iter().any(|known| known == device) {
                    helpers.push(device.to_owned());
                }
            }
            drop(carry);
            online.mailbox.notify_one();
            return Ok(());
        }
        if body["take"].is_array() {
            let loads: Vec<Load> = serde_json::from_value(body["take"].take())?;
            return self.on_take(online, (user, device), loads);
        }
        if body["give"].is_array() {
            let loads: Vec<Load> = serde_json::from_value(body["give"].take())?;
            return self.on_give(online, device, loads).await;
        }
        let (got, dropped) = (ids(&body["got"]), ids(&body["drop"]));
        let news = {
            let mut carry = online.carry.lock();
            let before = carry.loads.len();
            // Получил — может забыть только получатель, отозвать — только отправитель.
            carry.loads.retain(|load| {
                !(got.contains(&load.id) && load.to == device
                    || dropped.contains(&load.id) && load.from.1 == device)
            });
            carry.loads.len() < before
        };
        if news { self.save_carry(online) } else { Ok(()) }
    }

    /// Нас спрашивают, встречаем ли мы эти устройства. Остальных меток мы не поймём.
    fn on_ask(&self, online: &Online, device: &str, nonce: &Secret, wanted: &Value) -> Result<()> {
        if !self.carries() {
            return Ok(());
        }
        let wanted = wanted.as_array().context("не сказано о ком")?.iter().take(MARKS);
        let wanted: BTreeSet<&str> = wanted.filter_map(Value::as_str).collect();
        let known: Vec<String> = self.account(online, |account| {
            account.people.values().flat_map(|person| person.devices.keys().cloned()).collect()
        });
        let own = online.device();
        let mut can = Vec::new();
        for target in known.iter().filter(|one| *one != device && Some(*one) != own.as_ref()) {
            let mark = mark(nonce, target);
            if wanted.contains(mark.as_str()) && self.may_reach(online, target).is_some() {
                can.push(mark);
            }
        }
        // Молчание значит «нет».
        if !can.is_empty() {
            online.mail.lock().whisper(device, &json!({ "t": "carry", "can": can }));
        }
        Ok(())
    }

    fn on_take(
        &self,
        online: &Arc<Online>,
        (user, device): (&str, &str),
        loads: Vec<Load>,
    ) -> Result<()> {
        if !self.carries() {
            return Ok(());
        }
        let mut targets = BTreeSet::new();
        for mut load in loads {
            if load.until <= now() || self.may_reach(online, &load.to).is_none() {
                continue;
            }
            load.from = (user.to_owned(), device.to_owned());
            load.until = load.until.min(now() + KEEP);
            load.turn = load.turn.min(CARRIERS - 1);
            let target = load.to.clone();
            if online.carry.lock().put(load) {
                targets.insert(target);
            }
        }
        if targets.is_empty() {
            return Ok(());
        }
        self.save_carry(online)?;
        // Получатель может быть в сети, а не дойти до него мог только отправитель.
        for target in targets {
            self.give(online, &target);
        }
        online.mailbox.notify_one();
        Ok(())
    }

    /// Встретили устройство: отдаём всё, что для него лежит.
    pub(crate) fn give(&self, online: &Online, device: &str) {
        let loads: Vec<Value> = {
            let mut carry = online.carry.lock();
            carry.drop_old();
            carry.loads.iter().filter(|load| load.to == device).map(|load| json!(load)).collect()
        };
        if !loads.is_empty() {
            self.whisper_all(online, device, words("carry", "give", loads));
        }
    }

    /// Кого пора позвать ради чужих писем. Возвращает, когда зайти снова.
    pub(crate) fn call_for_loads(
        self: &Arc<Self>,
        online: &Arc<Online>,
        own: &str,
    ) -> Result<Option<Duration>> {
        let expired = online.carry.lock().drop_old();
        if expired {
            self.save_carry(online)?;
        }
        let turns: HashMap<String, usize> = {
            let carry = online.carry.lock();
            let mut turns = HashMap::new();
            for load in carry.loads.iter().filter(|load| !load.quiet) {
                let turn = turns.entry(load.to.clone()).or_insert(load.turn);
                *turn = load.turn.min(*turn);
            }
            turns
        };
        let mut next = None;
        for (device, turn) in turns {
            let Some(seen) = online.mail.lock().seen_lately(&device, SEEN) else { continue };
            if let Some(left) = TURNS[turn].checked_sub(seen).filter(|left| !left.is_zero()) {
                next = next.into_iter().chain([left]).min();
                continue;
            }
            if let Some(wait) = online.mail.lock().rush() {
                next = next.into_iter().chain([wait]).min();
                break;
            }
            // Одно появление — один зов.
            online.mail.lock().forget_seen(&device);
            let known = self.may_reach(online, &device);
            if let Some((user, key)) = known.filter(|(u, _)| !self.is_absent(online, u, &device)) {
                tracing::info!("зовём того, для кого лежат письма");
                let who = (user.as_str(), device.as_str());
                self.hand_over(online, own, who, &key, Lane::Letters, &[])?;
            }
        }
        Ok(next)
    }

    pub(crate) fn has_loads(&self, online: &Online) -> bool {
        !online.carry.lock().loads.is_empty()
    }

    // ---------------------------------------------------------------- получатель

    async fn on_give(
        self: &Arc<Self>,
        online: &Arc<Online>,
        helper: &str,
        loads: Vec<Load>,
    ) -> Result<()> {
        let own = online.device().context("нет устройства")?;
        let mut done = Vec::new();
        let mut receipts: HashMap<(String, String), Vec<(Uuid, bool)>> = HashMap::new();
        for load in loads.into_iter().filter(|load| load.to == own).take(MAX_LOADS) {
            match self.unpack(online, &own, &load).await {
                Ok(Some(letter)) => receipts.entry(load.from.clone()).or_default().push(letter),
                Ok(None) => {}
                // Настоящее письмо отправитель отдаст и сам.
                Err(error) => tracing::info!("письмо через попутчика: {error:#}"),
            }
            done.push(json!(load.id));
        }
        self.whisper_all(online, helper, words("carry", "got", done));
        // Отправитель пусть узнает, что письмо дошло: расписка поедет обратно так же.
        let near = online.mail.lock().near();
        for ((user, device), list) in receipts {
            let Some(key) = self.known_key(online, &user, &device) else { continue };
            if near.iter().any(|(_, known)| *known == device) {
                continue;
            }
            let names: Vec<String> = list.iter().map(|(id, own)| format!("{id}{own}")).collect();
            let mark = digest(names.concat().as_bytes());
            let id = load_id(Uuid::from_bytes(mark[..16].try_into()?), true, &device);
            let load = self.pack(online, &own, (&device, &key), id, &Inside::Got(list))?;
            let load = json!(Load { quiet: true, ..load });
            self.whisper_all(online, helper, words("carry", "take", vec![load]));
        }
        Ok(())
    }

    /// Открывает письмо, которое привёз попутчик, и принимает его так же, как пришедшее напрямую.
    async fn unpack(
        self: &Arc<Self>,
        online: &Arc<Online>,
        own: &str,
        load: &Load,
    ) -> Result<Option<(Uuid, bool)>> {
        let (user, device) = (load.from.0.as_str(), load.from.1.as_str());
        if user != online.user && !self.may_ring(online, user) {
            bail!("отправитель нам не знаком");
        }
        // Базу не спрашиваем: иначе попутчик заставлял бы нас ходить в неё сколько угодно.
        let key = self.known_key(online, user, device).context("ключ отправителя неизвестен")?;
        let secret = match &load.seal {
            Some(id) => {
                let known = self.common_secret(online, device, Some(id));
                Some(known.context("общий секрет уже сменился")?.1)
            }
            None => None,
        };
        let name = load.id.to_string();
        let binding = Binding { id: &name, place: "carry", from_device: device, to_device: own };
        let data = online.identity.open_carried(&key, binding, &load.data, secret.as_ref())?;
        match serde_json::from_slice(&data)? {
            Inside::Letter(packet) => {
                let id = packet.id;
                // Время ставил отправитель, а попутчик мог придержать письмо.
                if packet.at < now() - 2 * KEEP {
                    bail!("слишком старое");
                }
                self.read(online, own, packet.open_from(own, user, device)).await?;
                Ok(Some((id, user == online.user)))
            }
            Inside::Got(list) => {
                for (id, own) in list.into_iter().take(MAX_FROM_ONE) {
                    // Расписаться можно только за себя.
                    if own == (user == online.user) {
                        self.delivered(online, device, id, own)?;
                    }
                }
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(from: &str, long: usize) -> Load {
        Load {
            id: Uuid::new_v4(),
            from: (from.to_owned(), format!("{from}-1")),
            to: "x".to_owned(),
            until: now() + 1000,
            data: "a".repeat(long),
            seal: None,
            turn: 0,
            quiet: false,
        }
    }

    #[test]
    fn one_person_cannot_fill_the_whole_place() {
        let mut carry = Carry::default();
        let taken = (0..MAX_FROM_ONE + 50).filter(|_| carry.put(load("anna", 10))).count();
        assert_eq!(taken, MAX_FROM_ONE);
        assert!(carry.put(load("boris", 10)), "место для других осталось");
        assert!(!carry.put(load("vera", MAX_LOAD + 1)));
        let heavy = (0..100).filter(|_| carry.put(load("gleb", 50 << 10))).count();
        assert_eq!(heavy, MAX_BYTES_FROM_ONE / (50 << 10));
        for person in 0..100 {
            for _ in 0..10 {
                carry.put(load(&format!("p{person}"), 50 << 10));
            }
        }
        assert!(carry.loads.iter().map(|one| one.data.len()).sum::<usize>() <= MAX_BYTES);
        // То же письмо ещё раз места не займёт, а чужое под его номером не вытеснит.
        let mut carry = Carry::default();
        let one = load("anna", 10);
        assert!(carry.put(one.clone()) && carry.put(one.clone()));
        assert_eq!(carry.loads.len(), 1);
        carry.put(Load { from: ("eva".into(), "eva-1".into()), ..one });
        assert_eq!(carry.loads.len(), 2);
    }

    #[test]
    fn old_loads_leave_and_words_are_short() {
        let mut carry = Carry::default();
        carry.put(Load { until: now() - 1, ..load("anna", 10) });
        carry.put(load("anna", 10));
        assert!(carry.drop_old() && carry.loads.len() == 1 && !carry.drop_old());
        let list: Vec<Value> = (0..10).map(|_| json!("a".repeat(20 << 10))).collect();
        let parts = words("carry", "give", list);
        assert!(parts.len() > 1 && parts.iter().all(|word| word.to_string().len() < 70 << 10));
        let whole: usize = parts.iter().map(|word| word["give"].as_array().unwrap().len()).sum();
        assert_eq!(whole, 10);
        assert!(words("carry", "give", Vec::new()).is_empty());
    }

    #[test]
    fn a_mark_tells_nothing_without_the_device() {
        let (one, two) = (Secret::generate().unwrap(), Secret::generate().unwrap());
        assert_eq!(mark(&one, "d"), mark(&one, "d"));
        assert_ne!(mark(&one, "d"), mark(&two, "d"));
        assert_ne!(mark(&one, "d"), mark(&one, "e"));
    }
}
