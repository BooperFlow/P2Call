//! Жизнь групп без базы ([`super::circle`]): кто на связи, встреча новичков и передача новостей.
//!
//! Кто на связи, участники узнают из коротких слов у «двери» — места встречи на публичных узлах,
//! имя которого знает только группа. Одно слово слышат сразу все, поэтому узлам всё равно, сколько
//! в группе людей. Всё остальное идёт внутри прямых соединений.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use p2c_crypto::{PublicKey, Secret};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::circle::{
    Changed, Charter, Circle, CircleInvite, Heard, Lend, MAX_MEMBERS, Me, News, Signed, Word,
    first_channels, greeters,
};
use super::{OPEN, PERIOD, Rendezvous, Tag, hex};
use crate::core::{Core, Online};
use crate::history::Message;
use crate::model::{Here, Whereabouts};
use crate::store::{Account, Person};

/// Как часто напоминать о себе и сколько верить чужому слову. В разговоре список должен быть точнее.
const BEAT: Duration = Duration::from_secs(270);
const FRESH: i64 = 11 * 60 * 1000;
const TALK_BEAT: Duration = Duration::from_secs(50);
const TALK_FRESH: i64 = 130 * 1000;
/// Первое слово могло пропасть: пока никто не ответил, здороваемся снова, но всё реже.
const FIRST_BEAT: Duration = Duration::from_secs(5);
/// Перемены подряд говорим одним словом.
const GAP: Duration = Duration::from_millis(800);
/// Сколько участников встречают вернувшегося и как часто можно звать одного человека.
const GREETERS: usize = 3;
const AGAIN: Duration = Duration::from_secs(20);
/// За это время мёртвое соединение закрывается, если в нём усомниться.
const SETTLES: Duration = Duration::from_millis(4500);
/// Новичок сначала должен услышать наше имя, а потом уже нас.
const POLITE: Duration = Duration::from_millis(600);
/// Правила о сетевых адресах сменились: прежние соединения закроются не раньше этого.
const LAST_WORDS: Duration = Duration::from_millis(1500);
/// Столько слов помещается в одно сообщение.
const PART: usize = 40;
/// Дольше закрытие приложения ждать не заставляем.
const GOODBYE: Duration = Duration::from_millis(700);
/// Больше прежних сообщений из одного канала новичок не забирает, а молчащего не ждёт.
const STORY: usize = 1000;
const SILENT: Duration = Duration::from_secs(20);
/// Когда снова спросить того, кто промолчал.
const ASK_AGAIN: Duration = Duration::from_secs(60);
/// Слово у двери дополняется до ровной длины.
const EVEN: usize = 256;
const MAX_CIRCLES: usize = 50;
/// Сколько помнить распущенную группу, чтобы сказать о ней остальным.
const REMEMBER: i64 = 30 * 24 * 60 * 60 * 1000;

/// Что происходит в группе сейчас. Живёт только в памяти.
#[derive(Default)]
pub(super) struct Round {
    present: BTreeMap<String, (Signed, Word)>,
    said: Option<Instant>,
    /// Сколько раз поздоровались без ответа.
    knocks: u32,
    /// Есть что сказать, не дожидаясь своего часа.
    news: bool,
    called: HashMap<String, Instant>,
    /// Кого ещё позвать, когда пройдёт пауза.
    later: BTreeSet<String>,
    /// Какие новости каждому уже отдали и по какому соединению: сказанное в прежнее могло пропасть.
    told: HashMap<String, (u64, String)>,
    story: Option<Story>,
    /// Эти отдали прежние сообщения, но сами знают не все. Спросим снова, когда они скажут, что
    /// дослушали, а тех, кто промолчал или отказал, — в указанный срок.
    partly: HashMap<String, Option<Instant>>,
}

/// Прежние сообщения идут сюда: канал за каналом, каждый с конца.
struct Story {
    from: String,
    heard: Instant,
    channels: Vec<String>,
    before: Option<usize>,
    got: Vec<Message>,
    count: usize,
    /// Рассказчик и сам знает всё.
    whole: bool,
}

impl Story {
    fn word(&self, id: &str) -> Value {
        let channel = self.channels.last();
        json!({ "t": "circle", "id": id, "get": channel, "before": self.before })
    }
}

impl Round {
    pub(super) fn again(&mut self) {
        self.news = true;
    }
}

fn is_fresh(word: &Word, now: i64) -> bool {
    let talking = word.place.as_ref().is_some_and(|place| place.channel.is_some());
    now - word.at < if talking { TALK_FRESH } else { FRESH }
}

/// Что говорят у двери.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Said {
    Word(Signed),
    Bye(News),
}

impl Rendezvous {
    /// Все секреты, по которым нас ждёт этот человек: как друга и как соседа по группе.
    pub(super) fn secrets_with(&self, person: &Person, own: &str, to: &str) -> Vec<Secret> {
        let friend = Secret::parse(&person.secret).ok().filter(|_| person.contact);
        let shared = self
            .account(|account| account.circles.values().find_map(|circle| circle.pair(own, to)));
        friend.into_iter().chain(shared).collect()
    }

