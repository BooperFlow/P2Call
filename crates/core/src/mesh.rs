//! Письма в бутылках: сообщение доходит через людей, которые не знают ни отправителя, ни получателя.
//!
//! Запечатанное письмо получает метку, понятную лишь двоим, и расходится по всем открытым
//! соединениям: друзьям, соседям по серверу, помощникам из базы ([`crate::helper`]). Кто состоит в
//! нескольких базах, передаёт бутылки из одной в другую, поэтому цепочка может пройти через чужие
//! базы. Вернувшись в сеть, получатель сверяет метки и забирает своё.
//!
//! Знакомые знают нас по имени, помощники — нет, и связать одно с другим не должны. Поэтому знакомым
//! достаётся только то, что пришло от знакомых из той же базы, а безымянным помощникам — всё. Иначе
//! двое, сговорившись, по одной и той же бутылке узнали бы, под каким именем мы живём в другой базе.
//!
//! На бутылке нет ни имён, ни названий баз. Внутри, рядом с письмом, лежит ключ, отпечаток которого
//! написан снаружи: назвав его, получатель доказывает, что письмо у него. По этому ключу бутылку
//! выбрасывают все остальные, а отправитель узнаёт, что она дошла.
//!
//! Так же, только сразу и без хранения, расходятся просьбы друзей без аккаунта о прямом соединении.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use p2c_crypto::{Binding, Secret, decode, digest, encode, random};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::Instant;
use uuid::Uuid;

use crate::carry::{Stuck, words};
use crate::core::{Core, Online, now};
use crate::files;
use crate::mail::{Packet, Parcel};
use crate::open::OPEN;

/// Сколько бутылка плавает.
const KEEP: i64 = 7 * 24 * 60 * 60 * 1000;
const HOUR: i64 = 60 * 60 * 1000;
/// Сколько чужих бутылок хранит одно устройство.
const MAX_BOTTLES: usize = 4000;
const MAX_BYTES: usize = 6 << 20;
/// Своих в пути.
const MAX_SENT: usize = 4000;
/// Из них тех, что ещё лежат только у нас.
const MAX_HELD: usize = 600;
const MAX_BOTTLE: usize = 58 << 10;
/// Сколько отдаём одному соединению за одну его просьбу.
const PORTION: usize = 2 << 20;
/// Скольким соседям сразу говорим о новой бутылке. Остальные узнают при встрече.
const FAN: usize = 3;
const FLASH_FAN: usize = 4;
const MAX_HOPS: u8 = 6;
/// Просьб о соединении от одного соседа за десять секунд.
const FLASHES: usize = 60;
const FLASH_WINDOW: Duration = Duration::from_secs(10);
const FLASH_MEMORY: Duration = Duration::from_secs(300);
const TICK: Duration = Duration::from_secs(2);
const SAVE: Duration = Duration::from_secs(20);
const FILE: Uuid = Uuid::nil();

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Bottle {
    salt: String,
    /// Узнать её может лишь тот, кто знает общий секрет отправителя и получателя.
    tag: String,
    /// Отпечаток ключа, который лежит внутри.
    end: String,
    until: i64,
    /// Сколько ещё раз передавать.
    hops: u8,
    data: String,
}

/// Содержимое бутылки.
#[derive(Serialize, Deserialize)]
struct Inside {
    letter: Packet,
    key: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    /// Без содержимого — дошедшая: помним, чтобы не брать снова.
    #[serde(flatten)]
    bottle: Bottle,
    /// От какого соседа; пусто — своя.
    by: String,
    /// В каких кругах о ней уже говорили и дошла ли она, насколько там знают.
    zones: HashMap<String, bool>,
}

impl Kept {
    /// Своё и ещё не дошедшее.
    fn is_held(&self) -> bool {
        self.by.is_empty() && !self.bottle.data.is_empty()
    }

    /// Можно ли показать её этому соседу.
    fn is_for(&self, hop: &Hop) -> bool {
        let zone = self.zones.get(&hop.zone());
        let fine = match hop {
            Hop::Known(..) => zone == Some(&false),
            Hop::Helper(..) => zone != Some(&true),
        };
        fine && self.bottle.hops > 0 && !self.bottle.data.is_empty()
    }
}

/// Ключ дошедшего письма.
#[derive(Clone, Serialize, Deserialize)]
struct Ended {
    until: i64,
    zones: BTreeSet<String>,
}

/// Чьё это письмо, если бутылка наша.
#[derive(Clone, Serialize, Deserialize)]
struct Sent {
    account: String,
    device: String,
    letter: Uuid,
    own: bool,
    key: String,
    until: i64,
}

/// Просьба о прямом соединении с другом без аккаунта: место встречи и запечатанный сигнал.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Flash {
    pub place: String,
    pub data: String,
    pub hops: u8,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Store {
    bottles: HashMap<String, Kept>,
    sent: HashMap<String, Sent>,
    /// Ключи доставленных писем: по ним бутылки выбрасывают остальные.
    ended: HashMap<String, Ended>,
    /// Полученное своё, о чём ещё не сказали: ключ и круг, из которого пришло.
    untold: HashMap<String, String>,
}

