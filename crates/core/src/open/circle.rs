//! Группа без базы: сервер с каналами, который живёт только на устройствах участников.
//!
//! Что в группе есть, решает её владелец. Он подписывает устав: название, каналы и номер ключа, а
//! имя группы — отпечаток ключа этой подписи, поэтому подменить владельца нельзя. Устав передаёт
//! любой участник любому: чужую подпись он не подделает, а старый устав новый не вытеснит.
//!
//! Вступают без владельца. В ссылке лежит ключ группы, а им выписывают пропуск, как на закрытых
//! серверах баз ([`crate::halls`]). Исключить — значит сменить ключ: новый лежит в уставе,
//! запечатанный для каждого, кто остался.
//!
//! Здесь только правила, без сети и хранилища.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use p2c_crypto::{
    Binding, Hall, Identity, PublicKey, Secret, Signer, decode, digest, encode, is_signed,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{clean_name, friend_nodes, user_id};
use crate::model::{Channel, ChannelKind, Profile, Server, Whereabouts};
use crate::road::MediaServer;

/// Каждый соединяется с каждым, поэтому толпе здесь не место: для неё есть базы.
pub(crate) const MAX_MEMBERS: usize = 100;
const MAX_CHANNELS: usize = 100;
/// Столько ключей сразу помним: прежним открывают слова тех, кто о новом ещё не слышал.
const MAX_HALLS: usize = 4;
/// Насколько могут расходиться часы.
const AHEAD: i64 = 10 * 60 * 1000;

const CHARTER: &str = "p2call/charter/1";
const WORD: &str = "p2call/word/1";
const LEAVE: &str = "p2call/leave/1";
const MEDIA: &str = "media";

/// Участник, каким он себя назвал.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Card {
    pub key: String,
    /// Чем он подписывает свои слова в этой группе.
    pub mark: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<String>,
    /// Когда вступил.
    pub since: i64,
    /// Номер ключа группы, которым выписан пропуск.
    pub epoch: u32,
    pub pass: String,
}

impl Card {
    pub fn user(&self) -> Result<String> {
        Ok(user_id(&PublicKey::parse(&self.key)?))
    }

    /// Прислано чужим человеком: лишнее убираем.
    fn clean(self) -> Self {
        Self { name: clean_name(&self.name), nodes: friend_nodes(self.nodes), ..self }
    }

    fn fits(&self, circle: &str, hall: &Hall) -> bool {
        let Ok(key) = PublicKey::parse(&self.key) else { return false };
        hall.admits(circle, &user_id(&key), &key, &self.pass)
            && decode(&self.mark).is_ok_and(|mark| mark.len() == 32)
    }
}

/// Текст вместе с подписью. Подписан сам текст, а не то, что из него прочитали.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Signed {
    pub text: String,
    pub sign: String,
}

impl Signed {
    fn new(signer: &Signer, purpose: &str, what: &impl Serialize) -> Result<Self> {
        let text = serde_json::to_string(what)?;
        Ok(Self { sign: signer.sign(purpose, &text), text })
    }

    fn read<T: for<'a> Deserialize<'a>>(&self, mark: &str, purpose: &str) -> Result<T> {
        ensure!(is_signed(mark, purpose, &self.text, &self.sign), "подпись не сошлась");
        Ok(serde_json::from_str(&self.text)?)
    }
}

/// Устав группы.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Charter {
    /// Ключ подписи владельца.
    pub key: String,
    pub version: u64,
    pub owner: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<String>,
    pub channels: Vec<Channel>,
    pub epoch: u32,
    /// Кто остался, когда ключ меняли в последний раз.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stayed: Vec<Card>,
    /// Новый ключ, запечатанный для каждого из них.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub gifts: BTreeMap<String, String>,
    /// Группу распустили.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub closed: bool,
    /// Новичкам отдают сообщения, написанные до них.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub past: bool,
    /// Медиасервер группы ([`Lend`]), закрытый её нынешним ключом: устав слышат и исключённые.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<String>,
}

/// Медиасервер, который владелец дал всей группе.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Lend {
    /// Ссылка из P2Call Media.
    pub link: String,
    /// Участники соединяются только через него и не видят адресов друг друга.
    #[serde(default)]
    pub hide: bool,
}

impl Lend {
    pub fn new(link: &str, hide: bool) -> Result<Self> {
        let MediaServer { host, user, password, .. } = MediaServer::parse(link, "", "", false)?;
        ensure!(host.len() + user.len() + password.len() <= 400, "Ссылка слишком длинная");
        ensure!(!link.trim().contains(char::is_whitespace), "Не похоже на адрес медиасервера");
        Ok(Self { link: format!("turn:{user}:{password}@{host}"), hide })
    }

    fn read(data: &[u8]) -> Result<Self> {
        let Self { link, hide } = serde_json::from_slice(data)?;
        Self::new(&link, hide)
    }

    /// Строка для ссылки в группу: сначала — прятать ли адреса.
    fn line(&self) -> String {
        format!("{}{}", if self.hide { '-' } else { '+' }, self.link)
    }

    fn parse(line: &str) -> Result<Self> {
        match (line.strip_prefix('-'), line.strip_prefix('+')) {
            (Some(link), _) => Self::new(link, true),
            (_, Some(link)) => Self::new(link, false),
            _ => bail!("Ссылка создана в более новой версии: обновите приложение"),
        }
    }

    pub fn server(&self) -> Result<MediaServer> {
        MediaServer::parse(&self.link, "", "", false)
    }
}

/// Имя группы, которое нельзя присвоить: отпечаток ключа подписи её владельца.
fn circle_id(mark: &str) -> Result<String> {
    let mark = digest(&decode(mark)?);
    let half: [u8; 16] = std::array::from_fn(|at| mark[at]);
    Ok(uuid::Builder::from_custom_bytes(half).into_uuid().to_string())
}