    /// Мы сели в другой канал или вернулись: группа должна узнать.
    pub(crate) fn moved(&self, circle: &str) {
        self.inside.lock().rounds.entry(circle.to_owned()).or_default().news = true;
        self.bell.notify_one();
    }

    fn me<'a>(&self, online: &'a Online) -> Me<'a> {
        Me {
            user: &online.user,
            identity: &online.identity,
            name: self.name(),
            nodes: self.own_nodes(),
        }
    }
}

impl Core {
    fn circle(&self, online: &Online, id: &str) -> Result<Circle> {
        let known = self.account(online, |account| account.circles.get(id).cloned());
        known.context("Этой группы больше нет")
    }

    /// Запоминает группу и показывает, что изменилось.
    fn keep_circle(self: &Arc<Self>, online: &Arc<Online>, circle: Circle) -> Result<()> {
        self.change_account(online, |account| account.circles.insert(circle.id.clone(), circle))?;
        self.show_circles(online);
        Ok(())
    }

    /// Делает из групп серверы: дальше чат, голос и картинки не знают, что базы нет.
    pub(crate) fn show_circles(self: &Arc<Self>, online: &Arc<Online>) {
        let Some(open) = online.open() else { return };
        let now = open.nodes.now();
        let usual = open.usual.clone();
        let (own, me) = (&online.user, open.me(online));
        let (mut renamed, mut turned) = (Vec::new(), Vec::new());
        let saved = self.change_account(online, |account| {
            for circle in account.circles.values_mut() {
                if circle.introduce(&me) {
                    renamed.push(circle.id.clone());
                }
            }
            account.circles.retain(|_, one| one.closed_at.is_none_or(|at| now - at < REMEMBER));
            let circles = account.circles.values().filter(|circle| circle.closed_at.is_none());
            account.servers = circles.map(|circle| circle.server(own, &usual)).collect();
            let halls: Vec<_> = account
                .circles
                .values()
                .filter_map(|circle| Some((circle.id.clone(), circle.hall()?, circle.epoch)))
                .collect();
            for (id, hall, epoch) in halls {
                account.keep_key(&id, &hall, epoch);
            }
            meet_members(account, own);
            // Видят ли участники адреса друг друга, решает владелец: без сервера иначе нельзя.
            for circle in account.circles.values().filter(|circle| circle.closed_at.is_none()) {
                let open = !circle.lend().is_some_and(|lend| lend.hide);
                let before = account.shown_to.insert(circle.id.clone(), open);
                if before.is_some_and(|before| before != open) {
                    let others = circle.cards().keys().filter(|user| *user != own).cloned();
                    turned.push((others.collect::<Vec<_>>(), open));
                }
            }
            account.settle_halls();
            let servers = account.servers.iter().map(|server| server.id.clone());
            let all: Vec<String> = account.circles.keys().cloned().collect();
            (all, servers.collect::<Vec<String>>())
        });
        let (all, servers) = match saved {
            Ok(known) => known,
            Err(error) => return tracing::warn!("группы: {error:#}"),
        };
        online.here.lock().retain(|id, _| servers.contains(id));
        {
            let mut inside = open.inside.lock();
            inside.rounds.retain(|id, _| all.contains(id));
        }
        servers.iter().for_each(|id| self.show_present(online, open, id));
        renamed.iter().for_each(|id| open.moved(id));
        open.places_moved();
        self.settle_lent(online);
        if !turned.is_empty() {
            // Новость о перемене ещё должна разойтись по прежним соединениям.
            let (core, online) = (self.clone(), online.clone());
            tokio::spawn(async move {
                tokio::time::sleep(LAST_WORDS).await;
                turned.iter().for_each(|(users, open)| core.meet_again(&online, users, *open));
            });
        }
        self.sweep_crests(online);
        self.seek_crests(online);
        online.mailbox.notify_one();
        self.voice.places_changed();
        self.touch();
    }

    /// Показывает, кто в группе на связи.
    fn show_present(&self, online: &Online, open: &Rendezvous, id: &str) {
        let now = open.nodes.now();
        let mut here: Here = {
            let mut inside = open.inside.lock();
            let round = inside.rounds.entry(id.to_owned()).or_default();
            round.present.retain(|_, (_, word)| is_fresh(word, now));
            let places = round.present.iter();
            places
                .filter_map(|(user, (_, word))| Some((user.clone(), word.place.clone()?)))
                .collect()
        };
        here.insert(online.user.clone(), self.voice.whereabouts(OPEN, id));
        if online.here.lock().get(id) != Some(&here) {
            self.adopt_presence(online, id.to_owned(), here);
        }
    }

    // ---------------------------------------------------------------- дверь