#[derive(Default)]
pub(crate) struct Mesh {
    store: Store,
    dirty: bool,
    saved: Option<Instant>,
    /// Полученное своё: говорим об этом не сразу, чтобы сосед не понял, кому было письмо.
    later: Vec<(Instant, String, String)>,
    flashes: HashMap<String, Instant>,
    /// Сколько просьб прислал каждый сосед и с какого времени считаем.
    rates: HashMap<String, (Instant, usize)>,
}

/// Что почта рассказывает о бутылке, пока её не попросили: номер, соль и метка.
pub(crate) type Listed = (String, String, String);

/// Сосед: тот, с кем открыто соединение.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Hop {
    /// Знакомое устройство в этой базе.
    Known(String, String),
    /// Помощник из базы под одноразовым именем.
    Helper(String, String),
}

impl Hop {
    /// Круг, в котором сосед нас знает.
    fn zone(&self) -> String {
        match self {
            Self::Known(base, _) => base.clone(),
            Self::Helper(base, _) => format!("{base}\n~"),
        }
    }

    /// Можно ли рассказать ему то, что узнали в этом круге.
    fn may_hear(&self, zone: &str) -> bool {
        matches!(self, Self::Helper(..)) || self.zone() == zone
    }

    fn name(&self) -> String {
        match self {
            Self::Known(base, device) => format!("{base}\n{device}"),
            Self::Helper(base, token) => format!("{base}\n~{token}"),
        }
    }
}

fn short(data: &[u8]) -> String {
    encode(&digest(data)[..16])
}

pub(crate) fn end_of(key: &str) -> String {
    short(format!("p2call/mesh/end/1\n{key}").as_bytes())
}

pub(crate) fn tag_of(secret: &Secret, to: &str, salt: &str) -> String {
    encode(&secret.place("mesh", &format!("{to}\n{salt}"), 0)[..16])
}

/// Случайное число меньше `limit`.
pub(crate) fn dice(limit: usize) -> usize {
    let bytes = random::<8>().unwrap_or_default();
    (u64::from_le_bytes(bytes) % limit.max(1) as u64) as usize
}

pub(crate) fn shuffle<T>(list: &mut [T]) {
    for last in (1..list.len()).rev() {
        list.swap(last, dice(last + 1));
    }
}

/// Счёт уменьшается не каждый раз: по нему не понять, сам ли сосед бросил бутылку.
fn step(hops: u8) -> u8 {
    let hops = hops.min(MAX_HOPS);
    if dice(3) == 0 { hops } else { hops.saturating_sub(1) }
}

impl Bottle {
    /// Объявление для всей группы. В чужие руки оно не идёт, а лежит только в почте.
    pub(crate) fn board(salt: String, tag: String, key: &str, until: i64, data: String) -> Self {
        Self { salt, tag, end: end_of(key), until, hops: 1, data }
    }

    /// Метка и содержимое, если это объявление под этим секретом.
    pub(crate) fn as_board(&self, secret: &Secret, circle: &str) -> Option<&str> {
        (tag_of(secret, circle, &self.salt) == self.tag).then_some(&*self.data)
    }

    pub(crate) fn until(&self) -> i64 {
        self.until
    }

    /// Номер зависит от содержимого: подменить бутылку под прежним номером нельзя.
    fn id(&self) -> String {
        let Self { salt, tag, end, until, data, .. } = self;
        short(format!("p2call/mesh/1\n{salt}\n{tag}\n{end}\n{until}\n{data}").as_bytes())
    }

    fn is_sound(&self) -> bool {
        let short = [&self.salt, &self.tag, &self.end];
        self.data.len() <= MAX_BOTTLE
            && short.iter().all(|text| text.len() == 24)
            && self.until > now()
            && self.until <= now() + KEEP + HOUR
    }
}

impl Mesh {
    /// Кладёт бутылку от соседа. `true` — она для нас новая. Если места нет, уступает тот сосед,
    /// который занял больше всех.
    fn put(&mut self, hop: &Hop, bottle: Bottle) -> bool {
        let (id, zone, by) = (bottle.id(), hop.zone(), hop.name());
        self.dirty = true;
        if let Some(kept) = self.store.bottles.get_mut(&id) {
            kept.zones.entry(zone).or_insert(false);
            return false;
        }
        let kept = Kept { bottle, by, zones: HashMap::from([(zone, false)]) };
        self.store.bottles.insert(id.clone(), kept);
        loop {
            let mut shares: HashMap<&str, (usize, usize)> = HashMap::new();
            for kept in self.store.bottles.values().filter(|kept| !kept.by.is_empty()) {
                let share = shares.entry(&kept.by).or_default();
                *share = (share.0 + 1, share.1 + kept.bottle.data.len());
            }
            let all = shares.values().fold((0, 0), |sum, one| (sum.0 + one.0, sum.1 + one.1));
            if all.0 <= MAX_BOTTLES && all.1 <= MAX_BYTES {
                return self.store.bottles.contains_key(&id);
            }
            let greedy = shares.iter().max_by_key(|(_, share)| share.1 + share.0 * 1024);
            let Some(greedy) = greedy.map(|(by, _)| (*by).to_owned()) else { return true };
            let his = self.store.bottles.iter().filter(|(_, kept)| kept.by == greedy);
            let odd = his.min_by_key(|(_, kept)| kept.bottle.until).map(|(id, _)| id.clone());
            let Some(odd) = odd else { return true };
            self.store.bottles.remove(&odd);
        }
    }