/// Слово, которое слышит вся группа: кто я и где сижу.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Word {
    pub card: Card,
    pub at: i64,
    /// Какой устав я знаю.
    pub version: u64,
    /// Каждый запуск приложения — новый: вернувшегося надо позвать заново.
    #[serde(default)]
    pub run: String,
    /// Пусто — ухожу.
    pub place: Option<Whereabouts>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Leave {
    circle: String,
    user: String,
    at: i64,
}

/// Чем участники делятся при встрече.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct News {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charter: Option<Signed>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cards: Vec<Card>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub gone: BTreeMap<String, Signed>,
}

/// Что изменилось от новостей.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Changed {
    pub news: bool,
    /// Новый ключ есть, но не для нас.
    pub expelled: bool,
    pub closed: bool,
}

/// Что вышло из услышанного слова.
#[derive(Debug, PartialEq)]
pub(crate) enum Heard {
    /// `news` — узнали ли мы о человеке что-то новое.
    Word { user: String, word: Box<Word>, news: bool },
    /// Подписано не тем ключом, который мы знаем. Он ли это, скажет только прямое соединение.
    Doubt(String),
}

/// Группа, какой её знает это устройство.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Circle {
    pub id: String,
    /// Название из ссылки, пока устав не дошёл.
    title: String,
    charter: Option<Signed>,
    /// Ключ подписи владельца: есть только у него.
    #[serde(skip_serializing_if = "Option::is_none")]
    seal: Option<String>,
    /// Ключ, которым подписаны наши слова.
    voice: String,
    halls: BTreeMap<u32, String>,
    /// Номер нынешнего ключа.
    pub epoch: u32,
    cards: BTreeMap<String, Card>,
    /// Прощальные слова ушедших.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    gone: BTreeMap<String, Signed>,
    /// Когда группу распустили. Какое-то время помним её, чтобы сказать остальным.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<i64>,
    /// Прежние сообщения уже здесь, или их некому было бы отдать.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub told: bool,
    /// Медиасервер группы: из устава, а пока его нет — из ссылки.
    #[serde(skip_serializing_if = "Option::is_none")]
    lend: Option<Lend>,
}

/// Сторона, которая сейчас говорит: мы.
pub(crate) struct Me<'a> {
    pub user: &'a str,
    pub identity: &'a Identity,
    pub name: String,
    pub nodes: Vec<String>,
}

fn gift_binding<'a>(circle: &'a str, owner: &'a str, to: &'a str) -> Binding<'a> {
    Binding { id: circle, place: "circle", from_device: owner, to_device: to }
}

impl Circle {
    /// Новая группа. Владелец в ней первый участник.
    pub fn found(name: &str, channels: Vec<Channel>, me: &Me, at: i64) -> Result<Self> {
        let (seal, voice, hall) = (Signer::generate()?, Signer::generate()?, Hall::generate()?);
        let key = seal.mark();
        let mut circle = Self {
            id: circle_id(&key)?,
            title: name.to_owned(),
            seal: Some(seal.to_text()),
            voice: voice.to_text(),
            halls: BTreeMap::from([(1, hall.to_text())]),
            epoch: 1,
            ..Self::default()
        };
        let charter = Charter {
            key,
            version: 1,
            owner: me.user.to_owned(),
            name: name.to_owned(),
            face: None,
            channels,
            epoch: 1,
            stayed: Vec::new(),
            gifts: BTreeMap::new(),
            closed: false,
            past: false,
            media: None,
        };
        circle.told = true;
        circle.charter = Some(Signed::new(&seal, CHARTER, &charter)?);
        circle.enter(me, at)?;
        Ok(circle)
    }

    /// Группа из ссылки: устав принесёт первый же участник, которого встретим.
    pub fn join(invite: &CircleInvite, me: &Me, at: i64) -> Result<Self> {
        let mut circle = Self {
            id: invite.id.clone(),
            title: clean_name(&invite.name),
            voice: Signer::generate()?.to_text(),
            halls: BTreeMap::from([(invite.epoch, invite.hall.to_text())]),
            epoch: invite.epoch,
            lend: invite.lend.clone(),
            ..Self::default()
        };
        circle.enter(me, at)?;
        Ok(circle)
    }

    /// Выписывает себе пропуск нынешним ключом.
    fn enter(&mut self, me: &Me, at: i64) -> Result<()> {
        let hall = self.hall().context("нет ключа группы")?;
        let since = self.cards.get(me.user).map_or(at, |card| card.since);
        let key = &me.identity.public;
        let card = Card {
            key: key.to_text(),
            mark: Signer::parse(&self.voice)?.mark(),
            name: me.name.clone(),
            nodes: me.nodes.clone(),
            since,
            epoch: self.epoch,
            pass: hall.pass(&self.id, me.user, key),
        };
        self.cards.insert(me.user.to_owned(), card);
        Ok(())
    }

    /// Имя или узлы у нас сменились.
    pub fn introduce(&mut self, me: &Me) -> bool {
        let Some(card) = self.cards.get_mut(me.user) else { return false };
        let changed = card.name != me.name || card.nodes != me.nodes;
        (card.name, card.nodes) = (me.name.clone(), me.nodes.clone());
        changed
    }

    pub fn hall(&self) -> Option<Hall> {
        self.hall_of(self.epoch)
    }

    fn hall_of(&self, epoch: u32) -> Option<Hall> {
        Hall::parse(self.halls.get(&epoch)?).ok()
    }