    /// Всё, что группам надо делать по часам. Возвращает, когда зайти снова.
    pub(super) fn circle_chores(
        self: &Arc<Self>,
        online: &Arc<Online>,
        open: &Arc<Rendezvous>,
    ) -> Instant {
        let now = Instant::now();
        let mut wake = now + BEAT;
        if open.check().is_err() {
            return wake;
        }
        // Группу распустили, а кто-то об этом ещё не слышал. Устав подписан владельцем, поэтому
        // сказать может любой.
        let closed = self.account(online, |account| {
            let closed = account.circles.values().filter(|circle| circle.closed_at.is_some());
            closed.cloned().collect::<Vec<_>>()
        });
        for circle in closed {
            {
                let mut inside = open.inside.lock();
                let round = inside.rounds.entry(circle.id.clone()).or_default();
                if !round.news {
                    continue;
                }
                let at = round.said.map_or(now, |said| said + GAP);
                if at > now {
                    wake = wake.min(at);
                    continue;
                }
                (round.said, round.news) = (Some(now), false);
            }
            let news = News { charter: circle.news().charter, ..News::default() };
            send(open, knock(&circle, open, &Said::Bye(news)));
        }

        let circles: Vec<String> = online.here.lock().keys().cloned().collect();
        for id in circles {
            let place = self.voice.whereabouts(OPEN, &id);
            let mut beat;
            // Нас ещё никто не услышал — или здесь и правда никого.
            let new = self.circle(online, &id).is_ok_and(|circle| circle.version() == 0);
            let due = {
                let mut inside = open.inside.lock();
                let round = inside.rounds.entry(id.clone()).or_default();
                let alone = new || round.present.is_empty();
                beat = if place.channel.is_some() { TALK_BEAT } else { BEAT };
                if alone {
                    beat = beat.min(FIRST_BEAT * 2_u32.pow(round.knocks));
                }
                let pause = if round.news { GAP } else { beat };
                let at = round.said.map_or(now, |said| said + pause);
                if at <= now {
                    (round.said, round.news) = (Some(now), false);
                    round.knocks = (round.knocks + u32::from(alone)).min(6);
                }
                at
            };
            self.show_present(online, open, &id);
            wake = self.seek_story(online, open, &id).map_or(wake, |at| wake.min(at));
            if due > now {
                wake = wake.min(due);
                continue;
            }
            wake = wake.min(now + beat);
            self.say_at_door(online, open, &id, Some(place));
        }
        wake
    }

    /// Приложение закрывают: пусть группы узнают сразу, а не когда слово устареет.
    pub async fn say_bye(self: &Arc<Self>) {
        let Ok((online, open)) = self.rendezvous() else { return };
        let circles: Vec<String> = online.here.lock().keys().cloned().collect();
        let words = circles.iter().map(|id| {
            let circle = self.circle(&online, id)?;
            let word = circle.say((&online.user, &open.run), open.nodes.now(), None)?;
            knock(&circle, &open, &Said::Word(word))
        });
        let words: Vec<Result<Knock>> = words.collect();
        let all = words.into_iter().map(|knock| tell(&open, knock));
        let _ = tokio::time::timeout(GOODBYE, futures_util::future::join_all(all)).await;
    }

    /// Говорит слово всей группе.
    fn say_at_door(
        &self,
        online: &Arc<Online>,
        open: &Arc<Rendezvous>,
        id: &str,
        place: Option<Whereabouts>,
    ) {
        let said = self.circle(online, id).and_then(|circle| {
            let word = circle.say((&online.user, &open.run), open.nodes.now(), place)?;
            knock(&circle, open, &Said::Word(word))
        });
        send(open, said);
    }

    /// Кто-то сказал слово у двери группы.
    pub(super) fn on_door(
        self: &Arc<Self>,
        online: &Arc<Online>,
        open: &Arc<Rendezvous>,
        (id, epoch): (&str, u32),
        tag: &Tag,
        data: &[u8],
    ) -> Result<()> {
        let circle = self.circle(online, id)?;
        let hall = circle.halls().find(|(known, _)| *known == epoch).context("ключ сменился")?.1;
        match serde_json::from_slice(&hall.open_word(&hex(tag), data)?)? {
            Said::Word(word) => self.on_word(online, open, circle, word, true),
            Said::Bye(news) => {
                self.take_news(online, open, circle, news, "")?;
                Ok(())
            }
        }
    }