    fn drop_old(&mut self) {
        let now = now();
        let Store { bottles, sent, ended, .. } = &mut self.store;
        let before = bottles.len() + sent.len() + ended.len();
        bottles.retain(|_, kept| kept.bottle.until > now);
        sent.retain(|_, sent| sent.until > now);
        ended.retain(|_, ended| ended.until > now);
        self.dirty |= before != bottles.len() + sent.len() + ended.len();
        self.flashes.retain(|_, at| at.elapsed() < FLASH_MEMORY);
        self.rates.retain(|_, (since, _)| since.elapsed() < FLASH_WINDOW);
    }

    /// Письмо с этим ключом дошло: так говорят в круге `zone`. Возвращает, новость ли это для нас.
    fn end(&mut self, key: &str, zone: &str, mine: bool) -> bool {
        let end = end_of(key);
        let sent = self.store.sent.remove(&end);
        let mut known = mine || sent.is_some();
        for kept in self.store.bottles.values_mut().filter(|kept| kept.bottle.end == end) {
            known = true;
            kept.zones.insert(zone.to_owned(), true);
            // Пока в каком-то круге о доставке не слышали, бутылка там остаётся как была: иначе по
            // её пропаже было бы видно, что мы есть и в другом.
            if kept.zones.values().all(|done| *done) {
                kept.bottle.data.clear();
            }
        }
        // Про незнакомое не рассказываем: иначе соседи могли бы гонять по сети что угодно.
        if !known {
            return false;
        }
        self.dirty = true;
        self.store.untold.remove(key);
        let fresh = || Ended { until: now() + KEEP, zones: BTreeSet::new() };
        let ended = self.store.ended.entry(key.to_owned()).or_insert_with(fresh);
        ended.zones.insert(zone.to_owned()) || sent.is_some()
    }

    /// Не слишком ли часто сосед присылает просьбы.
    fn may_flash(&mut self, by: &str) -> bool {
        let (since, count) = self.rates.entry(by.to_owned()).or_insert((Instant::now(), 0));
        if since.elapsed() > FLASH_WINDOW {
            (*since, *count) = (Instant::now(), 0);
        }
        *count += 1;
        *count <= FLASHES
    }
}

impl Core {
    fn mesh_label() -> String {
        format!("mesh/{FILE}")
    }

    fn mesh_path(&self) -> std::path::PathBuf {
        self.options.dir.join("mesh").join(format!("{FILE}.bin"))
    }

    pub(crate) fn load_mesh(&self) {
        let read = || -> Result<Store> {
            let Some(sealed) = files::read(&self.mesh_path())? else { return Ok(Store::default()) };
            let data = self.vault()?.store.sealer().open(&Self::mesh_label(), &sealed)?;
            Ok(serde_json::from_slice(&data)?)
        };
        match read() {
            Ok(store) => {
                let mut mesh = self.mesh.lock();
                let untold = store.untold.iter();
                mesh.later =
                    untold.map(|(key, zone)| (self.calm(), key.clone(), zone.clone())).collect();
                mesh.store = store;
            }
            Err(error) => tracing::warn!("бутылки: {error:#}"),
        }
    }

    /// Когда сказать о полученном: не сразу, иначе видно, кому было письмо.
    fn calm(&self) -> Instant {
        let calm = self.options.lend_after.as_millis() as usize;
        Instant::now() + Duration::from_millis((calm / 4 + dice(2 * calm)) as u64)
    }

    fn save_mesh(&self) -> Result<()> {
        let vault = self.vault()?;
        let mut mesh = self.mesh.lock();
        mesh.dirty = false;
        mesh.saved = Some(Instant::now());
        let path = self.mesh_path();
        files::folder(path.parent().context("нет папки")?)?;
        let data = serde_json::to_vec(&mesh.store)?;
        files::write(&path, &vault.store.sealer().seal(&Self::mesh_label(), &data)?)
    }

    /// Номера бутылок на этом устройстве: для проверок.
    #[doc(hidden)]
    pub fn bottles(&self) -> Vec<String> {
        let mesh = self.mesh.lock();
        let full = mesh.store.bottles.iter().filter(|(_, kept)| !kept.bottle.data.is_empty());
        full.map(|(id, _)| id.clone()).collect()
    }

    /// Сколько своих писем в пути и сколько из них есть только у нас: для проверок.
    #[doc(hidden)]
    pub fn posted(&self) -> (usize, usize) {
        let store = &self.mesh.lock().store;
        (store.sent.len(), store.bottles.values().filter(|kept| kept.is_held()).count())
    }