    pub fn halls(&self) -> impl Iterator<Item = (u32, Hall)> + '_ {
        self.halls.iter().filter_map(|(epoch, key)| Some((*epoch, Hall::parse(key).ok()?)))
    }

    /// Своё хранилище уже запечатано, а подпись проверили, когда устав пришёл.
    pub fn charter(&self) -> Option<Charter> {
        serde_json::from_str(&self.charter.as_ref()?.text).ok()
    }

    pub fn version(&self) -> u64 {
        self.charter().map_or(0, |charter| charter.version)
    }

    pub fn tells_past(&self) -> bool {
        self.charter().is_some_and(|charter| charter.past)
    }

    pub fn is_mine(&self) -> bool {
        self.seal.is_some()
    }

    /// Когда человек вступил.
    pub fn since(&self, user: &str) -> Option<i64> {
        self.cards.get(user).map(|card| card.since)
    }

    pub fn has(&self, user: &str) -> bool {
        self.cards.contains_key(user)
    }

    pub fn cards(&self) -> &BTreeMap<String, Card> {
        &self.cards
    }

    /// Секрет, по которому двое участников находят друг друга. Кто о новом ключе ещё не слышал,
    /// того зовём прежним.
    pub fn pair(&self, own: &str, other: &str) -> Option<Secret> {
        let epoch = self.cards.get(other)?.epoch.min(self.epoch);
        let hall = self.hall_of(epoch).or_else(|| self.hall())?;
        Some(hall.pair(&self.id, own, other))
    }

    /// Секреты пар под всеми ключами, какие ещё помним; последний — нынешний. `only` — лишь с ним.
    pub fn pairs(&self, own: &str, only: Option<&str>) -> Vec<(String, Secret)> {
        let others = self
            .cards
            .keys()
            .filter(|user| user.as_str() != own && only.is_none_or(|only| only == user.as_str()));
        let others: Vec<&String> = others.collect();
        let halls = self.halls();
        halls
            .flat_map(|(_, hall)| {
                let pair = |user: &&String| ((*user).clone(), hall.pair(&self.id, own, user));
                others.iter().map(pair).collect::<Vec<_>>()
            })
            .collect()
    }

    // ---------------------------------------------------------------- владелец

    /// Меняет устав и подписывает его заново.
    pub fn amend(&mut self, edit: impl FnOnce(&mut Charter)) -> Result<()> {
        let seal = self.seal.as_ref().context("Это может только владелец группы")?;
        let mut charter = self.charter().context("нет устава")?;
        edit(&mut charter);
        ensure!(charter.channels.len() <= MAX_CHANNELS, "Каналов слишком много");
        charter.version += 1;
        self.title = charter.name.clone();
        self.charter = Some(Signed::new(&Signer::parse(seal)?, CHARTER, &charter)?);
        Ok(())
    }

    /// Медиасервер группы.
    pub fn lend(&self) -> Option<&Lend> {
        self.lend.as_ref()
    }

    /// Даёт группе медиасервер или забирает его.
    pub fn lend_out(&mut self, lend: Option<Lend>) -> Result<()> {
        ensure!(self.is_mine(), "Это может только владелец группы");
        let media = self.seal_lend(lend.as_ref())?;
        self.lend = lend;
        self.amend(|charter| charter.media = media)
    }

    fn seal_lend(&self, lend: Option<&Lend>) -> Result<Option<String>> {
        let hall = self.hall().context("нет ключа группы")?;
        let seal = |lend| anyhow::Ok(encode(&hall.seal_word(MEDIA, &serde_json::to_vec(lend)?)?));
        lend.map(seal).transpose()
    }

    /// Распускает группу. Устав остаётся коротким: его услышат прямо у двери.
    pub fn close(&mut self, at: i64) -> Result<()> {
        self.amend(|charter| {
            charter.closed = true;
            charter.media = None;
            (charter.channels, charter.stayed) = Default::default();
            charter.gifts.clear();
        })?;
        self.closed_at = Some(at);
        Ok(())
    }

    /// Меняет ключ: прежние ссылки больше не действуют, а `out` остаётся за дверью.
    pub fn rekey(&mut self, me: &Me, out: Option<&str>) -> Result<()> {
        ensure!(self.is_mine(), "Это может только владелец группы");
        ensure!(out != Some(me.user), "Себя исключить нельзя");
        let (hall, epoch) = (Hall::generate()?, self.epoch + 1);
        let mut gifts = BTreeMap::new();
        for (user, card) in self.cards.iter().filter(|(user, _)| Some(user.as_str()) != out) {
            if user != me.user {
                let binding = gift_binding(&self.id, me.user, user);
                let sealed =
                    me.identity.seal(&PublicKey::parse(&card.key)?, binding, hall.as_bytes())?;
                gifts.insert(user.clone(), sealed);
            }
        }
        if let Some(out) = out {
            self.cards.remove(out);
        }
        self.halls.insert(epoch, hall.to_text());
        self.epoch = epoch;
        self.enter(me, 0)?;
        let stayed = self.cards.values().cloned().collect();
        let media = self.seal_lend(self.lend.as_ref())?;
        self.amend(|charter| {
            (charter.epoch, charter.stayed, charter.gifts) = (epoch, stayed, gifts);
            charter.media = media;
        })?;
        self.forget_halls();
        Ok(())
    }

    /// Прежние ключи нужны, пока есть те, кто о новом не слышал.
    fn forget_halls(&mut self) {
        let oldest = self.cards.values().map(|card| card.epoch).min().unwrap_or(self.epoch);
        self.halls.retain(|epoch, _| *epoch >= oldest);
        while self.halls.len() > MAX_HALLS {
            self.halls.pop_first();
        }
    }

    // ---------------------------------------------------------------- новости

    /// Короткая метка того, что мы знаем: у кого она такая же, тому рассказывать нечего.
    pub fn summary(&self) -> String {
        let mut all = self.charter.as_ref().map(|one| one.sign.clone()).unwrap_or_default();
        for (user, card) in &self.cards {
            let Card { epoch, name, mark, .. } = card;
            all += &format!("|{user}/{epoch}/{mark}/{name}/{}", card.nodes.join(" "));
        }
        for (user, word) in &self.gone {
            all += &format!("|{user}-{}", word.sign);
        }
        digest(all.as_bytes())[..12].iter().map(|byte| format!("{byte:02x}")).collect()
    }

    pub fn news(&self) -> News {
        let cards = self.cards.values().cloned().collect();
        News { charter: self.charter.clone(), cards, gone: self.gone.clone() }
    }

    /// То же частями, которые пройдут одним словом.
    pub fn news_parts(&self) -> Vec<News> {
        const PART: usize = 40;
        let News { charter, cards, gone } = self.news();
        let mut parts = vec![News { charter, ..News::default() }];
        parts.extend(
            cards.chunks(PART).map(|part| News { cards: part.to_vec(), ..News::default() }),
        );
        let gone: Vec<(String, Signed)> = gone.into_iter().collect();
        parts.extend(
            gone.chunks(PART)
                .map(|part| News { gone: part.iter().cloned().collect(), ..News::default() }),
        );
        parts
    }

    /// Принимает новости от участника. Чему верить, решают подписи и пропуска, а не он. О себе он
    /// вправе сказать всё: кто он, подтвердило само соединение.
    pub fn learn(&mut self, news: News, me: &Me, from: &str) -> Changed {
        let before = self.summary();
        let mut changed = Changed::default();
        if let Some(charter) = news.charter {
            match self.adopt(charter, me) {
                Ok(expelled) => changed.expelled = expelled,
                Err(error) => tracing::info!("устав группы: {error:#}"),
            }
        }
        for (user, word) in news.gone {
            self.let_go(&user, word, me.user);
        }
        for card in news.cards {
            if card.user().is_ok_and(|user| user == from) {
                self.renew(from, &card);
            }
            self.meet(card, me.user);
        }
        changed.closed = self.charter().is_some_and(|charter| charter.closed);
        changed.news = before != self.summary();
        changed
    }

    /// `true` — ключ сменили, а нам его не оставили.
    fn adopt(&mut self, signed: Signed, me: &Me) -> Result<bool> {
        let raw: Charter = serde_json::from_str(&signed.text)?;
        let charter: Charter = signed.read(&raw.key, CHARTER)?;
        ensure!(circle_id(&charter.key)? == self.id, "это устав другой группы");
        if charter.version <= self.version() {
            return Ok(false);
        }
        if let Some(before) = self.charter() {
            ensure!(before.owner == charter.owner, "владелец у группы один навсегда");
        }
        ensure!(charter.channels.len() <= MAX_CHANNELS, "каналов слишком много");
        ensure!(charter.stayed.len() <= MAX_MEMBERS, "участников слишком много");
        // О роспуске узнают и те, до кого не дошёл последний ключ.
        if charter.epoch > self.epoch && !charter.closed {
            let Some(gift) = charter.gifts.get(me.user) else { return Ok(true) };
            let owner =
                charter.stayed.iter().find(|c| c.user().is_ok_and(|id| id == charter.owner));
            let owner = PublicKey::parse(&owner.context("в уставе нет владельца")?.key)?;
            let binding = gift_binding(&self.id, &charter.owner, me.user);
            let hall = Hall::from_bytes(&me.identity.open(&owner, binding, gift)?)?;
            self.halls.insert(charter.epoch, hall.to_text());
            self.epoch = charter.epoch;
        }
        if charter.epoch == self.epoch && !charter.stayed.is_empty() {
            // Остались те, кого назвал владелец, и те, кто вступил уже с новым ключом.
            let hall = self.hall().context("нет ключа группы")?;
            let id = self.id.clone();
            let stayed: BTreeMap<String, Card> = charter
                .stayed
                .iter()
                .filter_map(|card| Some((card.user().ok()?, card.clone().clean())))
                .collect();
            self.cards.retain(|user, card| {
                stayed.contains_key(user) || card.epoch == charter.epoch && card.fits(&id, &hall)
            });
            for (user, card) in stayed {
                // Кто вышел сам, того устав обратно не впишет.
                if !self.gone.contains_key(&user) {
                    self.cards.entry(user).or_insert(card);
                }
            }
            self.enter(me, 0)?;
            self.forget_halls();
        }
        // Ссылка могла быть новее этого устава, и тогда его ключа у нас нет.
        if let Some(hall) = self.hall_of(charter.epoch) {
            let open = |media: &String| Lend::read(&hall.open_word(MEDIA, &decode(media)?)?);
            self.lend = charter.media.as_ref().map(open).transpose()?;
        }
        self.title = charter.name.clone();
        self.charter = Some(signed);
        Ok(false)
    }

    /// Участник назвался. `true` — о нём узнали что-то новое.
    fn meet(&mut self, card: Card, own: &str) -> bool {
        let Ok(user) = card.user() else { return false };
        if user == own || card.epoch != self.epoch {
            return false;
        }
        let Some(hall) = self.hall() else { return false };
        if !card.fits(&self.id, &hall) {
            return false;
        }
        let card = card.clean();
        if let Some(known) = self.cards.get_mut(&user) {
            // Имя и ключ подписи меняет только он сам ([`Self::hear`]), а новый пропуск проверен.
            let news = known.epoch < card.epoch;
            if news {
                (known.epoch, known.pass) = (card.epoch, card.pass);
                self.forget_halls();
            }
            return news;
        }
        if let Some(left) = self.left_at(&user).filter(|left| card.since <= *left) {
            tracing::debug!("участник вышел в {left}, а карточка старше");
            return false;
        }
        if self.cards.len() >= MAX_MEMBERS {
            return false;
        }
        self.gone.remove(&user);
        self.cards.insert(user, card);
        true
    }

    /// Участник вернулся из копии или переустановил приложение: ключ подписи у него другой.
    fn renew(&mut self, user: &str, card: &Card) {
        let fits = self.hall_of(card.epoch).is_some_and(|hall| card.fits(&self.id, &hall));
        if let Some(known) =
            self.cards.get_mut(user).filter(|known| fits && known.mark != card.mark)
        {
            let card = card.clone().clean();
            (known.mark, known.name, known.nodes) = (card.mark, card.name, card.nodes);
        }
    }

    fn left_at(&self, user: &str) -> Option<i64> {
        let leave: Leave = serde_json::from_str(&self.gone.get(user)?.text).ok()?;
        Some(leave.at)
    }

    fn let_go(&mut self, user: &str, word: Signed, own: &str) {
        let Some(card) = self.cards.get(user).filter(|_| user != own) else { return };
        let leave = word.read::<Leave>(&card.mark, LEAVE);
        let owner = self.charter().is_some_and(|charter| charter.owner == user);
        if leave.is_ok_and(|leave| {
            leave.user == user && leave.circle == self.id && leave.at >= card.since
        }) && !owner
        {
            self.cards.remove(user);
            self.gone.insert(user.to_owned(), word);
        }
    }

    // ---------------------------------------------------------------- слова

    /// Наше слово для всей группы.
    pub fn say(
        &self,
        (own, run): (&str, &str),
        at: i64,
        place: Option<Whereabouts>,
    ) -> Result<Signed> {
        let card = self.cards.get(own).context("нас в группе нет")?.clone();
        let word = Word { card, at, version: self.version(), run: run.to_owned(), place };
        Signed::new(&Signer::parse(&self.voice)?, WORD, &word)
    }

    /// Прощание: после него нас не впишет обратно и тот, кто его не слышал.
    pub fn farewell(&self, own: &str, at: i64) -> Result<News> {
        let leave = Leave { circle: self.id.clone(), user: own.to_owned(), at };
        let word = Signed::new(&Signer::parse(&self.voice)?, LEAVE, &leave)?;
        Ok(News { gone: BTreeMap::from([(own.to_owned(), word)]), ..News::default() })
    }

    /// Проверяет чужое слово: оно свежее, от участника и подписано им самим.
    pub fn hear(&mut self, signed: &Signed, now: i64, own: &str) -> Result<Heard> {
        let raw: Word = serde_json::from_str(&signed.text)?;
        let user = raw.card.user()?;
        ensure!(user != own, "это наше слово");
        ensure!((now - raw.at).abs() <= AHEAD, "слово старое или часы сбиты");
        // Подпись проверяем до всего: новичка по его карточке, знакомого — по той, что уже есть.
        let word: Word = signed.read(&raw.card.mark, WORD)?;
        if self.cards.get(&user).is_some_and(|known| known.mark != word.card.mark) {
            return Ok(Heard::Doubt(user));
        }
        let mut news = self.meet(word.card.clone(), own);
        let card = word.card.clone().clean();
        let known = self.cards.get_mut(&user).context("слово не от участника")?;
        if (&known.name, &known.nodes) != (&card.name, &card.nodes) {
            (known.name, known.nodes) = (card.name, card.nodes);
            news = true;
        }
        Ok(Heard::Word { user, word: Box::new(word), news })
    }

    /// Каким его покажет интерфейс.
    pub fn server(&self, own: &str, usual: &[String]) -> Server {
        let charter = self.charter();
        let members = self.cards.iter().map(|(id, card)| Profile {
            id: id.clone(),
            name: card.name.clone(),
            ..Profile::default()
        });
        let passes = self.cards.iter().filter(|(_, card)| card.epoch == self.epoch);
        let owner = match &charter {
            Some(charter) => charter.owner.clone(),
            None if self.is_mine() => own.to_owned(),
            None => String::new(),
        };
        Server {
            id: self.id.clone(),
            name: self.title.clone(),
            owner,
            invite: self.invite(own, usual).unwrap_or_default(),
            face: charter.as_ref().and_then(|charter| charter.face.clone()),
            room: None,
            epoch: self.epoch,
            passes: passes.map(|(id, card)| (id.clone(), card.pass.clone())).collect(),
            channels: charter.map(|charter| charter.channels).unwrap_or_default(),
            members: members.collect(),
        }
    }

    /// Ссылка, по которой вступают. В ней ключ группы, поэтому давать её можно только своим.
    fn invite(&self, own: &str, usual: &[String]) -> Option<String> {
        let nodes = self.cards.get(own).map(|card| card.nodes.clone()).unwrap_or_default();
        let nodes = if nodes == usual { Vec::new() } else { nodes };
        let invite = CircleInvite {
            id: self.id.clone(),
            epoch: self.epoch,
            hall: self.hall()?,
            name: self.title.clone(),
            lend: self.lend.clone(),
            nodes,
        };
        invite.write().ok()
    }
}