    /// `aloud` — слово сказано сейчас, а не пересказано соседом.
    fn on_word(
        self: &Arc<Self>,
        online: &Arc<Online>,
        open: &Arc<Rendezvous>,
        mut circle: Circle,
        signed: Signed,
        aloud: bool,
    ) -> Result<()> {
        let id = circle.id.clone();
        let now = open.nodes.now();
        if signed.text.contains(&open.run) {
            // Узел вернул нам наше же слово.
            return Ok(());
        }
        let (user, word, news) = match circle.hear(&signed, now, &online.user)? {
            Heard::Word { user, word, news } => (user, word, news),
            Heard::Doubt(user) => {
                if aloud {
                    self.invite_member(online, open, &id, user);
                }
                return Ok(());
            }
        };
        if circle.closed_at.is_some() {
            if aloud && word.version != circle.version() {
                open.moved(&id);
            }
            return Ok(());
        }
        let blocked = self.person(online, &user).is_some_and(|person| person.blocked);
        let version = circle.version();
        if news {
            self.keep_circle(online, circle)?;
        }
        tracing::debug!(
            "{}: слово от {}, устав {}, наш {version}",
            online.user,
            user,
            word.version
        );
        let (came, chosen, restarted) = {
            let mut inside = open.inside.lock();
            let round = inside.rounds.entry(id.clone()).or_default();
            let before = round.present.get(&user);
            if before.is_some_and(|(_, known)| known.at >= word.at) || !is_fresh(&word, now) {
                return Ok(());
            }
            let came =
                before.is_none_or(|(_, known)| !is_fresh(known, now) || known.run != word.run);
            let restarted = before.is_some_and(|(_, known)| known.run != word.run);
            if came {
                // Звали мы ещё прошлый запуск: нынешний об этом не знает.
                round.called.remove(&user);
            }
            let present = round.present.keys().chain([&online.user]);
            let chosen = greeters(present, &user, GREETERS).contains(&online.user);
            match word.place {
                Some(_) => drop(round.present.insert(user.clone(), (signed, (*word).clone()))),
                None => drop(round.present.remove(&user)),
            }
            (came && word.place.is_some(), chosen, restarted && word.place.is_some())
        };
        self.show_present(online, open, &id);
        if came {
            // Приглашения, посланные ему до этого, он уже не услышит.
            online.mail.lock().wake(&BTreeSet::from([user.clone()]));
            online.mailbox.notify_one();
        }
        if restarted && aloud && !blocked && online.mail.lock().doubt(&user) {
            // Соединение осталось от прошлого запуска, и сказанное в него пропадёт. Мёртвое скоро
            // закроется, тогда и позовём, а живому вопрос не повредит.
            tokio::spawn(call_anew((Arc::downgrade(self), Arc::downgrade(online), id), user));
            return Ok(());
        }
        // Один из нас знает меньше другого, или человек только что пришёл и не знает, кто здесь.
        let differs = word.version != version;
        if aloud && !blocked && (came && chosen || version == 0 || differs && (came || chosen)) {
            self.invite_member(online, open, &id, user);
        }
        Ok(())
    }

    /// Называет себя и зовёт участника соединиться: внутри соединения расскажем остальное.
    fn invite_member(
        self: &Arc<Self>,
        online: &Arc<Online>,
        open: &Arc<Rendezvous>,
        id: &str,
        user: String,
    ) {
        if online.mail.lock().is_up(&user) {
            return self.meet_member(online, &user);
        }
        let turn = {
            let mut inside = open.inside.lock();
            let round = inside.rounds.entry(id.to_owned()).or_default();
            round.called.retain(|_, at| at.elapsed() < AGAIN);
            if let Some(at) = round.called.get(&user) {
                // Звали только что, но новость могла появиться и после этого.
                if round.later.insert(user.clone()) {
                    let place = (Arc::downgrade(self), Arc::downgrade(online), id.to_owned());
                    tokio::spawn(call_later(place, user, *at + AGAIN));
                }
                return;
            }
            round.called.insert(user.clone(), Instant::now());
            // Наше слово уйдёт не раньше, чем кончится пауза после прошлого.
            round.said.map_or(Duration::ZERO, |said| (said + GAP).duration_since(Instant::now()))
        };
        tracing::debug!("{}: зовём участника {}", online.user, user);
        open.moved(id);
        let (core, online) = (self.clone(), online.clone());
        tokio::spawn(async move {
            tokio::time::sleep(turn + POLITE).await;
            let key = core.person(&online, &user);
            let key = key.and_then(|person| PublicKey::parse(person.devices.get(&user)?).ok());
            if let Some(key) = key
                && let Err(error) = core.call_over(&online, &online.user, (&user, &user), &key)
            {
                tracing::info!("участник группы: {error:#}");
            }
        });
    }

    // ---------------------------------------------------------------- внутри соединения

    /// Соединение с человеком открылось: сверяем, что каждый знает об общих группах.
    pub(crate) fn meet_member(self: &Arc<Self>, online: &Arc<Online>, user: &str) {
        let Some(open) = online.open() else { return };
        self.share_friend_secret(online, user);
        let shared = self.account(online, |account| {
            let shared = account.circles.values().filter(|circle| circle.has(user));
            let marks = shared.map(|circle| (circle.id.clone(), circle.summary(), circle.told));
            marks.collect::<Vec<_>>()
        });
        for (id, mark, whole) in shared {
            say(online, user, &json!({ "t": "circle", "id": id, "mark": mark, "whole": whole }));
            self.tell_present(online, open, &id, user);
            self.seek_story(online, open, &id);
        }
    }

    /// Рассказывает, кто сейчас на связи: слова подписаны, поэтому их можно пересказать.
    fn tell_present(&self, online: &Online, open: &Rendezvous, id: &str, user: &str) {
        let now = open.nodes.now();
        let words: Vec<Signed> = {
            let inside = open.inside.lock();
            let present = inside.rounds.get(id).into_iter().flat_map(|round| &round.present);
            let others = present.filter(|(who, (_, word))| *who != user && is_fresh(word, now));
            others.map(|(_, (signed, _))| signed.clone()).collect()
        };
        for part in words.chunks(PART) {
            say(online, user, &json!({ "t": "circle", "id": id, "words": part }));
        }
    }

