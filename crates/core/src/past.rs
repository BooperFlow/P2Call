//! Перенос переписки на другое своё устройство.
//!
//! Новое устройство просит, на старом человек соглашается, и дальше новое само забирает разговор за
//! разговором внутри соединения, которое подтверждают ключи обоих. Сервер об этом не узнаёт. Старое
//! устройство ничего не помнит о том, что уже отдало, поэтому после обрыва всё идёт с того же места.
//!
//! Второй путь — файл под паролем: [`crate::open`] кладёт в него ещё и ключ с друзьями.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;
use uuid::Uuid;

use crate::core::{Core, Online, now};
use crate::history::{Body, Message};
use crate::model::*;

/// Столько переписки помещается в одно слово внутри соединения: остальное место — запас на кавычки.
const PORTION: usize = 40 << 10;
const AT_ONCE: usize = 200;
/// Как часто повторять просьбу и сколько ждать, пока ответят.
const REPEAT: Duration = Duration::from_secs(4);
const PATIENCE: Duration = Duration::from_secs(600);
/// Отказали — столько об этом устройстве не спрашиваем.
const REFUSED: Duration = Duration::from_secs(600);
/// Разговоров бывает много, но не столько.
const MAX_CHATS: usize = 20_000;

/// Разговор вместе с тем, что о нём стоит знать.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Talk {
    chat: String,
    last: i64,
    timer: u32,
    timer_at: i64,
    #[serde(default)]
    messages: Vec<Message>,
}

/// Вся переписка одного аккаунта: так она лежит в файле.
#[derive(Serialize, Deserialize)]
pub(crate) struct Book {
    pub base: String,
    pub user: String,
    /// Как база зовётся у человека.
    pub title: String,
    talks: Vec<Talk>,
    /// Фото, сколько поместилось.
    photos: BTreeMap<Uuid, String>,
}

#[derive(Default)]
pub(crate) struct Past {
    /// Своё устройство ждёт, что ему ответят.
    asks: Option<(String, Instant)>,
    refused: HashMap<String, Instant>,
    /// Кому разрешили и какие разговоры ему перечислили.
    gives: HashMap<String, Vec<String>>,
    takes: Option<Taking>,
}

/// Переписка идёт сюда.
struct Taking {
    since: Instant,
    heard: Instant,
    /// Кто отдаёт; пусто — ещё никто не согласился.
    from: Option<String>,
    total: usize,
    chat: usize,
    /// Дальше просим то, что было перед этим сообщением.
    before: Option<usize>,
    /// Разговор приходит с конца.
    got: Vec<Message>,
    count: usize,
}

impl Taking {
    fn word(&self) -> Value {
        match self.from {
            None => json!({ "t": "past", "o": "ask" }),
            Some(_) => json!({ "t": "past", "o": "get", "chat": self.chat, "before": self.before }),
        }
    }
}

fn is_told(message: &Message) -> bool {
    matches!(message.body, Body::Text { .. } | Body::File { .. })
}

fn is_chat(chat: &str) -> bool {
    let id = chat.strip_prefix("dm:").or_else(|| chat.strip_prefix("ch:"));
    id.is_some_and(|id| Uuid::parse_str(id).is_ok())
}

impl Core {
    pub(crate) fn past_view(&self, online: &Online) -> PastView {
        let past = online.past.lock();
        let asks = past.asks.as_ref().filter(|(_, when)| when.elapsed() < PATIENCE);
        PastView {
            asks: asks.map(|(device, _)| device.clone()),
            takes: past.takes.as_ref().map(|taking| Progress {
                started: taking.from.is_some(),
                done: taking.chat,
                total: taking.total,
            }),
        }
    }

    // ---------------------------------------------------------------- новое устройство