/// Содержимое ссылки.
pub(crate) struct CircleInvite {
    pub id: String,
    pub epoch: u32,
    pub hall: Hall,
    pub name: String,
    /// Без него новичок показал бы свой адрес раньше, чем узнал бы, что здесь его прячут.
    pub lend: Option<Lend>,
    pub nodes: Vec<String>,
}

const SCHEME: &str = "p2call:";
/// Первая — у ссылки для знакомства ([`super::link`]).
const VERSION: u8 = 2;
const CHECK: usize = 4;

impl CircleInvite {
    fn write(&self) -> Result<String> {
        let lend = self.lend.as_ref().map(Lend::line).unwrap_or_default();
        let nodes = self.nodes.iter().map(String::as_str);
        let words: Vec<&str> = [self.name.as_str(), &lend].into_iter().chain(nodes).collect();
        let words = words.join("\n");
        let id = Uuid::parse_str(&self.id)?;
        let epoch = self.epoch.to_be_bytes();
        let mut bytes =
            [&[VERSION], &id.as_bytes()[..], &epoch, self.hall.as_bytes(), words.as_bytes()]
                .concat();
        let check = digest(&bytes);
        bytes.extend_from_slice(&check[..CHECK]);
        Ok(format!("{SCHEME}{}", URL_SAFE_NO_PAD.encode(bytes)))
    }