    /// Участник рассказал о группе. Кто он, подтвердило само соединение.
    pub(crate) fn on_circle(
        self: &Arc<Self>,
        online: &Arc<Online>,
        user: &str,
        mut body: Value,
    ) -> Result<()> {
        let open = online.open().context("это не база")?;
        let id = body["id"].as_str().context("неполное слово")?.to_owned();
        let Ok(circle) = self.circle(online, &id) else { return Ok(()) };
        if !circle.has(user) {
            return Ok(());
        }
        if body["whole"] == true && body["past"].is_null() {
            if let Some(round) = open.inside.lock().rounds.get_mut(&id) {
                round.partly.remove(user);
            }
            self.seek_story(online, open, &id);
        }
        if let Some(mark) = body["mark"].as_str() {
            if mark != circle.summary() {
                self.tell_news(online, open, &circle, user);
            }
        } else if body["news"].is_object() {
            let news = serde_json::from_value(body["news"].take())?;
            self.take_news(online, open, circle, news, user)?;
        } else if let Some(channel) = body["get"].as_str() {
            let before = body["before"].as_u64();
            if let Err(error) = self.tell_story(online, &circle, user, channel, before) {
                // Пусть спросит у другого, а не ждёт.
                say(online, user, &json!({ "t": "circle", "id": id, "none": true }));
                return Err(error);
            }
        } else if body["none"] == true {
            if let Some(round) = open.inside.lock().rounds.get_mut(&id)
                && round.story.take_if(|story| story.from == user).is_some()
            {
                round.partly.insert(user.to_owned(), Some(Instant::now() + ASK_AGAIN));
            }
            self.seek_story(online, open, &id);
        } else if body["past"].is_array() {
            self.on_story(online, open, &circle, user, body)?;
        } else if body["words"].is_array() {
            let words: Vec<Signed> = serde_json::from_value(body["words"].take())?;
            for word in words.into_iter().take(PART) {
                let circle = self.circle(online, &id)?;
                if let Err(error) = self.on_word(online, open, circle, word, false) {
                    tracing::debug!("пересказанное слово: {error:#}");
                }
            }
        }
        Ok(())
    }

    /// Рассказывает участнику всё, что знаем сами; одно и то же дважды не повторяем.
    fn tell_news(&self, online: &Online, open: &Rendezvous, circle: &Circle, user: &str) {
        let Some(road) = online.mail.lock().road(user) else { return };
        let told = (road, circle.summary());
        {
            let mut inside = open.inside.lock();
            let round = inside.rounds.entry(circle.id.clone()).or_default();
            if round.told.insert(user.to_owned(), told.clone()) == Some(told) {
                return;
            }
        }
        for news in circle.news_parts() {
            say(online, user, &json!({ "t": "circle", "id": circle.id, "news": news }));
        }
    }

    pub(crate) fn take_news(
        self: &Arc<Self>,
        online: &Arc<Online>,
        open: &Arc<Rendezvous>,
        mut circle: Circle,
        news: News,
        from: &str,
    ) -> Result<Changed> {
        if news.cards.len() > MAX_MEMBERS || news.gone.len() > MAX_MEMBERS {
            bail!("слишком много новостей разом");
        }
        let (id, epoch) = (circle.id.clone(), circle.epoch);
        let was_closed = circle.closed_at.is_some();
        let changed = circle.learn(news, &open.me(online), from);
        let name = circle.server(&online.user, &[]).name;
        if changed.expelled {
            self.forget_circle(online, &id)?;
            self.notice(true, format!("Группа «{name}» сменила ключ, и вас в ней больше нет"));
            return Ok(changed);
        }
        if !changed.news {
            return Ok(changed);
        }
        if changed.closed && !was_closed {
            circle.closed_at = Some(open.nodes.now());
            self.notice(false, format!("Группу «{name}» распустили"));
        }
        let renewed = circle.epoch != epoch;
        self.keep_circle(online, circle)?;
        if renewed {
            // С новым ключом нужен и новый пропуск: его увидят в нашем слове.
            open.moved(&id);
        }
        self.spread(online, open, &id, from);
        self.seek_story(online, open, &id);
        Ok(changed)
    }

    // ---------------------------------------------------------------- прежние сообщения

    /// Новичок просит у соседа то, что написали до него, если владелец это разрешил.
    /// Возвращает, когда заглянуть снова.
    fn seek_story(&self, online: &Online, open: &Rendezvous, id: &str) -> Option<Instant> {
        let circle = self.circle(online, id).ok()?;
        let charter = circle.charter().filter(|charter| charter.past)?;
        if circle.told || charter.channels.is_empty() {
            return None;
        }
        let near: Vec<String> = {
            let near = online.mail.lock().near();
            near.into_iter().map(|(user, _)| user).filter(|user| circle.has(user)).collect()
        };
        let now = Instant::now();
        let (user, word) = {
            let mut inside = open.inside.lock();
            let round = inside.rounds.entry(id.to_owned()).or_default();
            if let Some(story) = &round.story {
                let until = story.heard + SILENT;
                if until > now && near.contains(&story.from) {
                    return Some(until);
                }
                round.partly.insert(story.from.clone(), Some(now + ASK_AGAIN));
                round.story = None;
            }
            round.partly.retain(|_, until| until.is_none_or(|until| until > now));
            let Some(user) = near.iter().find(|user| !round.partly.contains_key(*user)) else {
                let waits = near.iter().filter_map(|user| *round.partly.get(user)?);
                return waits.min();
            };
            let story = Story {
                from: user.clone(),
                heard: now,
                channels: charter.channels.into_iter().map(|channel| channel.id).collect(),
                before: None,
                got: Vec::new(),
                count: 0,
                whole: true,
            };
            (user.clone(), round.story.insert(story).word(id))
        };
        say(online, &user, &word);
        // Пусть часы заведут заново: молчащего долго не ждём.
        open.bell.notify_one();
        Some(now + SILENT)
    }