    /// Раз в пару секунд: сказать о полученном, забыть старое, сохранить.
    pub(crate) fn keep_mesh(self: &Arc<Self>, mut flashes: mpsc::UnboundedReceiver<Flash>) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let flash = tokio::select! {
                    flash = flashes.recv() => match flash {
                        Some(flash) => Some(flash),
                        None => return,
                    },
                    () = tokio::time::sleep(TICK) => None,
                };
                let Some(core) = weak.upgrade() else { return };
                if let Some(flash) = flash {
                    if core.carries() {
                        core.pass_flash(flash, crate::open::OPEN, None);
                    }
                    continue;
                }
                let (due, save) = {
                    let mut mesh = core.mesh.lock();
                    mesh.drop_old();
                    let (due, later) = mesh
                        .later
                        .drain(..)
                        .partition(|(at, ..): &(Instant, String, String)| *at <= Instant::now());
                    mesh.later = later;
                    let rested = mesh.saved.is_none_or(|at| at.elapsed() > SAVE);
                    (due as Vec<(Instant, String, String)>, mesh.dirty && rested)
                };
                for (_, key, zone) in due {
                    core.end_bottle(&key, &zone, true, None);
                }
                if save
                    && core.vault().is_ok()
                    && let Err(error) = core.save_mesh()
                {
                    tracing::warn!("бутылки: {error:#}");
                }
            }
        });
    }

    /// Выключатель повернули: чужое выбрасываем, о своём больше не рассказываем.
    pub(crate) fn mesh_rule_changed(&self) {
        if !self.carries() {
            *self.mesh.lock() = Mesh { dirty: true, ..Mesh::default() };
        }
        for online in self.everywhere() {
            self.helper_rule_changed(&online);
        }
    }

    /// Аккаунт убирают с этого устройства вместе со всем, что о нём известно.
    pub(crate) fn forget_sent(&self, account: &str) {
        let mut mesh = self.mesh.lock();
        let ends: Vec<String> = {
            let sent = mesh.store.sent.iter().filter(|(_, sent)| sent.account == account);
            sent.map(|(end, _)| end.clone()).collect()
        };
        for end in ends {
            mesh.store.sent.remove(&end);
        }
        mesh.dirty = true;
    }

    // ---------------------------------------------------------------- соседи

    /// Все, с кем сейчас открыто соединение, во всех базах.
    fn hops(&self) -> Vec<Hop> {
        let mut hops = Vec::new();
        for online in self.everywhere() {
            let near = online.mail.lock().near();
            hops.extend(
                near.into_iter().map(|(_, device)| Hop::Known(online.base.clone(), device)),
            );
            let helpers = online.helpers.lock().near();
            hops.extend(helpers.into_iter().map(|token| Hop::Helper(online.base.clone(), token)));
        }
        hops
    }

    fn say_hop(&self, hop: &Hop, word: &Value) -> bool {
        match hop {
            Hop::Known(base, device) => {
                self.online(base).is_ok_and(|online| online.mail.lock().whisper(device, word))
            }
            Hop::Helper(base, token) => {
                self.online(base).is_ok_and(|online| online.helpers.lock().say(token, word))
            }
        }
    }

    /// Кому можно рассказать узнанное в этом круге.
    fn some_hops(&self, limit: usize, zone: &str, except: Option<&Hop>) -> Vec<Hop> {
        let mut hops = self.hops();
        hops.retain(|hop| Some(hop) != except && hop.may_hear(zone));
        shuffle(&mut hops);
        hops.truncate(limit);
        hops
    }

    /// Соединение открылось: рассказываем, что у нас есть и что уже дошло.
    pub(crate) fn mesh_up(&self, hop: &Hop) {
        if !self.carries() {
            return;
        }
        let (have, ended) = {
            let mut mesh = self.mesh.lock();
            mesh.drop_old();
            let bottles = mesh.store.bottles.iter().filter(|(_, kept)| kept.is_for(hop));
            let have: Vec<Value> = bottles.map(|(id, _)| json!(id)).collect();
            let ended = mesh.store.ended.iter();
            let ended = ended.filter(|(_, one)| one.zones.iter().any(|zone| hop.may_hear(zone)));
            (have, ended.map(|(key, _)| json!(key)).collect::<Vec<_>>())
        };
        for word in words("mesh", "ended", ended).iter().chain(&words("mesh", "have", have)) {
            self.say_hop(hop, word);
        }
    }

    /// Слово соседа. Верить ему нельзя ни в чём, кроме того, что проверяется само.
    pub(crate) async fn on_mesh(self: &Arc<Self>, hop: Hop, mut body: Value) -> Result<()> {
        if !self.carries() {
            return Ok(());
        }
        let list = |value: &Value| -> Vec<String> {
            let list = value.as_array().into_iter().flatten().take(MAX_BOTTLES + MAX_SENT);
            list.filter_map(|one| one.as_str().filter(|text| text.len() < 64))
                .map(str::to_owned)
                .collect()
        };
        if body["flash"].is_object() {
            let flash: Flash = serde_json::from_value(body["flash"].take())?;
            if self.mesh.lock().may_flash(&hop.name()) {
                self.on_flash(flash, &hop).await;
            }
            return Ok(());
        }
        for key in list(&body["ended"]) {
            self.end_bottle(&key, &hop.zone(), false, Some(&hop));
        }
        let mut want: Vec<Value> = Vec::new();
        let mut news: Vec<Value> = Vec::new();
        {
            let mesh = self.mesh.lock();
            for id in list(&body["have"]) {
                // Есть, но из другого круга — просим всё равно: отказ бы нас выдал.
                let kept = mesh.store.bottles.get(&id);
                if kept.is_none_or(|kept| !kept.zones.contains_key(&hop.zone())) {
                    want.push(json!(id));
                }
                // Сосед ещё не слышал, что она дошла.
                if let Some(kept) = kept.filter(|kept| kept.zones.values().any(|done| *done)) {
                    let key = mesh.store.ended.iter().find(|(key, one)| {
                        one.zones.iter().any(|zone| hop.may_hear(zone))
                            && end_of(key) == kept.bottle.end
                    });
                    news.extend(key.map(|(key, _)| json!(key)));
                }
            }
        }
        for word in words("mesh", "ended", news) {
            self.say_hop(&hop, &word);
        }
        if !want.is_empty() {
            tracing::debug!("просим бутылок: {}", want.len());
        }
        for word in words("mesh", "want", want) {
            self.say_hop(&hop, &word);
        }
        let mut size = 0;
        let mut give = Vec::new();
        {
            let mesh = self.mesh.lock();
            let asked: BTreeSet<String> = list(&body["want"]).into_iter().collect();
            let asked = asked.iter().filter_map(|id| mesh.store.bottles.get(id));
            for kept in asked.filter(|kept| kept.is_for(&hop)) {
                size += kept.bottle.data.len();
                if size > PORTION {
                    break;
                }
                let hops = step(kept.bottle.hops);
                give.push(json!(Bottle { hops, ..kept.bottle.clone() }));
            }
        }
        if !give.is_empty() {
            tracing::debug!("отдаём бутылок: {}", give.len());
        }
        for word in words("mesh", "take", give) {
            self.say_hop(&hop, &word);
        }
        if body["take"].is_array() {
            let bottles: Vec<Bottle> = serde_json::from_value(body["take"].take())?;
            self.on_bottles(&hop, bottles).await;
        }
        Ok(())
    }

    async fn on_bottles(self: &Arc<Self>, hop: &Hop, bottles: Vec<Bottle>) {
        let mut fresh = Vec::new();
        for mut bottle in bottles.into_iter().filter(Bottle::is_sound) {
            let id = bottle.id();
            bottle.hops = bottle.hops.min(MAX_HOPS);
            let passes = bottle.hops > 0;
            // Своё храним и передаём, как чужое: иначе сосед понял бы, кому оно.
            if !self.mesh.lock().put(hop, bottle.clone()) {
                continue;
            }
            match self.uncork(&bottle).await {
                Ok(Some(key)) => {
                    let mut mesh = self.mesh.lock();
                    mesh.store.untold.insert(key.clone(), hop.zone());
                    mesh.later.push((self.calm(), key, hop.zone()));
                    tracing::info!("письмо пришло по цепочке");
                }
                Ok(None) => tracing::debug!("бутылка чужая"),
                Err(error) => tracing::info!("бутылка: {error:#}"),
            }
            if passes {
                fresh.push(id);
            }
        }
        self.offer_bottles(&fresh, &hop.zone(), Some(hop));
    }

    fn offer_bottles(&self, ids: &[String], zone: &str, except: Option<&Hop>) {
        let ids: Vec<Value> = ids.iter().map(|id| json!(id)).collect();
        if ids.is_empty() {
            return;
        }
        for hop in self.some_hops(FAN, zone, except) {
            for word in words("mesh", "have", ids.clone()) {
                self.say_hop(&hop, &word);
            }
        }
    }

    /// Письмо с этим ключом дошло: выбрасываем бутылку и говорим соседям.
    pub(crate) fn end_bottle(&self, key: &str, zone: &str, mine: bool, from: Option<&Hop>) {
        // Сначала — расписка: пока письмо числится в пути, второй раз его никто не бросит.
        let sent = self.mesh.lock().store.sent.get(&end_of(key)).cloned();
        if let Some(sent) = sent {
            let online = self.everywhere().into_iter().find(|one| one.account == sent.account);
            if let Some(online) = online
                && let Err(error) = self.receipt(&online, &sent.device, sent.letter, sent.own)
            {
                tracing::warn!("расписка: {error:#}");
            }
        }
        let news = self.mesh.lock().end(key, zone, mine);
        if !news {
            return;
        }
        if zone == OPEN
            && let Ok(online) = self.online(OPEN)
        {
            self.tell_post(&online, &[key.to_owned()]);
        }
        for hop in self.some_hops(usize::MAX, zone, from) {
            self.say_hop(&hop, &json!({ "t": "mesh", "ended": [key] }));
        }
    }

    // ---------------------------------------------------------------- отправитель

    /// Бросает в бутылках письма тем, до кого не достучались.
    pub(crate) fn cast(&self, online: &Online, own: &str, stuck: &[Stuck]) -> Result<()> {
        if stuck.is_empty() {
            return Ok(());
        }
        let mut fresh = Vec::new();
        let mut given = Vec::new();
        for one in stuck {
            let posted = self.has_post(online, &one.user);
            if !posted && !self.carries() {
                continue;
            }
            // Без общего секрета метку не сделать: с этим устройством мы ещё ни разу не говорили. В
            // группе с почтой вместо него — секрет, который знают участники.
            let secret = self.common_secret(online, &one.device, None).map(|(_, secret)| secret);
            let pair = || self.pair_secrets(online, own, Some(&one.device)).pop();
            let Some(secret) = secret.or_else(|| pair().filter(|_| posted).map(|one| one.1)) else {
                tracing::debug!("общего секрета с получателем ещё нет");
                continue;
            };
            for parcel in &one.parcels {
                if !self.mesh.lock().may_cast(online, &one.device, parcel) {
                    continue;
                }
                // Пока разбирали очередь, оно могло и дойти.
                let waits = self.account(online, |account| {
                    let mut waiting = account.outbox.iter();
                    waiting.any(|known| {
                        known.id == parcel.id
                            && known.is_own() == parcel.is_own()
                            && !known.done.contains(&one.device)
                    })
                });
                if !waits {
                    continue;
                }
                let (bottle, key) = self.cork(online, own, one, parcel, &secret)?;
                let id = bottle.id();
                let sent = Sent {
                    account: online.account.clone(),
                    device: one.device.clone(),
                    letter: parcel.id,
                    own: parcel.is_own(),
                    key,
                    until: bottle.until,
                };
                let mut mesh = self.mesh.lock();
                mesh.store.sent.insert(bottle.end.clone(), sent);
                let zones = HashMap::from([(online.base.clone(), false)]);
                let kept = Kept { bottle, by: String::new(), zones };
                mesh.store.bottles.insert(id.clone(), kept);
                mesh.dirty = true;
                fresh.push(id);
                given.push((parcel.id, parcel.is_own()));
            }
        }
        if fresh.is_empty() {
            return Ok(());
        }
        // Забудем ключ — не поймём, что письмо дошло.
        self.save_mesh()?;
        // Письмо ушло из рук: правку теперь надо отправлять отдельно.
        online.mail.lock().sent(&given);
        tracing::info!("писем брошено в бутылках: {}", fresh.len());
        self.offer_post(online);
        if !self.carries() {
            return Ok(());
        }
        self.offer_bottles(&fresh, &online.base, None);
        if self.hops().is_empty() {
            self.everywhere().iter().for_each(|online| online.relays.notify_one());
        }
        Ok(())
    }

    fn cork(
        &self,
        online: &Online,
        own: &str,
        to: &Stuck,
        parcel: &Parcel,
        secret: &Secret,
    ) -> Result<(Bottle, String)> {
        let salt = encode(&random::<16>()?);
        let key = Secret::generate()?.to_text();
        let letter = parcel.wrap(online, own, &to.device, &to.key)?;
        let inside = serde_json::to_vec(&Inside { letter, key: key.clone() })?;
        let binding = Binding { id: &salt, place: "mesh", from_device: own, to_device: &to.device };
        let data = online.identity.seal_carried(&to.key, binding, &inside, Some(secret))?;
        // Точный срок рассказал бы об автоудалении.
        let until = parcel.until().unwrap_or(i64::MAX).min(now() + KEEP);
        let until = (until.div_euclid(HOUR) + 1) * HOUR;
        let tag = tag_of(secret, &to.device, &salt);
        let hops = MAX_HOPS - dice(2) as u8;
        Ok((Bottle { salt, tag, end: end_of(&key), until, hops, data }, key))
    }

    /// Письмо дошло другой дорогой: бутылка больше не нужна.
    pub(crate) fn uncast(&self, online: &Online, id: Uuid, own: bool, device: &str) {
        let key = {
            let mesh = self.mesh.lock();
            let sent = mesh.store.sent.values().find(|sent| {
                sent.letter == id
                    && sent.own == own
                    && sent.device == device
                    && sent.account == online.account
            });
            sent.map(|sent| sent.key.clone())
        };
        if let Some(key) = key {
            self.mesh.lock().store.sent.remove(&end_of(&key));
            self.end_bottle(&key, &online.base, false, None);
        }
    }

    // ---------------------------------------------------------------- получатель

    /// Проверяет, нам ли бутылка, и если да, читает письмо. Возвращает ключ, который был внутри.
    async fn uncork(self: &Arc<Self>, bottle: &Bottle) -> Result<Option<String>> {
        for online in self.everywhere() {
            let Some(own) = online.device() else { continue };
            let mut secrets = self.tag_secrets(&online, &own).into_iter();
            let ours =
                |(_, secret): &(String, Secret)| tag_of(secret, &own, &bottle.salt) == bottle.tag;
            let Some((device, secret)) = secrets.find(ours) else { continue };
            let (user, key) = self.owner_of(&online, &device).context("отправитель неизвестен")?;
            if user != online.user && !self.may_ring(&online, &user) {
                bail!("отправитель нам не знаком");
            }
            let binding =
                Binding { id: &bottle.salt, place: "mesh", from_device: &device, to_device: &own };
            let data = online.identity.open_carried(&key, binding, &bottle.data, Some(&secret))?;
            let Inside { letter, key } = serde_json::from_slice(&data)?;
            if end_of(&key) != bottle.end {
                bail!("внутри не тот ключ");
            }
            if letter.at < now() - 2 * KEEP {
                bail!("слишком старое");
            }
            self.read(&online, &own, letter.open_from(&own, &user, &device)).await?;
            return Ok(Some(key));
        }
        Ok(None)
    }

    // ---------------------------------------------------------------- почта группы

    /// Секреты, которыми нам могли пометить письмо, и от кого оно тогда.
    fn tag_secrets(&self, online: &Online, own: &str) -> Vec<(String, Secret)> {
        let seals = self.account(online, |account| {
            let seals = account.seals.iter();
            let all = seals.flat_map(|(device, seals)| seals.iter().map(move |one| (device, one)));
            all.filter_map(|(device, seal)| Some((device.clone(), seal.secret()?))).collect()
        });
        let mut all: Vec<(String, Secret)> = seals;
        all.extend(self.pair_secrets(online, own, None));
        all
    }

    /// Секреты пар в группах, у которых есть почта. Знают их все участники, поэтому содержимое
    /// закрыто ещё и ключами двоих. Устройство у человека без аккаунта одно, и зовут его так же.
    fn pair_secrets(
        &self,
        online: &Online,
        own: &str,
        only: Option<&str>,
    ) -> Vec<(String, Secret)> {
        self.account(online, |account| {
            let circles = account.circles.values();
            let posted = circles.filter(|one| one.closed_at.is_none() && one.lend().is_some());
            posted.flat_map(|circle| circle.pairs(own, only)).collect()
        })
    }

    /// Свои письма, которые есть только у нас, и кому они.
    pub(crate) fn held_mail(&self, online: &Online) -> Vec<(String, String)> {
        let mesh = self.mesh.lock();
        let ours = mesh.store.bottles.iter().filter(|(_, kept)| kept.is_held());
        ours.filter_map(|(id, kept)| {
            let sent = mesh.store.sent.get(&kept.bottle.end)?;
            (sent.account == online.account).then(|| (id.clone(), sent.device.clone()))
        })
        .collect()
    }

    pub(crate) fn held_bottles(&self, ids: &[String]) -> Vec<Value> {
        let mesh = self.mesh.lock();
        let held = ids.iter().filter_map(|id| mesh.store.bottles.get(id));
        held.filter(|kept| kept.is_held()).map(|kept| json!(kept.bottle)).collect()
    }

    /// Почта приняла их на хранение: держать письма ещё и у себя незачем.
    pub(crate) fn drop_held(&self, ids: &[String]) {
        let mut mesh = self.mesh.lock();
        for id in ids {
            if mesh.store.bottles.get(id).is_some_and(Kept::is_held) {
                mesh.store.bottles.remove(id);
                mesh.dirty = true;
            }
        }
    }

    pub(crate) fn ended_keys(&self) -> Vec<String> {
        let mesh = self.mesh.lock();
        let ended = mesh.store.ended.iter().filter(|(_, one)| one.zones.contains(OPEN));
        ended.map(|(key, _)| key.clone()).collect()
    }

    /// Делит письма из почты на свои и остальные: у каждого — номер, соль и метка. `boards` —
    /// группы и секреты их объявлений.
    pub(crate) async fn ours_among(
        &self,
        online: &Online,
        list: Vec<Listed>,
        boards: Vec<(String, Secret)>,
    ) -> (Vec<Listed>, Vec<Listed>) {
        let Some(own) = online.device() else { return (Vec::new(), list) };
        let mut secrets: Vec<(String, Secret)> = boards;
        let mine = self.tag_secrets(online, &own).into_iter();
        secrets.extend(mine.map(|(_, secret)| (own.clone(), secret)));
        // Писем бывают тысячи, и у каждого надо примерить все секреты.
        let look = tokio::task::spawn_blocking(move || {
            let ours = |salt: &str, tag: &str| {
                secrets.iter().any(|(to, secret)| tag_of(secret, to, salt) == tag)
            };
            list.into_iter().partition(|(_, salt, tag)| ours(salt, tag))
        });
        look.await.unwrap_or_default()
    }

    /// Читает письма из почты и возвращает их ключи: по ним почта выбросит бутылки.
    pub(crate) async fn take_from_post(self: &Arc<Self>, bottles: Vec<Bottle>) -> Vec<Value> {
        let mut keys = Vec::new();
        for bottle in bottles.into_iter().filter(Bottle::is_sound) {
            match self.uncork(&bottle).await {
                Ok(Some(key)) => {
                    let mut mesh = self.mesh.lock();
                    mesh.store.untold.insert(key.clone(), OPEN.to_owned());
                    mesh.later.push((self.calm(), key.clone(), OPEN.to_owned()));
                    keys.push(json!(key));
                }
                Ok(None) => {}
                Err(error) => tracing::info!("письмо из почты: {error:#}"),
            }
        }
        tracing::info!("писем из почты группы: {}", keys.len());
        keys
    }

    // ---------------------------------------------------------------- просьбы соединиться

    /// Передаёт просьбу дальше. Соседям она ничего не говорит о том, чья она и кому.
    fn pass_flash(&self, flash: Flash, zone: &str, from: Option<&Hop>) {
        let id = short(format!("{}\n{}", flash.place, flash.data).as_bytes());
        self.mesh.lock().flashes.insert(id, Instant::now());
        let flash = Flash { hops: step(flash.hops), ..flash };
        if flash.hops == 0 && from.is_some() {
            return;
        }
        let word = json!({ "t": "mesh", "flash": flash });
        for hop in self.some_hops(FLASH_FAN, zone, from) {
            self.say_hop(&hop, &word);
        }
    }

    async fn on_flash(self: &Arc<Self>, flash: Flash, hop: &Hop) {
        let id = short(format!("{}\n{}", flash.place, flash.data).as_bytes());
        let old = self.mesh.lock().flashes.contains_key(&id);
        if old || flash.data.len() > MAX_BOTTLE || flash.place.len() != 64 {
            return;
        }
        if let (Some(tag), Ok(data)) = (crate::open::unhex(&flash.place), decode(&flash.data))
            && let Ok((online, open)) = self.rendezvous()
        {
            self.on_place(&online, &open, tag, &data, None).await;
        }
        self.pass_flash(flash, &hop.zone(), Some(hop));
    }
}

