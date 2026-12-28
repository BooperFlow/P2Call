//! Медиасервер, который владелец группы без базы дал всем участникам ([`crate::open::Lend`]).
//!
//! К нему ведёт одна дорога, и по ней идёт всё: звонки и стримы, когда напрямую нельзя, и почта — в
//! неё кладут письма тем, кого сейчас нет в сети. Письма те же, что в бутылках ([`crate::mesh`]):
//! сервер не видит ни кто пишет, ни кому, ни о чём. Свой медиасервер остаётся важнее этого, если
//! группа не решила прятать адреса: тогда все встречаются только здесь.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Context, Result};
use p2c_cast::Place;
use p2c_crypto::{Secret, encode, random};
use p2c_direct::RelayServer;
use p2c_net::Post;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, sleep_until};

use crate::core::{Core, Online};
use crate::home::Way;
use crate::mesh::{Bottle, Listed, dice, tag_of};
use crate::open::{Circle, Lend, News, OPEN};
use crate::road::MediaServer;

/// Молчащего сервер отпускает через полторы минуты.
const ALIVE: Duration = Duration::from_secs(45);
const AGAIN: Duration = Duration::from_secs(5);
const LONGEST: Duration = Duration::from_secs(240);
/// Сколько ждать, что сервер примет ссылку, когда владелец даёт его группе.
const FIRST: Duration = Duration::from_secs(30);
/// Объявления: сколько подождать, прежде чем вешать своё, сколько оно висит и когда его обновить.
const SETTLE: Duration = Duration::from_millis(1200);
const LIVES: i64 = 7 * 24 * 60 * 60 * 1000;
const RENEW: i64 = 4 * 24 * 60 * 60 * 1000;
/// Больше чужих бутылок не помним.
const MAX_OTHERS: usize = 40_000;

pub(crate) struct Lent {
    /// Каким группам он служит и прячут ли они адреса.
    circles: BTreeMap<String, bool>,
    found: Option<Found>,
    /// Почта на связи.
    post: Option<mpsc::UnboundedSender<Value>>,
    /// Чужие с виду бутылки. Узнаем о новом участнике — примерим его секрет и к ним.
    others: Vec<Listed>,
    /// Объявления каждой группы, которые сейчас висят.
    boards: HashMap<String, Vec<Board>>,
    bell: Arc<Notify>,
    task: JoinHandle<()>,
}

pub(crate) struct Found {
    relay: RelayServer,
    cast: Option<Place>,
    road: Arc<p2c_cast::Road>,
}

impl Drop for Lent {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Объявление: всё, что знает о группе тот, кто его повесил. По нему новости узнают и те, кто больше
/// никого в сети не застал.
struct Board {
    epoch: u32,
    summary: String,
    /// Чем его снять.
    key: String,
    until: i64,
}

/// Что в нём.
#[derive(Serialize, Deserialize)]
struct Notice {
    news: News,
    summary: String,
    key: String,
}

const NOTICE: &str = "board";

pub(crate) type LentAll = BTreeMap<String, Lent>;

/// Что показать о медиасервере группы.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LentView {
    /// Участники не видят адресов друг друга.
    pub hide: bool,
    pub found: bool,
}

impl Online {
    /// Сервер, который помогает этой группе.
    pub(crate) fn lent_cast(&self, circle: &str) -> Option<(Place, bool)> {
        let lent = self.lent.lock();
        lent.values().find_map(|one| {
            let hide = *one.circles.get(circle)?;
            Some((one.found.as_ref()?.cast.clone()?, hide))
        })
    }

    /// Входы в дороги к таким серверам и настоящие адреса за ними.
    pub(crate) fn lent_roads(&self) -> Vec<(std::net::SocketAddrV4, Vec<std::net::SocketAddrV4>)> {
        let lent = self.lent.lock();
        let found = lent.values().filter_map(|one| one.found.as_ref());
        found.map(|found| (found.road.door(), found.road.known())).collect()
    }

    pub(crate) fn lent_view(&self, circle: &str) -> Option<LentView> {
        let lent = self.lent.lock();
        lent.values().find_map(|one| {
            let hide = *one.circles.get(circle)?;
            Some(LentView { hide, found: one.found.is_some() && one.post.is_some() })
        })
    }

    pub(crate) fn lent_moved(&self) {
        for one in self.lent.lock().values() {
            if let Some(found) = &one.found {
                found.road.doubt();
            }
            one.bell.notify_one();
        }
    }
}