    /// Похоже ли это на ссылку в группу.
    pub fn is_one(text: &str) -> bool {
        // Первый байт видно уже по двум буквам, даже если дальше ссылка испорчена.
        let start = text.split_once(SCHEME).map(|(_, rest)| rest.trim_start().as_bytes());
        matches!(start, Some([b'A', b'g'..=b'v', ..]))
    }

    pub fn read(text: &str) -> Result<Self> {
        const BROKEN: &str = "Ссылка повреждена: скопируйте её целиком";
        let (_, rest) = text.split_once(SCHEME).context("Это не ссылка в группу P2Call")?;
        let code: String = rest.chars().filter(|letter| !letter.is_whitespace()).collect();
        let bytes = URL_SAFE_NO_PAD.decode(code).ok().filter(|bytes| bytes.len() <= 2000);
        let bytes = bytes.context(BROKEN)?;
        let (data, check) = bytes.split_last_chunk::<CHECK>().context(BROKEN)?;
        if digest(data)[..CHECK] != *check {
            bail!(BROKEN);
        }
        let (version, rest) = data.split_first().context(BROKEN)?;
        if *version != VERSION {
            bail!("Ссылка создана в более новой версии: обновите приложение");
        }
        let (id, rest) = rest.split_first_chunk::<16>().context(BROKEN)?;
        let (epoch, rest) = rest.split_first_chunk::<4>().context(BROKEN)?;
        let (hall, words) = rest.split_first_chunk::<32>().context(BROKEN)?;
        let mut words = std::str::from_utf8(words).context(BROKEN)?.split('\n');
        Ok(Self {
            id: Uuid::from_bytes(*id).to_string(),
            epoch: u32::from_be_bytes(*epoch),
            hall: Hall::from_bytes(hall)?,
            name: words.next().unwrap_or_default().to_owned(),
            lend: words.next().filter(|line| !line.is_empty()).map(Lend::parse).transpose()?,
            nodes: friend_nodes(words.map(str::to_owned).collect()),
        })
    }
}