    /// Просит переписку у остальных своих устройств. Ответить должен человек, поэтому ждём долго.
    pub fn take_history(self: &Arc<Self>, base: &str) -> Result<()> {
        let online = self.online(base)?;
        if self.own_others(&online).is_empty() {
            bail!("Других подтверждённых устройств у этого аккаунта нет");
        }
        let now = Instant::now();
        let taking = Taking {
            since: now,
            heard: now,
            from: None,
            total: 0,
            chat: 0,
            before: None,
            got: Vec::new(),
            count: 0,
        };
        let since = taking.since;
        online.past.lock().takes = Some(taking);
        self.touch();
        let (weak, session) = (Arc::downgrade(self), Arc::downgrade(&online));
        drop(online);
        tokio::spawn(async move {
            loop {
                {
                    let (Some(core), Some(online)) = (weak.upgrade(), session.upgrade()) else {
                        return;
                    };
                    if !core.keep_taking(&online, since) {
                        return;
                    }
                }
                tokio::time::sleep(REPEAT).await;
            }
        });
        Ok(())
    }

    pub fn stop_history(&self, base: &str) -> Result<()> {
        self.online(base)?.past.lock().takes = None;
        self.touch();
        Ok(())
    }

    /// Напоминает о себе, если давно молчат. `false` — ждать больше нечего.
    fn keep_taking(self: &Arc<Self>, online: &Arc<Online>, since: Instant) -> bool {
        let (word, from) = {
            let mut past = online.past.lock();
            let Some(taking) = past.takes.as_ref().filter(|taking| taking.since == since) else {
                return false;
            };
            if taking.heard.elapsed() > PATIENCE {
                past.takes = None;
                drop(past);
                self.notice(true, "Другое устройство не ответило. Откройте P2Call на обоих");
                self.touch();
                return false;
            }
            if taking.from.is_some() && taking.heard.elapsed() < REPEAT {
                return true;
            }
            (taking.word(), taking.from.clone())
        };
        let Some(own) = online.device() else { return true };
        for (device, key) in self.own_others(online) {
            if from.as_ref().is_some_and(|from| *from != device)
                || online.mail.lock().whisper(&device, &word)
            {
                continue;
            }
            let place = (online.user.as_str(), device.as_str());
            if let Err(error) = self.call_over(online, &own, place, &key) {
                tracing::info!("переписка: {error:#}");
            }
        }
        true
    }

    /// Старое устройство согласилось и сказало, сколько у него разговоров.
    fn on_offer(&self, online: &Online, device: &str, total: usize) {
        let mut past = online.past.lock();
        let Some(taking) = past.takes.as_mut().filter(|taking| taking.from.is_none()) else {
            return;
        };
        (taking.from, taking.total) = (Some(device.to_owned()), total.min(MAX_CHATS));
        taking.heard = Instant::now();
        let (word, over) = (taking.word(), total == 0);
        drop(past);
        if over {
            return self.taken(online);
        }
        online.mail.lock().whisper(device, &word);
        self.touch();
    }

    fn on_part(&self, online: &Online, device: &str, body: &Value) -> Result<()> {
        let (chat, before) = (body["chat"].as_u64(), body["before"].as_u64());
        let start = body["start"].as_u64().context("часть без места")? as usize;
        let mut talk: Talk = serde_json::from_value(body["talk"].clone())?;
        let mut past = online.past.lock();
        let Some(taking) = past.takes.as_mut() else { return Ok(()) };
        let expected = taking.from.as_deref() == Some(device)
            && chat == Some(taking.chat as u64)
            && before == taking.before.map(|at| at as u64);
        // Ответ на просьбу, которую мы успели повторить.
        if !expected {
            return Ok(());
        }
        taking.heard = Instant::now();
        let stuck = start > 0 && (taking.before.is_some_and(|at| start >= at));
        anyhow::ensure!(!stuck, "переписка не движется");
        talk.messages.append(&mut taking.got);
        if start > 0 {
            (taking.got, taking.before) = (talk.messages, Some(start));
        } else {
            (taking.chat, taking.before) = (taking.chat + 1, None);
            drop(past);
            let count = self.adopt_talk(online, talk)?;
            past = online.past.lock();
            let Some(taking) = past.takes.as_mut() else { return Ok(()) };
            taking.count += count;
            if taking.chat >= taking.total {
                drop(past);
                self.taken(online);
                return Ok(());
            }
        }
        let word = past.takes.as_ref().map(Taking::word);
        drop(past);
        if let Some(word) = word {
            online.mail.lock().whisper(device, &word);
        }
        if start == 0 {
            self.touch();
        }
        Ok(())
    }