impl Core {
    /// Общие группы с человеком.
    fn circles_with(&self, online: &Online, user: &str) -> BTreeSet<String> {
        self.account(online, |account| {
            let circles = account.circles.values();
            let shared = circles.filter(|one| one.closed_at.is_none() && one.has(user));
            shared.map(|one| one.id.clone()).collect()
        })
    }

    /// Сервер, через который можно говорить с соседом по группе; второе — прячут ли там адреса.
    pub(crate) fn lent_relay(&self, online: &Online, user: &str) -> Option<(RelayServer, bool)> {
        if online.lent.lock().is_empty() {
            return None;
        }
        let shared = self.circles_with(online, user);
        let lent = online.lent.lock();
        let fits = lent.values().filter_map(|one| {
            let mut hides = one.circles.iter().filter(|(id, _)| shared.contains(*id)).peekable();
            hides.peek()?;
            Some((one.found.as_ref()?.relay.clone(), hides.any(|(_, hide)| *hide)))
        });
        fits.max_by_key(|(_, hide)| *hide)
    }

    /// Есть ли почта, в которую можно положить письмо этому человеку.
    pub(crate) fn has_post(&self, online: &Online, user: &str) -> bool {
        if online.lent.lock().values().all(|one| one.post.is_none()) {
            return false;
        }
        let shared = self.circles_with(online, user);
        let lent = online.lent.lock();
        let mut ready = lent.values().filter(|one| one.post.is_some());
        ready.any(|one| one.circles.keys().any(|id| shared.contains(id)))
    }

    /// Сверяет серверы с тем, что записано в группах.
    pub(crate) fn settle_lent(self: &Arc<Self>, online: &Arc<Online>) {
        let mut wanted: BTreeMap<String, BTreeMap<String, bool>> = BTreeMap::new();
        self.account(online, |account| {
            for circle in account.circles.values().filter(|circle| circle.closed_at.is_none()) {
                if let Some(Lend { link, hide }) = circle.lend() {
                    wanted.entry(link.clone()).or_default().insert(circle.id.clone(), *hide);
                }
            }
        });
        let mut lent = online.lent.lock();
        lent.retain(|link, _| wanted.contains_key(link));
        for (link, circles) in wanted {
            if let Some(known) = lent.get_mut(&link) {
                known.circles = circles;
                // В группе что-то изменилось: проверим и письма, и объявления.
                known.bell.notify_one();
                continue;
            }
            let Ok(server) = MediaServer::parse(&link, "", "", false) else { continue };
            let bell = Arc::new(Notify::new());
            let way = Way::to(self, &server);
            let place = (Arc::downgrade(self), Arc::downgrade(online), link.clone());
            let task = tokio::spawn(attend(place, server, way, bell.clone()));
            let (found, post) = (None, None);
            let (others, boards) = (Vec::new(), HashMap::new());
            lent.insert(link, Lent { circles, found, post, others, boards, bell, task });
        }
    }

    /// Владелец даёт группе медиасервер (`None` — забирает), сначала проверив его.
    pub async fn lend_media(
        self: &Arc<Self>,
        id: &str,
        link: Option<&str>,
        hide: bool,
    ) -> Result<()> {
        let online = self.online(OPEN)?;
        let known = self.account(&online, |account| account.circles.get(id).cloned());
        let known = known.filter(|circle| circle.is_mine());
        let known = known.context("Это может только владелец группы")?;
        let lend = match link {
            None => None,
            // Меняют только то, прятать ли адреса.
            Some("") => {
                let link = known.lend().context("Медиасервера здесь нет")?.link.clone();
                Some(Lend { link, hide })
            }
            Some(link) => {
                let lend = Lend::new(link, hide)?;
                self.try_post(&lend.server()?).await?;
                Some(lend)
            }
        };
        let old = known.lend().map(|lend| lend.link.clone());
        self.lend_out(&online, id, lend, old.as_deref()).await
    }

    async fn try_post(self: &Arc<Self>, server: &MediaServer) -> Result<()> {
        let come = async {
            let road = Way::to(self, server).road().await.context("Медиасервер не подошёл")?;
            let post = Post::open(road.door(), &server.user, &server.password).await;
            post.context("Группе нужна программа P2Call Media 0.5.0 или новее")
        };
        let come = tokio::time::timeout(FIRST, come).await;
        come.context("Медиасервер не отвечает")?.map(drop)
    }