    fn tell_story(
        &self,
        online: &Online,
        circle: &Circle,
        user: &str,
        channel: &str,
        before: Option<u64>,
    ) -> Result<()> {
        let charter = circle.charter().filter(|charter| charter.past);
        let charter = charter.context("прежних сообщений новичкам не отдают")?;
        if !charter.channels.iter().any(|known| known.id == channel) {
            bail!("такого канала нет");
        }
        let (start, past) = self.story(online, channel, before.map(|before| before as usize))?;
        let word = json!({ "t": "circle", "id": circle.id, "past": past, "channel": channel,
            "before": before, "start": start, "whole": circle.told });
        say(online, user, &word);
        Ok(())
    }

    fn on_story(
        &self,
        online: &Online,
        open: &Rendezvous,
        circle: &Circle,
        user: &str,
        mut body: Value,
    ) -> Result<()> {
        let id = &circle.id;
        let past: Vec<Message> = serde_json::from_value(body["past"].take())?;
        let start = body["start"].as_u64().context("часть без места")? as usize;
        let since = circle.since(&online.user).context("нас в группе нет")?;
        let (ready, word) = {
            let mut inside = open.inside.lock();
            let round = inside.rounds.entry(id.clone()).or_default();
            // Принимаем только то, что сами просили, и только по порядку.
            let expected = |story: &&mut Story| {
                story.from == user
                    && body["channel"].as_str() == story.channels.last().map(String::as_str)
                    && body["before"].as_u64() == story.before.map(|before| before as u64)
                    && story.before.is_none_or(|before| start < before)
            };
            let Some(story) = round.story.as_mut().filter(expected) else { return Ok(()) };
            story.heard = Instant::now();
            story.whole &= body["whole"] == true;
            story.got.splice(0..0, past);
            if start > 0 && story.got.len() < STORY {
                story.before = Some(start);
                (None, Some(story.word(id)))
            } else {
                story.before = None;
                let got = std::mem::take(&mut story.got);
                (story.channels.pop().map(|channel| (channel, got)), None)
            }
        };
        if let Some(word) = word {
            say(online, user, &word);
            return Ok(());
        }
        let Some((channel, got)) = ready else { return Ok(()) };
        let fresh = self.adopt_story(online, &channel, since, got)?;
        let (count, whole) = {
            let mut inside = open.inside.lock();
            let round = inside.rounds.entry(id.clone()).or_default();
            let Some(story) = round.story.as_mut() else { return Ok(()) };
            story.count += fresh;
            if !story.channels.is_empty() {
                let word = story.word(id);
                drop(inside);
                say(online, user, &word);
                return Ok(());
            }
            let told = (story.count, story.whole);
            round.story = None;
            if !told.1 {
                round.partly.insert(user.to_owned(), None);
            }
            told
        };
        if whole {
            self.change_account(online, |account| {
                account.circles.get_mut(id).into_iter().for_each(|circle| circle.told = true);
            })?;
            let others = circle.cards().keys().filter(|user| **user != online.user);
            others.for_each(|user| {
                say(online, user, &json!({ "t": "circle", "id": id, "whole": true }));
            });
        } else {
            self.seek_story(online, open, id);
        }
        if count > 0 {
            let name = self.person(online, user).unwrap_or_default().name;
            self.notice(false, format!("Прежние сообщения группы передал участник «{name}»"));
        }
        self.touch();
        Ok(())
    }

    /// Владелец решает, видят ли новички то, что написали до них.
    pub fn share_past(self: &Arc<Self>, id: &str, on: bool) -> Result<()> {
        let (online, _) = self.rendezvous()?;
        self.amend_circle(&online, id, |charter| charter.past = on)
    }

    /// Новость расходится дальше по всем открытым соединениям.
    fn spread(&self, online: &Online, open: &Rendezvous, id: &str, except: &str) {
        let Ok(circle) = self.circle(online, id) else { return };
        let near = online.mail.lock().near();
        for (user, _) in near.iter().filter(|(user, _)| user != except && circle.has(user)) {
            self.tell_news(online, open, &circle, user);
        }
    }

    // ---------------------------------------------------------------- действия

    pub(crate) fn found_circle(self: &Arc<Self>, name: &str) -> Result<String> {
        let (online, open) = self.rendezvous()?;
        self.has_room(&online)?;
        let circle = Circle::found(name, first_channels(), &open.me(&online), open.nodes.now())?;
        let id = circle.id.clone();
        self.enter_with(&online, &open, circle)?;
        Ok(id)
    }

    pub(crate) fn enter_circle(self: &Arc<Self>, invite: &str) -> Result<String> {
        let (online, open) = self.rendezvous()?;
        let invite = CircleInvite::read(invite)?;
        if let Ok(known) = self.circle(&online, &invite.id) {
            if known.closed_at.is_some() {
                bail!("Эту группу распустили");
            }
            if known.epoch >= invite.epoch {
                return Ok(invite.id);
            }
        }
        self.has_room(&online)?;
        let circle = Circle::join(&invite, &open.me(&online), open.nodes.now())?;
        self.enter_with(&online, &open, circle)?;
        Ok(invite.id)
    }