    fn taken(&self, online: &Online) {
        let taking = online.past.lock().takes.take();
        if let Some(taking) = taking {
            if let Some(from) = &taking.from {
                online.mail.lock().whisper(from, &json!({ "t": "past", "o": "done" }));
            }
            self.notice(false, format!("Переписка перенесена. Новых сообщений: {}", taking.count));
        }
        // О знакомых, которых здесь ещё не видели, расскажет сервер.
        online.contacts.notify_one();
        self.touch();
    }

    /// Вливает разговор в здешний. Возвращает, сколько сообщений добавилось.
    fn adopt_talk(&self, online: &Online, talk: Talk) -> Result<usize> {
        let Talk { chat, last, timer, timer_at, messages } = talk;
        if !is_chat(&chat) || chat.strip_prefix("dm:") == Some(online.user.as_str()) {
            return Ok(0);
        }
        let now = now();
        let live = |message: &Message| message.until.is_none_or(|until| until > now);
        let messages: Vec<Message> = messages.into_iter().filter(live).collect();
        let file = self.chat_file(online, &chat)?;
        let fresh = self.vault()?.history.lock().merge(&file, messages)?;
        for message in &fresh {
            self.offered(online, &chat, message)?;
        }
        let until = fresh.iter().filter_map(|message| message.until).min();
        self.change_account(online, |account| {
            let known = account.chats.entry(chat.clone()).or_default();
            known.last = known.last.max(last.min(now));
            known.until = known.until.into_iter().chain(until).min();
            if timer_at > known.timer_at {
                (known.timer, known.timer_at) = (timer, timer_at.min(now));
            }
        })?;
        if until.is_some() {
            self.clock.notify_one();
        }
        if !fresh.is_empty() {
            self.emit(Event::Refilled { base: online.base.clone(), chat });
        }
        Ok(fresh.len())
    }

    // ---------------------------------------------------------------- новичок в группе без базы

    /// Часть канала для того, кто вступил позже: только написанное людьми.
    pub(crate) fn story(
        &self,
        online: &Online,
        channel: &str,
        before: Option<usize>,
    ) -> Result<(usize, Vec<Message>)> {
        let (start, mut talk) =
            self.talk(online, &format!("ch:{channel}"), before, AT_ONCE, PORTION)?;
        talk.messages.retain(is_told);
        Ok((start, talk.messages))
    }

    /// `since` — когда вступили сами: позже этого всё приходит от самих авторов.
    pub(crate) fn adopt_story(
        &self,
        online: &Online,
        channel: &str,
        since: i64,
        mut messages: Vec<Message>,
    ) -> Result<usize> {
        // Своих слов до вступления быть не может, а чужие придумать участник, увы, способен.
        messages.retain(|one| is_told(one) && one.from != online.user && one.at < since);
        messages.iter_mut().for_each(|one| one.late = false);
        let last = messages.iter().map(|one| one.at).max().unwrap_or(0);
        self.adopt_talk(
            online,
            Talk { chat: format!("ch:{channel}"), last, messages, ..Talk::default() },
        )
    }

    // ---------------------------------------------------------------- старое устройство