    // ---------------------------------------------------------------- почта

    /// Предлагает почте свои письма. Она попросит те, которых у неё нет.
    pub(crate) fn offer_post(&self, online: &Online) {
        let held = self.held_mail(online);
        if held.is_empty() {
            return;
        }
        // Кто нас ещё не знает, не узнает и письма от нас: сначала — объявление, где мы есть.
        let links: Vec<String> = online.lent.lock().keys().cloned().collect();
        for link in links {
            if let Err(error) = self.tend_boards(online, &link) {
                tracing::info!("объявление группы: {error:#}");
            }
        }
        let shared: BTreeMap<&String, BTreeSet<String>> =
            held.iter().map(|(_, user)| (user, self.circles_with(online, user))).collect();
        let lent = online.lent.lock();
        for one in lent.values() {
            let Some(post) = &one.post else { continue };
            let ours = |user| one.circles.keys().any(|id| shared[user].contains(id));
            let have = held.iter().filter(|(_, user)| ours(user)).map(|(id, _)| json!(id));
            for word in crate::carry::words("mesh", "have", have.collect()) {
                let _ = post.send(word);
            }
        }
    }

    /// Говорит почте, что письма с этими ключами дошли.
    pub(crate) fn tell_post(&self, online: &Online, keys: &[String]) {
        for post in online.lent.lock().values().filter_map(|one| one.post.as_ref()) {
            for part in keys.chunks(500) {
                let _ = post.send(json!({ "t": "mesh", "ended": part }));
            }
        }
    }

    fn post_up(&self, online: &Online, link: &str) -> Option<mpsc::UnboundedReceiver<Value>> {
        let (post, words) = mpsc::unbounded_channel();
        {
            let mut lent = online.lent.lock();
            let one = lent.get_mut(link)?;
            one.post = Some(post);
            one.others.clear();
            one.boards.clear();
        }
        // Пока нас не было, что-то могло дойти и другой дорогой.
        self.tell_post(online, &self.ended_keys());
        self.offer_post(online);
        online.mailbox.notify_one();
        self.touch();
        Some(words)
    }

    /// Слово почты. Верить ей нельзя ни в чём, кроме того, что проверяется само.
    async fn on_post(
        self: &Arc<Self>,
        online: &Arc<Online>,
        link: &str,
        mut word: Value,
    ) -> Result<()> {
        let texts = |value: &Value| -> Vec<String> {
            let list = value.as_array().into_iter().flatten().filter_map(Value::as_str);
            list.filter(|text| text.len() < 64).map(str::to_owned).collect()
        };
        let ended = texts(&word["ended"]);
        if let Some(one) = online.lent.lock().get_mut(link).filter(|_| !ended.is_empty()) {
            // Объявление снял кто-то другой. Если нового нет, повесим своё.
            for boards in one.boards.values_mut() {
                boards.retain(|board| !ended.contains(&board.key));
            }
        }
        for key in ended {
            self.end_bottle(&key, OPEN, false, None);
        }
        self.drop_held(&texts(&word["kept"]));
        let answer = |words: Vec<Value>| {
            let lent = online.lent.lock();
            let Some(post) = lent.get(link).and_then(|one| one.post.as_ref()) else { return };
            for word in words {
                let _ = post.send(word);
            }
        };
        if word["list"].is_array() {
            let list: Vec<Listed> = serde_json::from_value(word["list"].take())?;
            self.sort_mail(online, link, list).await;
        }
        let want = texts(&word["want"]);
        if !want.is_empty() {
            answer(crate::carry::words("mesh", "take", self.held_bottles(&want)));
        }
        if word["take"].is_array() {
            let bottles: Vec<Bottle> = serde_json::from_value(word["take"].take())?;
            let letters = self.read_boards(online, link, bottles)?;
            let keys = self.take_from_post(letters).await;
            answer(crate::carry::words("mesh", "ended", keys));
        }
        Ok(())
    }