    fn has_room(&self, online: &Online) -> Result<()> {
        if self.account(online, |account| account.circles.len()) >= MAX_CIRCLES {
            bail!("Групп слишком много: выйдите из ненужных");
        }
        Ok(())
    }

    /// Участники видят адреса друг друга, если владелец не дал группе медиасервер, который их
    /// прячет: об этом страница говорит до вступления. Выключатель «ни от кого» остаётся главным.
    fn enter_with(
        self: &Arc<Self>,
        online: &Arc<Online>,
        open: &Rendezvous,
        circle: Circle,
    ) -> Result<()> {
        let id = circle.id.clone();
        self.keep_circle(online, circle)?;
        open.friends_changed();
        open.moved(&id);
        Ok(())
    }

    pub(crate) fn leave_circle(self: &Arc<Self>, id: &str) -> Result<()> {
        let (online, open) = self.rendezvous()?;
        let circle = self.circle(&online, id)?;
        if circle.is_mine() {
            bail!("Владелец не может выйти: он может только удалить группу");
        }
        let news = circle.farewell(&online.user, open.nodes.now())?;
        for (user, _) in online.mail.lock().near().iter().filter(|(user, _)| circle.has(user)) {
            // Замок почты держать нельзя: он нужен и самому слову.
            let word = json!({ "t": "circle", "id": id, "news": news });
            let (online, user) = (online.clone(), user.clone());
            tokio::spawn(async move { say(&online, &user, &word) });
        }
        send(&open, knock(&circle, &open, &Said::Bye(news)));
        self.forget_circle(&online, id)
    }

    fn forget_circle(self: &Arc<Self>, online: &Arc<Online>, id: &str) -> Result<()> {
        self.change_account(online, |account| {
            account.circles.remove(id);
            account.shown_to.remove(id);
        })?;
        self.show_circles(online);
        Ok(())
    }

    /// Владелец меняет устав.
    pub(crate) fn amend_circle(
        self: &Arc<Self>,
        online: &Arc<Online>,
        id: &str,
        edit: impl FnOnce(&mut Charter),
    ) -> Result<()> {
        let open = online.open().context("это не база")?;
        let mut circle = self.circle(online, id)?;
        circle.amend(edit)?;
        self.keep_circle(online, circle)?;
        self.spread(online, open, id, "");
        open.moved(id);
        Ok(())
    }

    pub(crate) async fn lend_out(
        self: &Arc<Self>,
        online: &Arc<Online>,
        id: &str,
        lend: Option<Lend>,
        old: Option<&str>,
    ) -> Result<()> {
        let open = online.open().context("это не база")?;
        let mut circle = self.circle(online, id)?;
        circle.lend_out(lend)?;
        self.last_board(online, &circle, old).await?;
        self.keep_circle(online, circle)?;
        self.spread(online, open, id, "");
        open.moved(id);
        Ok(())
    }

    /// Группа уходит с этого сервера: оставляем на нём весть для тех, кого сейчас нет.
    async fn last_board(
        self: &Arc<Self>,
        online: &Arc<Online>,
        circle: &Circle,
        link: Option<&str>,
    ) -> Result<()> {
        let Some(link) = link else { return Ok(()) };
        self.change_account(online, |account| {
            account.circles.insert(circle.id.clone(), circle.clone())
        })?;
        self.tend_boards(online, link)?;
        tokio::time::sleep(GOODBYE).await;
        Ok(())
    }

    pub(crate) async fn close_circle(self: &Arc<Self>, id: &str) -> Result<()> {
        let (online, open) = self.rendezvous()?;
        let mut circle = self.circle(&online, id)?;
        let old = circle.lend().map(|lend| lend.link.clone());
        circle.close(open.nodes.now())?;
        self.last_board(&online, &circle, old.as_deref()).await?;
        self.keep_circle(&online, circle)?;
        open.moved(id);
        Ok(())
    }

    /// Меняет ключ группы: прежняя ссылка больше не действует, а `out` исключён.
    pub(crate) fn rekey_circle(
        self: &Arc<Self>,
        online: &Arc<Online>,
        id: &str,
        out: Option<&str>,
    ) -> Result<()> {
        let open = online.open().context("это не база")?;
        let mut circle = self.circle(online, id)?;
        circle.rekey(&open.me(online), out)?;
        if let Some(out) = out {
            // Пусть узнает сразу, а не гадает, куда все пропали.
            let news = News { charter: circle.news().charter, ..News::default() };
            say(online, out, &json!({ "t": "circle", "id": id, "news": news }));
        }
        self.keep_circle(online, circle)?;
        self.spread(online, open, id, "");
        open.moved(id);
        Ok(())
    }

    // ---------------------------------------------------------------- дружба

    /// Соседи по группе стали друзьями: им нужен свой секрет, чтобы дружба пережила группу. Просит
    /// его тот, у кого секрета нет.
    pub(crate) fn share_friend_secret(&self, online: &Online, user: &str) {
        let lacks = |person: Person| person.contact && person.secret.is_empty();
        if online.open().is_some() && self.person(online, user).is_some_and(lacks) {
            say(online, user, &json!({ "t": "friend" }));
        }
    }