    /// Ответ человека тому своему устройству, которое просит переписку.
    pub fn give_history(&self, base: &str, device: &str, yes: bool) -> Result<()> {
        let online = self.online(base)?;
        let asked = {
            let mut past = online.past.lock();
            past.asks.take_if(|(asks, _)| asks == device).is_some()
        };
        self.touch();
        if !asked {
            bail!("Это устройство уже ничего не просит");
        }
        if !yes {
            online.past.lock().refused.insert(device.to_owned(), Instant::now());
            online.mail.lock().whisper(device, &json!({ "t": "past", "o": "no" }));
            return Ok(());
        }
        let chats = self.talks(&online);
        let word = json!({ "t": "past", "o": "offer", "total": chats.len() });
        online.past.lock().gives.insert(device.to_owned(), chats);
        // Не дошло — устройство спросит ещё раз и получит тот же ответ.
        online.mail.lock().whisper(device, &word);
        Ok(())
    }

    /// Для проверок: будто после отказа прошло время.
    #[doc(hidden)]
    pub fn forget_refusals(&self, base: &str) -> Result<()> {
        self.online(base)?.past.lock().refused.clear();
        Ok(())
    }

    /// Разговоры, в которых что-то есть.
    fn talks(&self, online: &Online) -> Vec<String> {
        self.account(online, |account| {
            let chats =
                account.chats.iter().filter(|(id, chat)| !chat.file.is_empty() && is_chat(id));
            chats.map(|(id, _)| id.clone()).take(MAX_CHATS).collect()
        })
    }

    fn asked_for_past(&self, online: &Online, device: &str) {
        let mut past = online.past.lock();
        if let Some(chats) = past.gives.get(device) {
            let word = json!({ "t": "past", "o": "offer", "total": chats.len() });
            drop(past);
            online.mail.lock().whisper(device, &word);
            return;
        }
        past.refused.retain(|_, when| when.elapsed() < REFUSED);
        if past.refused.contains_key(device) {
            return;
        }
        let news = past.asks.as_ref().is_none_or(|(known, _)| known != device);
        past.asks = Some((device.to_owned(), Instant::now()));
        drop(past);
        if news {
            self.emit(Event::Alert(Alert {
                base: online.base.clone(),
                chat: String::new(),
                title: "Другое ваше устройство просит переписку".to_owned(),
                text: "Откройте P2Call и решите, отдавать ли её".to_owned(),
                quote: false,
            }));
            self.touch();
        }
    }

    fn on_get(&self, online: &Online, device: &str, body: &Value) -> Result<()> {
        let number = body["chat"].as_u64().context("просьба без разговора")? as usize;
        let before = body["before"].as_u64().map(|before| before as usize);
        let chat = online.past.lock().gives.get(device).and_then(|all| all.get(number).cloned());
        // Разрешения нет: приложение перезапускали, и человека спросят снова.
        let Some(chat) = chat else {
            online.mail.lock().whisper(device, &json!({ "t": "past", "o": "again" }));
            return Ok(());
        };
        let (start, talk) = self.talk(online, &chat, before, AT_ONCE, PORTION)?;
        let word = json!({ "t": "past", "o": "part", "chat": number, "before": before,
            "start": start, "talk": talk });
        online.mail.lock().whisper(device, &word);
        Ok(())
    }

    /// Часть разговора, которая кончается перед `before` и занимает не больше `room`.
    fn talk(
        &self,
        online: &Online,
        chat: &str,
        before: Option<usize>,
        count: usize,
        room: usize,
    ) -> Result<(usize, Talk)> {
        let known = self.account(online, |account| account.chats.get(chat).cloned());
        let known = known.unwrap_or_default();
        let mut talk = Talk {
            chat: chat.to_owned(),
            last: known.last,
            timer: known.timer,
            timer_at: known.timer_at,
            messages: Vec::new(),
        };
        // Разговор успели стереть.
        if known.file.is_empty() {
            return Ok((0, talk));
        }
        let page = self.vault()?.history.lock().page(&known.file, before, count)?;
        let mut size = 0;
        let mut messages = page.messages;
        let fits = |message: &Message| {
            size += serde_json::to_vec(message).map_or(0, |text| text.len() + 1);
            size <= room
        };
        let taken = messages.iter().rev().map(fits).take_while(|fits| *fits).count();
        let dropped = messages.len() - taken.max(1).min(messages.len());
        talk.messages = messages.split_off(dropped);
        Ok((page.start + dropped, talk))
    }