impl Mesh {
    fn may_cast(&self, online: &Online, device: &str, parcel: &Parcel) -> bool {
        let sent = &self.store.sent;
        let held = self.store.bottles.values().filter(|kept| kept.is_held());
        sent.len() < MAX_SENT
            && held.count() < MAX_HELD
            && !sent.values().any(|sent| {
                sent.letter == parcel.id
                    && sent.own == parcel.is_own()
                    && sent.device == device
                    && sent.account == online.account
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bottle(long: usize, key: &str) -> Bottle {
        let salt = encode(&random::<16>().unwrap());
        let tag = encode(&[1; 16]);
        let (until, data) = (now() + HOUR, "a".repeat(long));
        Bottle { salt, tag, end: end_of(key), until, hops: 3, data }
    }

    fn known(base: &str, name: &str) -> Hop {
        Hop::Known(base.into(), name.into())
    }

    fn helper(base: &str, name: &str) -> Hop {
        Hop::Helper(base.into(), name.into())
    }

    #[test]
    fn a_greedy_neighbour_pushes_out_only_himself() {
        let mut mesh = Mesh::default();
        assert!(mesh.put(&known("b", "anna"), bottle(100, "a")));
        for n in 0..400 {
            mesh.put(&helper("b", "eva"), bottle(50 << 10, &n.to_string()));
        }
        let bytes: usize = mesh.store.bottles.values().map(|kept| kept.bottle.data.len()).sum();
        assert!(bytes <= MAX_BYTES);
        assert!(mesh.store.bottles.values().any(|kept| kept.by == known("b", "anna").name()));
    }

    #[test]
    fn only_the_right_key_throws_a_bottle_away() {
        let mut mesh = Mesh::default();
        let (anna, one) = (known("b", "anna"), bottle(10, "key"));
        assert!(mesh.put(&anna, one.clone()) && !mesh.put(&known("b", "boris"), one.clone()));
        assert!(!mesh.end("other", "b", false), "о чужом не рассказываем");
        assert!(mesh.store.ended.is_empty() && mesh.store.bottles[&one.id()].is_for(&anna));
        assert!(mesh.end("key", "b", false) && !mesh.end("key", "b", false));
        assert!(!mesh.store.bottles[&one.id()].is_for(&anna));
        assert!(!mesh.put(&anna, one), "второй раз не берём");
    }

    #[test]
    fn those_who_know_our_name_cannot_tell_where_else_we_are() {
        let (friend, other) = (known("home", "anna"), known("work", "boris"));
        let (stranger, far) = (helper("home", "x"), helper("work", "y"));
        let mut mesh = Mesh::default();
        // От друга из одной базы: друг из другой об этом не узнает.
        let one = bottle(10, "one");
        mesh.put(&friend, one.clone());
        let sees = |mesh: &Mesh, one: &Bottle, hop: &Hop| mesh.store.bottles[&one.id()].is_for(hop);
        assert!(sees(&mesh, &one, &friend) && !sees(&mesh, &one, &other));
        assert!(sees(&mesh, &one, &stranger) && sees(&mesh, &one, &far));
        // От безымянного помощника: даже друзья из той же базы не узнают.
        let two = bottle(10, "two");
        mesh.put(&stranger, two.clone());
        assert!(!sees(&mesh, &two, &friend) && !sees(&mesh, &two, &other));
        assert!(sees(&mesh, &two, &far));
        // О доставке услышали от помощника, а друг пусть узнаёт сам: на вид ничего не изменилось.
        assert!(mesh.end("one", &stranger.zone(), false));
        assert!(sees(&mesh, &one, &friend) && !sees(&mesh, &one, &stranger));
        assert!(!friend.may_hear(&stranger.zone()) && !friend.may_hear("work"));
        assert!(far.may_hear("home"));
    }

    #[test]
    fn a_changed_bottle_is_another_bottle_and_odd_ones_are_refused() {
        let one = bottle(10, "key");
        assert!(one.is_sound());
        assert_ne!(one.id(), Bottle { data: "b".into(), ..one.clone() }.id());
        assert_eq!(one.id(), Bottle { hops: 1, ..one.clone() }.id());
        assert!(!Bottle { until: now() + 30 * KEEP, ..one.clone() }.is_sound());
        assert!(!Bottle { until: now() - 1, ..one.clone() }.is_sound());
        assert!(!Bottle { data: "a".repeat(MAX_BOTTLE + 1), ..one }.is_sound());
    }

    #[test]
    fn tags_differ_every_time_and_count_does_not_grow() {
        let secret = Secret::generate().unwrap();
        assert_ne!(tag_of(&secret, "d", "1"), tag_of(&secret, "d", "2"));
        assert_ne!(tag_of(&secret, "d", "1"), tag_of(&secret, "e", "1"));
        assert!((0..200).all(|_| step(255) <= MAX_HOPS && step(0) == 0));
        let mut mesh = Mesh::default();
        assert_eq!((0..FLASHES * 2).filter(|_| mesh.may_flash("eva")).count(), FLASHES);
        assert!(mesh.may_flash("anna"));
    }
}