    pub(crate) fn on_friend_secret(&self, online: &Online, user: &str, body: &Value) -> Result<()> {
        let given = body["secret"].as_str().map(Secret::parse).transpose()?;
        let asked = given.is_none();
        // Придумывает один из двоих, иначе секреты вышли бы разные.
        let first = online.user.as_str() < user;
        let fresh = given.or(Secret::generate().ok().filter(|_| first));
        let word = self.change_account(online, |account| {
            // Другом должен считать и он нас, и мы его.
            let person = account.people.get_mut(user).filter(|person| person.contact)?;
            let news = person.secret.is_empty();
            match fresh {
                Some(fresh) if news => person.secret = fresh.to_text(),
                None if news => return Some((json!({ "t": "friend" }), false)),
                _ => {}
            }
            Some((json!({ "t": "friend", "secret": person.secret }), news))
        })?;
        let Some((word, news)) = word else { return Ok(()) };
        if asked {
            say(online, user, &word);
        }
        if news {
            online.open().into_iter().for_each(|open| open.friends_changed());
        }
        Ok(())
    }
}

/// Записывает участников в людей: ключи нужны почте и звонкам. Кого в группах больше нет, забывает.
fn meet_members(account: &mut Account, own: &str) {
    let Account { circles, people, .. } = account;
    let circles: Vec<&Circle> =
        circles.values().filter(|circle| circle.closed_at.is_none()).collect();
    people.retain(|id, person| {
        let stays = person.contact || person.asks || person.blocked || id == own;
        stays || circles.iter().any(|circle| circle.has(id))
    });
    for (id, card) in circles.iter().flat_map(|circle| circle.cards()).filter(|(id, _)| *id != own)
    {
        let person = people.entry(id.clone()).or_default();
        if person.devices.is_empty() {
            // Имя человека — отпечаток его ключа, поэтому сменить ключ он не может.
            person.devices = BTreeMap::from([(id.clone(), card.key.clone())]);
            person.listed = true;
        }
        if !person.contact {
            (person.name, person.nodes) = (card.name.clone(), card.nodes.clone());
        }
    }
}

/// Человек перезапустил программу, а соединение у нас ещё прежнее.
async fn call_anew(place: (Weak<Core>, Weak<Online>, String), user: String) {
    tokio::time::sleep(SETTLES).await;
    let (Some(core), Some(online)) = (place.0.upgrade(), place.1.upgrade()) else { return };
    let Some(open) = online.open() else { return };
    core.invite_member(&online, open, &place.2, user);
}

async fn call_later(place: (Weak<Core>, Weak<Online>, String), user: String, at: Instant) {
    tokio::time::sleep_until(at).await;
    let (Some(core), Some(online)) = (place.0.upgrade(), place.1.upgrade()) else { return };
    let Some(open) = online.open() else { return };
    let ahead = {
        let mut inside = open.inside.lock();
        let Some(round) = inside.rounds.get_mut(&place.2) else { return };
        round.later.remove(&user);
        round.present.get(&user).map(|(_, word)| word.version)
    };
    // За это время новости могли прийти и другим путём.
    if let (Some(version), Ok(circle)) = (ahead, core.circle(&online, &place.2))
        && version != circle.version()
    {
        core.invite_member(&online, open, &place.2, user);
    }
}

fn say(online: &Online, user: &str, word: &Value) {
    // Не дошло сейчас — сверимся при следующей встрече.
    online.mail.lock().whisper(user, word);
}

/// Что положить у двери: место, запечатанное слово и узлы, которые слушают участники.
type Knock = (Vec<(Tag, Vec<u8>)>, Vec<String>);

fn knock(circle: &Circle, open: &Rendezvous, said: &Said) -> Result<Knock> {
    let mut text = serde_json::to_vec(said)?;
    text.resize(text.len().next_multiple_of(EVEN), b' ');
    let period = open.nodes.now().div_euclid(PERIOD);
    // Кто о новом ключе ещё не слышал, стоит у прежней двери.
    let words = circle.halls().map(|(_, hall)| {
        let place = hall.door(&circle.id).place("door", "", period);
        Ok((place, hall.seal_word(&hex(&place), &text)?))
    });
    let words = words.collect::<Result<_>>()?;
    let mut nodes: Vec<String> =
        circle.cards().values().flat_map(|card| card.nodes.iter().cloned()).collect();
    nodes.sort_unstable();
    nodes.dedup();
    nodes.truncate(super::MAX_NODES);
    Ok((words, nodes))
}

fn send(open: &Arc<Rendezvous>, knock: Result<Knock>) {
    let open = open.clone();
    tokio::spawn(async move { tell(&open, knock).await });
}

async fn tell(open: &Rendezvous, knock: Result<Knock>) {
    let said = async {
        let (words, nodes) = knock?;
        for (place, sealed) in words {
            open.put(&place, &sealed, None, true, &nodes).await?;
        }
        anyhow::Ok(())
    };
    if let Err(error) = said.await {
        tracing::info!("дверь группы: {error:#}");
    }
}