/// Кому из присутствующих встречать вернувшегося: всем сразу незачем. Выбор у всех одинаковый.
pub(crate) fn greeters<'a>(
    present: impl IntoIterator<Item = &'a String>,
    guest: &str,
    many: usize,
) -> BTreeSet<&'a String> {
    let mut ranked: Vec<_> = present
        .into_iter()
        .filter(|user| *user != guest)
        .map(|user| (digest(format!("{user}/{guest}").as_bytes()), user))
        .collect();
    ranked.sort();
    ranked.into_iter().take(many).map(|(_, user)| user).collect()
}

pub(crate) fn first_channels() -> Vec<Channel> {
    let channel =
        |name: &str, kind| Channel { id: Uuid::new_v4().to_string(), name: name.to_owned(), kind };
    vec![channel("общий", ChannelKind::Text), channel("Голосовой", ChannelKind::Voice)]
}

#[cfg(test)]
mod tests {
    use super::*;

    struct One {
        user: String,
        identity: Identity,
        name: &'static str,
    }

    impl One {
        fn new(name: &'static str) -> Self {
            let identity = Identity::generate().unwrap();
            Self { user: user_id(&identity.public), identity, name }
        }

        fn me(&self) -> Me<'_> {
            Me {
                user: &self.user,
                identity: &self.identity,
                name: self.name.to_owned(),
                nodes: Vec::new(),
            }
        }
    }

    /// Первый рассказывает второму всё, что знает.
    fn tell(from: (&Circle, &One), to: (&mut Circle, &One)) -> Changed {
        to.0.learn(from.0.news(), &to.1.me(), &from.1.user)
    }

    fn enter(home: &Circle, host: &One, guest: &One, at: i64) -> Circle {
        let invite = CircleInvite::read(&home.invite(&host.user, &[]).unwrap()).unwrap();
        Circle::join(&invite, &guest.me(), at).unwrap()
    }

    #[test]
    fn people_enter_without_the_owner_and_everyone_learns_everything() {
        let [anna, boris, vera] = ["Анна", "Борис", "Вера"].map(One::new);
        let mut a = Circle::found("Дом", first_channels(), &anna.me(), 1).unwrap();
        let mut b = enter(&a, &anna, &boris, 2);
        assert_eq!((b.version(), b.server("", &[]).name.as_str()), (0, "Дом"));
        assert!(tell((&b, &boris), (&mut a, &anna)).news);
        assert!(tell((&a, &anna), (&mut b, &boris)).news);
        assert_eq!(a.summary(), b.summary());
        // Вера пришла по ссылке Бориса, владельца в сети нет.
        let mut v = enter(&b, &boris, &vera, 3);
        tell((&v, &vera), (&mut b, &boris));
        tell((&b, &boris), (&mut v, &vera));
        assert_eq!((v.cards().len(), v.server("", &[]).channels.len()), (3, 2));
        assert!(v.pair(&vera.user, &anna.user) == b.pair(&anna.user, &vera.user));
        assert!(!v.is_mine() && v.server("", &[]).owner == anna.user);
        a.amend(|charter| charter.name = "Дача".into()).unwrap();
        tell((&b, &boris), (&mut a, &anna));
        assert_eq!(a.server("", &[]).name, "Дача", "старый устав новый не вытесняет");
        tell((&a, &anna), (&mut v, &vera));
        assert_eq!(v.server("", &[]).name, "Дача");
        assert!(v.amend(|charter| charter.name = "Моё".into()).is_err());
    }

    #[test]
    fn a_media_server_is_known_to_members_only() {
        let [anna, boris, vera] = ["Анна", "Борис", "Вера"].map(One::new);
        let mut a = Circle::found("Дом", first_channels(), &anna.me(), 1).unwrap();
        let (mut b, mut v) = (enter(&a, &anna, &boris, 2), enter(&a, &anna, &vera, 2));
        for (circle, one) in [(&mut b, &boris), (&mut v, &vera)] {
            tell((circle, one), (&mut a, &anna));
            tell((&a, &anna), (circle, one));
        }
        let first = Lend::new("turn:ann:s-e_c@media.example", true).unwrap();
        assert!(b.lend_out(Some(first.clone())).is_err());
        a.lend_out(Some(first.clone())).unwrap();
        tell((&a, &anna), (&mut b, &boris));
        tell((&a, &anna), (&mut v, &vera));
        assert_eq!((b.lend(), v.lend()), (Some(&first), Some(&first)));
        assert!(!a.news().charter.unwrap().text.contains("s-e_c"));
        // Новичок узнаёт о сервере ещё до встречи с кем-либо.
        assert_eq!(enter(&b, &boris, &One::new("Глеб"), 3).lend(), Some(&first));

        // Веру исключили, а ссылку сменили: новая ей не видна.
        a.rekey(&anna.me(), Some(&vera.user)).unwrap();
        assert_eq!(a.lend(), Some(&first), "со сменой ключа сервер остаётся");
        let second = Lend::new("turn:ann:new@media.example:99", false).unwrap();
        a.lend_out(Some(second.clone())).unwrap();
        tell((&a, &anna), (&mut b, &boris));
        assert_eq!(b.lend(), Some(&second));
        assert!(tell((&a, &anna), (&mut v, &vera)).expelled);
        assert_eq!(v.lend(), Some(&first));
        a.lend_out(None).unwrap();
        tell((&a, &anna), (&mut b, &boris));
        assert_eq!(b.lend(), None);
        assert!(Lend::new("turn:ann:a b@media.example\n", true).is_err());
    }

    #[test]
    fn nobody_but_the_owner_can_change_the_charter() {
        let [anna, eve] = ["Анна", "Ева"].map(One::new);
        let a = Circle::found("Дом", first_channels(), &anna.me(), 1).unwrap();
        let mut e = enter(&a, &anna, &eve, 2);
        tell((&a, &anna), (&mut e, &eve));
        let truth = a.charter.clone().unwrap();
        let mut other = truth.clone();
        other.text = other.text.replace("Дом", "Лом");
        let own = Circle::found("Дом", first_channels(), &eve.me(), 1).unwrap();
        let mut stolen = own.charter().unwrap();
        stolen.version = 9;
        let seal = Signer::parse(own.seal.as_ref().unwrap()).unwrap();
        let foreign = Signed::new(&seal, CHARTER, &stolen).unwrap();
        // Свою подпись под чужим ключом владельца.
        stolen.key = a.charter().unwrap().key;
        let forged = Signed::new(&seal, CHARTER, &stolen).unwrap();
        for bad in [other, foreign, forged, Signed::default()] {
            let news = News { charter: Some(bad), ..News::default() };
            assert!(!e.learn(news, &eve.me(), &anna.user).news);
            assert_eq!(e.charter, Some(truth.clone()));
        }
    }

    #[test]
    fn the_expelled_stay_outside_and_the_rest_get_the_new_key() {
        let [anna, boris, eve] = ["Анна", "Борис", "Ева"].map(One::new);
        let mut a = Circle::found("Дом", first_channels(), &anna.me(), 1).unwrap();
        let (mut b, mut e) = (enter(&a, &anna, &boris, 2), enter(&a, &anna, &eve, 2));
        let old_link = a.invite(&anna.user, &[]).unwrap();
        for (circle, who) in [(&b, &boris), (&e, &eve)] {
            tell((circle, who), (&mut a, &anna));
        }
        for (circle, who) in [(&mut b, &boris), (&mut e, &eve)] {
            tell((&a, &anna), (circle, who));
        }
        assert!(b.rekey(&boris.me(), Some(&eve.user)).is_err());
        assert!(a.rekey(&anna.me(), Some(&anna.user)).is_err());
        a.rekey(&anna.me(), Some(&eve.user)).unwrap();
        // Борис ещё не слышал о новом ключе, и зовут его прежним.
        assert!(a.pair(&anna.user, &boris.user) == b.pair(&anna.user, &boris.user));
        // Ева сама приносит устав и видит, что её исключили, а Борис узнаёт ключ.
        assert!(tell((&a, &anna), (&mut e, &eve)).expelled);
        assert_eq!(e.epoch, 1);
        assert!(tell((&a, &anna), (&mut b, &boris)).news);
        assert_eq!((b.epoch, b.has(&eve.user), b.cards().len()), (2, false, 2));
        assert!(!tell((&e, &eve), (&mut b, &boris)).news);
        let late = Circle::join(&CircleInvite::read(&old_link).unwrap(), &eve.me(), 9).unwrap();
        assert!(!tell((&late, &eve), (&mut b, &boris)).news, "старая ссылка не действует");
        assert!(tell((&b, &boris), (&mut a, &anna)).news);
        assert_eq!((a.halls.len(), a.summary()), (1, b.summary()), "прежний ключ больше не нужен");
        assert!(a.pair(&anna.user, &boris.user) == b.pair(&anna.user, &boris.user));
        // По новой ссылке вернуться можно.
        let back = enter(&b, &boris, &eve, 10);
        assert!(tell((&back, &eve), (&mut a, &anna)).news && a.has(&eve.user));
    }

    #[test]
    fn those_who_left_are_not_written_back() {
        let [anna, boris, vera] = ["Анна", "Борис", "Вера"].map(One::new);
        let mut a = Circle::found("Дом", first_channels(), &anna.me(), 1).unwrap();
        let mut b = enter(&a, &anna, &boris, 2);
        tell((&b, &boris), (&mut a, &anna));
        let mut v = enter(&a, &anna, &vera, 2);
        tell((&a, &anna), (&mut v, &vera));
        let bye = b.farewell(&boris.user, 5).unwrap();
        // Чужое прощание не сочинить.
        let fake = Leave { circle: a.id.clone(), user: boris.user.clone(), at: 9 };
        let fake = Signed::new(&Signer::parse(&v.voice).unwrap(), LEAVE, &fake).unwrap();
        let fake = News { gone: [(boris.user.clone(), fake)].into(), ..News::default() };
        assert!(!a.learn(fake, &anna.me(), &vera.user).news && a.has(&boris.user));
        a.learn(bye, &anna.me(), &boris.user);
        assert!(!a.has(&boris.user));
        tell((&v, &vera), (&mut a, &anna));
        assert!(!a.has(&boris.user), "Вера о прощании ещё не знает");
        tell((&a, &anna), (&mut v, &vera));
        assert!(!v.has(&boris.user));
        b = enter(&a, &anna, &boris, 6);
        tell((&b, &boris), (&mut a, &anna));
        assert!(a.has(&boris.user), "вернуться по ссылке можно");
    }

    #[test]
    fn words_are_fresh_and_signed_by_their_author() {
        let [anna, boris, eve] = ["Анна", "Борис", "Ева"].map(One::new);
        let mut a = Circle::found("Дом", first_channels(), &anna.me(), 1).unwrap();
        let b = enter(&a, &anna, &boris, 2);
        let place = Some(Whereabouts { channel: Some("c".into()), live: false });
        let word = b.say((&boris.user, "1"), 1000, place.clone()).unwrap();
        let Heard::Word { user, word: heard, news } = a.hear(&word, 1000, &anna.user).unwrap()
        else {
            panic!("слово верное")
        };
        assert!(user == boris.user && heard.place == place && news && a.has(&boris.user));
        assert!(a.hear(&word, 1000 + AHEAD + 1, &anna.user).is_err(), "старое слово");
        assert!(a.hear(&word, 1000, &boris.user).is_err(), "своё слово");
        // Ева знает ключ группы, но говорить за Бориса ей нечем.
        let e = enter(&a, &anna, &eve, 2);
        let mut lie: Word = serde_json::from_str(&word.text).unwrap();
        lie.place = None;
        let voice = Signer::parse(&e.voice).unwrap();
        assert!(a.hear(&Signed::new(&voice, WORD, &lie).unwrap(), 1000, &anna.user).is_err());
        lie.card.mark = voice.mark();
        let lie = Signed::new(&voice, WORD, &lie).unwrap();
        assert_eq!(a.hear(&lie, 1000, &anna.user).unwrap(), Heard::Doubt(boris.user.clone()));
        // Чужой без ключа группы.
        let other = Circle::found("Дом", first_channels(), &eve.me(), 1).unwrap();
        assert!(
            a.hear(&other.say((&eve.user, "1"), 1000, None).unwrap(), 1000, &anna.user).is_err()
        );
        // Борис вернулся из копии: ключ подписи другой, но соединение подтверждает, что это он.
        let again = enter(&a, &anna, &boris, 3);
        let word = again.say((&boris.user, "2"), 1000, None).unwrap();
        assert_eq!(a.hear(&word, 1000, &anna.user).unwrap(), Heard::Doubt(boris.user.clone()));
        a.learn(again.news(), &anna.me(), &eve.user);
        assert_eq!(a.hear(&word, 1000, &anna.user).unwrap(), Heard::Doubt(boris.user.clone()));
        a.learn(again.news(), &anna.me(), &boris.user);
        assert!(matches!(a.hear(&word, 1000, &anna.user).unwrap(), Heard::Word { .. }));
    }

    #[test]
    fn links_survive_messengers_and_break_loudly() {
        let anna = One::new("Анна");
        let circle = Circle::found("Дом у моря", first_channels(), &anna.me(), 1).unwrap();
        let text = circle.invite(&anna.user, &[]).unwrap();
        let (start, end) = text.split_at(40);
        let read = CircleInvite::read(&format!("Держи: {start}\n {end}\n")).unwrap();
        assert_eq!((read.id, read.epoch, read.name.as_str()), (circle.id.clone(), 1, "Дом у моря"));
        assert_eq!(read.hall.to_text(), circle.hall().unwrap().to_text());
        assert!(CircleInvite::is_one(&text) && !CircleInvite::is_one("p2call:AQAA"));
        for bad in ["", "p2call:", "p2call:AAAA", &text[..text.len() - 1]] {
            assert!(CircleInvite::read(bad).is_err(), "{bad}");
        }
        let hall = circle.hall().unwrap().to_text();
        crate::spoil::spoil(&text.as_bytes()[SCHEME.len()..], 3000, |bad| {
            // Проходит только то же самое, например, с лишним пробелом.
            let read = CircleInvite::read(&format!("{SCHEME}{}", String::from_utf8_lossy(bad)));
            assert!(read.is_err() || read.is_ok_and(|read| read.hall.to_text() == hall));
        });
    }

    #[test]
    fn a_few_greet_a_guest_and_all_agree_who() {
        let people: Vec<String> = (0..9).map(|n| format!("u{n}")).collect();
        let few = greeters(&people, "u3", 3);
        assert!(few.len() == 3 && !few.contains(&"u3".to_owned()));
        let mut mixed = people.clone();
        mixed.reverse();
        assert_eq!(few, greeters(&mixed, "u3", 3));
    }
}