    /// Просит у почты всё, что для нас, а остальное запоминает.
    async fn sort_mail(&self, online: &Online, link: &str, mut list: Vec<Listed>) {
        let boards: Vec<(String, Secret)> = {
            let mut lent = online.lent.lock();
            let Some(one) = lent.get_mut(link) else { return };
            list.append(&mut one.others);
            let circles: Vec<String> = one.circles.keys().cloned().collect();
            drop(lent);
            self.account(online, |account| {
                let circles = circles.iter().filter_map(|id| account.circles.get(id));
                let halls = circles.flat_map(|one| one.halls().map(move |(_, hall)| (one, hall)));
                halls.map(|(one, hall)| (one.id.clone(), hall.door(&one.id))).collect()
            })
        };
        let (ours, others) = self.ours_among(online, list, boards).await;
        let mut lent = online.lent.lock();
        let Some(one) = lent.get_mut(link) else { return };
        one.others.extend(others);
        let spare = one.others.len().saturating_sub(MAX_OTHERS);
        one.others.drain(..spare);
        let Some(post) = &one.post else { return };
        let ours = ours.into_iter().map(|(id, ..)| json!(id)).collect();
        for word in crate::carry::words("mesh", "want", ours) {
            let _ = post.send(word);
        }
    }

    // ---------------------------------------------------------------- объявления

    /// Читает объявления, а письма возвращает.
    fn read_boards(
        self: &Arc<Self>,
        online: &Arc<Online>,
        link: &str,
        bottles: Vec<Bottle>,
    ) -> Result<Vec<Bottle>> {
        let open = online.open().context("это не база")?.clone();
        let mut letters = Vec::new();
        for bottle in bottles {
            let ids: Vec<String> = {
                let lent = online.lent.lock();
                lent.get(link).into_iter().flat_map(|one| one.circles.keys().cloned()).collect()
            };
            let found = self.account(online, |account| {
                let circles = ids.iter().filter_map(|id| account.circles.get(id));
                let mut halls = circles.flat_map(|one| one.halls().map(move |hall| (one, hall)));
                halls.find_map(|(circle, (epoch, hall))| {
                    let sealed = bottle.as_board(&hall.door(&circle.id), &circle.id)?;
                    let open = || {
                        let text = hall.open_word(NOTICE, &p2c_crypto::decode(sealed)?)?;
                        anyhow::Ok(serde_json::from_slice::<Notice>(&text)?)
                    };
                    Some((circle.clone(), epoch, open()))
                })
            });
            let Some((circle, epoch, notice)) = found else {
                letters.push(bottle);
                continue;
            };
            let Notice { news, summary, key } = match notice {
                Ok(notice) => notice,
                Err(error) => {
                    tracing::info!("объявление группы: {error:#}");
                    continue;
                }
            };
            let id = circle.id.clone();
            if let Some(one) = online.lent.lock().get_mut(link) {
                let board = Board { epoch, summary, key, until: bottle.until() };
                one.boards.entry(id).or_default().push(board);
            }
            // Чему в нём верить, решают подписи и пропуска, как и в любых новостях.
            self.take_news(online, &open, circle, news, "")?;
        }
        Ok(letters)
    }

    /// Вешает объявление, если нынешнее устарело, и снимает прежние. Новости мы уже прочли, поэтому
    /// в нём есть и всё, что было в них.
    pub(crate) fn tend_boards(&self, online: &Online, link: &str) -> Result<()> {
        let circles: Vec<Circle> = {
            let lent = online.lent.lock();
            let ids: Vec<String> =
                lent.get(link).into_iter().flat_map(|one| one.circles.keys().cloned()).collect();
            drop(lent);
            self.account(online, |account| {
                ids.iter().filter_map(|id| account.circles.get(id).cloned()).collect()
            })
        };
        let now = online.open().context("это не база")?.nodes.now();
        for circle in circles.into_iter().filter(|circle| circle.version() > 0) {
            let summary = circle.summary();
            let mut fresh = Vec::new();
            let mut lent = online.lent.lock();
            let Some(one) = lent.get_mut(link) else { return Ok(()) };
            let Some(post) = one.post.clone() else { return Ok(()) };
            let known = one.boards.entry(circle.id.clone()).or_default();
            for (epoch, hall) in circle.halls() {
                let fits = |board: &Board| {
                    board.epoch == epoch && board.summary == summary && board.until > now + RENEW
                };
                if known.iter().any(fits) {
                    continue;
                }
                // Кто о новом ключе ещё не слышал, тому хватит устава: ключ для него внутри.
                let mut parts = circle.news_parts();
                if epoch != circle.epoch {
                    parts.truncate(1);
                }
                let secret = hall.door(&circle.id);
                for news in parts {
                    let key = Secret::generate()?.to_text();
                    let notice = Notice { news, summary: summary.clone(), key: key.clone() };
                    let data = hall.seal_word(NOTICE, &serde_json::to_vec(&notice)?)?;
                    let salt = encode(&random::<16>()?);
                    let tag = tag_of(&secret, &circle.id, &salt);
                    let until = now + LIVES;
                    let bottle = Bottle::board(salt, tag, &key, until, encode(&data));
                    let _ = post.send(json!({ "t": "mesh", "take": [bottle] }));
                    fresh.push(Board { epoch, summary: summary.clone(), key, until });
                }
            }
            known.append(&mut fresh);
            let (fine, old): (Vec<Board>, Vec<Board>) = std::mem::take(known)
                .into_iter()
                .partition(|board| board.summary == summary && board.until > now + RENEW);
            *known = fine;
            let old: Vec<Value> = old.into_iter().map(|board| json!(board.key)).collect();
            for word in crate::carry::words("mesh", "ended", old) {
                let _ = post.send(word);
            }
        }
        Ok(())
    }
}