    /// Слово о переносе. Годится только изнутри соединения со своим подтверждённым устройством.
    pub(crate) fn on_past(&self, online: &Online, device: &str, body: &Value) -> Result<()> {
        match body["o"].as_str().unwrap_or_default() {
            "ask" => self.asked_for_past(online, device),
            "offer" => self.on_offer(online, device, body["total"].as_u64().unwrap_or(0) as usize),
            "get" => return self.on_get(online, device, body),
            "part" => return self.on_part(online, device, body),
            "no" => {
                let stopped = online.past.lock().takes.take_if(|taking| taking.from.is_none());
                if stopped.is_some() {
                    self.notice(true, "На другом устройстве отказались отдавать переписку");
                    self.touch();
                }
            }
            "again" => {
                let mut past = online.past.lock();
                let same = |taking: &&mut Taking| taking.from.as_deref() == Some(device);
                if let Some(taking) = past.takes.as_mut().filter(same) {
                    // Список разговоров мог стать другим, поэтому сначала. Повторов не будет.
                    (taking.from, taking.chat, taking.before) = (None, 0, None);
                    taking.got.clear();
                }
            }
            "done" => {
                online.past.lock().gives.remove(device);
            }
            _ => {}
        }
        Ok(())
    }

    // ---------------------------------------------------------------- файл

    /// Переписка всех аккаунтов, в которые вошли. На фото остаётся `room` байт: сначала новые.
    pub(crate) fn books(&self, mut room: usize) -> Result<Vec<Book>> {
        let mut books = Vec::new();
        for online in self.everywhere() {
            let mut talks = Vec::new();
            for chat in self.talks(&online) {
                talks.push(self.talk(&online, &chat, None, usize::MAX, usize::MAX)?.1);
            }
            let mut photos: Vec<(i64, Uuid)> = Vec::new();
            for message in talks.iter().flat_map(|talk| &talk.messages) {
                if matches!(&message.body, Body::File { file, .. } if file.photo.is_some()) {
                    photos.push((message.at, message.id));
                }
            }
            photos.sort_unstable_by_key(|photo| std::cmp::Reverse(*photo));
            let mut kept = BTreeMap::new();
            for (_, id) in photos {
                let Ok(data) = self.photo(&online.base, id) else { continue };
                if data.len() > room {
                    break;
                }
                room -= data.len();
                kept.insert(id, STANDARD.encode(data));
            }
            let (base, user) = (online.base.clone(), online.user.clone());
            let title = self.vault()?.store.read(|saved| saved.base(&base)?.title.clone());
            let title = title.unwrap_or_else(|| base.clone());
            books.push(Book { base, user, title, talks, photos: kept });
        }
        Ok(books)
    }

    /// Возвращает, сколько сообщений добавилось. `None` — в этот аккаунт здесь ещё не вошли.
    pub(crate) fn adopt_book(&self, book: Book) -> Result<Option<usize>> {
        let Ok(online) = self.online(&book.base) else { return Ok(None) };
        if online.user != book.user {
            return Ok(None);
        }
        let mut count = 0;
        for talk in book.talks.into_iter().take(MAX_CHATS) {
            count += self.adopt_talk(&online, talk)?;
        }
        for (id, data) in book.photos {
            let wanted = self.account(&online, |account| {
                account.files.get(&id).is_some_and(|held| held.photo && !held.whole)
            });
            if wanted && let Ok(data) = STANDARD.decode(data) {
                self.adopt_photo(&online, id, &data)?;
            }
        }
        online.contacts.notify_one();
        self.touch();
        Ok(Some(count))
    }
}