type Whose = (Weak<Core>, Weak<Online>, String);

/// Держит дорогу до сервера и почту на ней.
async fn attend(whose: Whose, server: MediaServer, way: Arc<Way>, bell: Arc<Notify>) {
    let mut pause = AGAIN;
    loop {
        let since = Instant::now();
        if let Err(error) = stay(&whose, &server, &way, &bell).await {
            tracing::info!("медиасервер группы: {error:#}");
        }
        let (Some(core), Some(online)) = (whose.0.upgrade(), whose.1.upgrade()) else { return };
        if let Some(one) = online.lent.lock().get_mut(&whose.2) {
            one.post = None;
            one.found.take_if(|found| !found.road.alive());
        }
        core.touch();
        drop((core, online));
        if since.elapsed() > LONGEST {
            pause = AGAIN;
        }
        tokio::select! {
            () = sleep(pause) => pause = (pause * 2).min(LONGEST),
            // Сеть сменилась: теперь может и получиться.
            () = bell.notified() => pause = AGAIN,
        }
    }
}

async fn stay(whose: &Whose, server: &MediaServer, way: &Arc<Way>, bell: &Notify) -> Result<()> {
    let (core, online, link) = whose;
    let both = || Some((core.upgrade()?, online.upgrade()?));
    let road = way.road().await?;
    {
        let (core, online) = both().context("приложение закрывается")?;
        let (relay, cast) = server.behind(road.clone());
        let mut lent = online.lent.lock();
        let one = lent.get_mut(link).context("группы больше нет")?;
        let news = one.found.replace(Found { relay, cast, road: road.clone() }).is_none();
        drop(lent);
        if news {
            for bell in [&online.mailbox, &online.lorry, &online.roads] {
                bell.notify_one();
            }
            core.touch();
        }
    }
    let mut post = Post::open(road.door(), &server.user, &server.password).await?;
    let mut words = {
        let (core, online) = both().context("приложение закрывается")?;
        core.post_up(&online, link).context("группы больше нет")?
    };
    let mut alive = tokio::time::interval(ALIVE);
    // Сначала читаем, что уже висит, а потом решаем, есть ли что добавить. Каждый ждёт своё время:
    // одинаковые объявления от всех сразу ни к чему.
    let calm = || Instant::now() + SETTLE + Duration::from_millis(dice(1500) as u64);
    let mut tend = Some(calm());
    loop {
        tokio::select! {
            word = post.hear() => {
                let (core, online) = both().context("приложение закрывается")?;
                core.on_post(&online, link, word?).await?;
                tend.get_or_insert_with(calm);
            }
            word = words.recv() => post.say(&word.context("почта закрыта")?).await?,
            _ = alive.tick() => {
                post.say(&json!({ "t": "mesh" })).await?;
                // Что почта не приняла сразу, предложим снова.
                let (core, online) = both().context("приложение закрывается")?;
                core.offer_post(&online);
            }
            () = bell.notified() => {
                let (core, online) = both().context("приложение закрывается")?;
                core.offer_post(&online);
                core.sort_mail(&online, link, Vec::new()).await;
                tend.get_or_insert_with(calm);
            }
            () = sleep_until(tend.unwrap_or_else(Instant::now)), if tend.is_some() => {
                tend = None;
                let (core, online) = both().context("приложение закрывается")?;
                core.tend_boards(&online, link)?;
            }
        }
    }
}
