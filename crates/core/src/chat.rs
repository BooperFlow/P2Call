//! Знакомые, их ключи и переписка.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use p2c_crypto::{Binding, PublicKey, safety_code};
use serde_json::{Value, json};
use tokio::time::Instant;
use uuid::Uuid;

use crate::core::{Core, Online, channel, dm, now};
use crate::history::{Body, Message, Page};
use crate::model::*;
use crate::store::{Account, Chat, Person, Trust};

/// Сколько верить тому, что сервер сказал о ключах: новое устройство должно получать письма.
pub(crate) const FRESH: Duration = Duration::from_secs(20);
const PAGE: usize = 60;

/// Кому адресован разговор.
enum Place {
    Person(String),
    Channel { server: String, id: String },
}

impl Core {
    fn place(&self, online: &Online, chat: &str) -> Result<Place> {
        if let Some(user) = chat.strip_prefix("dm:") {
            return Ok(Place::Person(user.to_owned()));
        }
        let id = chat.strip_prefix("ch:").context("неизвестный разговор")?;
        let server = self.account(online, |account| {
            let mut servers = account.servers.iter();
            let known = servers.find(|s| s.channels.iter().any(|c| c.id == id));
            known.map(|server| server.id.clone())
        });
        let server = server.context("Этого канала больше нет")?;
        Ok(Place::Channel { server, id: id.to_owned() })
    }

    // ---------------------------------------------------------------- знакомства

    /// О ключах этого человека сервер спрашивали только что.
    pub(crate) fn is_fresh(&self, online: &Online, user: &str) -> bool {
        online.met.lock().get(user).is_some_and(|at| at.elapsed() < FRESH)
    }

    /// Спрашивает у сервера имена и ключи. `force` — даже если спрашивали только что.
    pub(crate) async fn learn(&self, online: &Online, users: &[String], force: bool) -> Result<()> {
        // Без аккаунта ключ узнают один раз, при знакомстве, и сменить его никто не может.
        let Ok(client) = online.client() else { return Ok(()) };
        let stale = users.iter().filter(|user| force || !self.is_fresh(online, user));
        let stale: Vec<&String> = stale.collect();
        for part in stale.chunks(200) {
            let cards: Vec<Card> = client.call("people", json!({ "p_users": part })).await?;
            let mut changed = Vec::new();
            self.change_account(online, |account| {
                for card in cards {
                    let devices: BTreeMap<_, _> = card
                        .devices
                        .into_iter()
                        .filter(|device| PublicKey::parse(&device.key).is_ok())
                        .map(|device| (device.id, device.key))
                        .collect();
                    let Profile { id, username, name } = card.profile;
                    online.met.lock().insert(id.clone(), Instant::now());
                    let person = account.people.entry(id.clone()).or_default();
                    (person.username, person.name) = (username, name);
                    if person.meet(devices) && person.contact {
                        changed.push(id);
                    }
                }
            })?;
            for user in changed {
                let id = Uuid::new_v4();
                let note = Message { id, from: user.clone(), at: now(), body: Body::NewDevice };
                self.record(online, &dm(&user), note, false)?;
            }
        }
        Ok(())
    }

    /// Остальные свои устройства и их ключи.
    pub(crate) fn own_others(&self, online: &Online) -> Vec<(String, PublicKey)> {
        let own = online.device();
        let person = self.person(online, &online.user).unwrap_or_default();
        let others = person.devices.into_iter().filter(|(device, _)| Some(device) != own.as_ref());
        others.filter_map(|(id, key)| Some((id, PublicKey::parse(&key).ok()?))).collect()
    }

    pub(crate) fn person(&self, online: &Online, user: &str) -> Option<Person> {
        self.account(online, |account| account.people.get(user).cloned())
    }

    pub(crate) fn profile(&self, online: &Online, user: &str) -> Profile {
        self.account(online, |account| {
            if let Some(me) = account.me.as_ref().filter(|me| me.id == user) {
                return me.clone();
            }
            let person = account.people.get(user).cloned().unwrap_or_default();
            Profile { id: user.to_owned(), username: person.username, name: person.name }
        })
    }

    /// Ключ устройства. Незнакомое — ещё не повод для тревоги: сначала переспросим сервер.
    pub(crate) async fn key(&self, online: &Online, user: &str, device: &str) -> Option<PublicKey> {
        for force in [false, true] {
            let known = self.person(online, user);
            if let Some(key) = known.as_ref().and_then(|person| person.devices.get(device)) {
                return PublicKey::parse(key).ok();
            }
            if !force && let Err(error) = self.learn(online, &[user.to_owned()], true).await {
                tracing::info!("ключи: {}", p2c_net::explain(&error));
                return None;
            }
        }
        None
    }

    pub async fn add_contact(self: &Arc<Self>, base: &str, login: &str) -> Result<String> {
        let online = self.online(base)?;
        let login = login.trim().trim_start_matches('@').to_lowercase();
        let found: Option<Profile> =
            online.client()?.call("find_user", json!({ "p_login": login })).await?;
        let found = found.context("Такого логина нет")?;
        if found.id == online.user {
            bail!("Это вы");
        }
        self.open_chat(base, &found.id).await?;
        Ok(found.id)
    }

    /// Заводит личную переписку с человеком, например, с сервера.
    pub async fn open_chat(self: &Arc<Self>, base: &str, user: &str) -> Result<()> {
        let online = self.online(base)?;
        if user == online.user {
            bail!("Это вы");
        }
        self.learn(&online, &[user.to_owned()], false).await?;
        self.change_account(&online, |account| {
            account.set_contact(user, true);
            let chat = account.chats.entry(dm(user)).or_default();
            chat.last = chat.last.max(now());
        })?;
        online.contacts.notify_one();
        self.greet(&online, Some(user));
        Ok(())
    }

    /// Убирает человека из списка вместе с перепиской на этом устройстве.
    pub fn remove_contact(&self, base: &str, user: &str) -> Result<()> {
        let online = self.online(base)?;
        self.forget_history(base, &dm(user))?;
        self.change_account(&online, |account| {
            if online.open().is_some() {
                // Вместе с человеком исчезает и место встречи: дозвониться он больше не сможет.
                account.people.remove(user);
            } else if account.people.contains_key(user) {
                account.set_contact(user, false);
            }
            // Недоставленное тоже больше не нужно.
            account.outbox.retain(|parcel| parcel.chat() != dm(user));
        })?;
        if let Some(open) = online.open() {
            online.mail.lock().hang_up(Some(user));
            open.friends_changed();
        }
        online.contacts.notify_one();
        Ok(())
    }

    /// Сверяет знакомых с сервером: на новом устройстве они должны быть те же. Переписку сервер
    /// не хранит, поэтому она остаётся там, где была.
    pub(crate) async fn sync_contacts(&self, online: &Online) -> Result<()> {
        let pending = self.change_account(online, |account| {
            if !std::mem::replace(&mut account.contacts_synced, true) {
                let known = account.people.iter().filter(|(_, person)| person.contact);
                let known: Vec<_> = known.map(|(id, _)| (id.clone(), true)).collect();
                account.contacts_pending.extend(known);
            }
            account.contacts_pending.clone()
        })?;
        for (user, on) in pending {
            let arguments = json!({ "p_user": user, "p_on": on });
            online.client()?.call::<()>("set_contact", arguments).await?;
            self.change_account(online, |account| {
                // Пока сервер отвечал, человек мог и передумать.
                if account.contacts_pending.get(&user) == Some(&on) {
                    account.contacts_pending.remove(&user);
                }
            })?;
        }
        let known: Vec<Contact> = online.client()?.call("my_contacts", json!({})).await?;
        self.change_account(online, |account| account.adopt_contacts(known))
    }

    pub async fn set_blocked(&self, base: &str, user: &str, blocked: bool) -> Result<()> {
        let online = self.online(base)?;
        if let Ok(client) = online.client() {
            let arguments = json!({ "p_user": user, "p_blocked": blocked });
            client.call::<()>("set_blocked", arguments).await?;
        }
        self.change_account(&online, |account| {
            account.people.entry(user.to_owned()).or_default().blocked = blocked;
        })?;
        if blocked {
            online.mail.lock().hang_up(Some(user));
        } else {
            online.mailbox.notify_one();
        }
        Ok(())
    }

    /// Код безопасности: если он одинаковый у обоих, ключи никто не подменил.
    pub async fn safety(&self, base: &str, user: &str) -> Result<Safety> {
        let online = self.online(base)?;
        let people = [user.to_owned(), online.user.clone()];
        self.learn(&online, &people, true).await?;
        let (person, mut own) = self.account(&online, |account| {
            let own = account.people.get(&online.user).map(Person::keys).unwrap_or_default();
            (account.people.get(user).cloned().unwrap_or_default(), own)
        });
        // Свой ключ берём у себя: сервер мог бы о нём и соврать.
        if !own.contains(&online.identity.public) {
            own.push(online.identity.public.clone());
        }
        let code = safety_code((&online.user, &own), (user, &person.keys()));
        Ok(Safety { code, devices: person.devices.len(), trust: person.trust })
    }

    /// `verified` — код сверили; иначе — просто согласились на новые ключи.
    pub fn trust(&self, base: &str, user: &str, verified: bool) -> Result<()> {
        let online = self.online(base)?;
        self.change_account(&online, |account| {
            let person = account.people.entry(user.to_owned()).or_default();
            person.trust = if verified { Trust::Verified } else { Trust::Unchecked };
        })?;
        if let Some(open) = online.open() {
            open.friends_changed();
        }
        online.mailbox.notify_one();
        Ok(())
    }

    /// Ключи, которым можно писать и звонить. После сверки новому устройству молча не доверяем.
    pub(crate) fn trusted(
        &self,
        online: &Online,
        user: &str,
    ) -> Result<BTreeMap<String, PublicKey>> {
        let person = self.person(online, user).unwrap_or_default();
        if person.trust == Trust::Changed {
            bail!(
                "У собеседника новое устройство, а код безопасности вы сверяли до этого. \
                 Сверьте его заново или подтвердите новый ключ"
            );
        }
        let keys = person.devices.iter();
        Ok(keys.filter_map(|(id, key)| Some((id.clone(), PublicKey::parse(key).ok()?))).collect())
    }

    // ---------------------------------------------------------------- переписка

    fn chat_file(&self, online: &Online, chat: &str) -> Result<String> {
        let known = |account: &Account| account.chats.get(chat).map(|chat| chat.file.clone());
        if let Some(file) = self.account(online, known).filter(|file| !file.is_empty()) {
            return Ok(file);
        }
        self.change_account(online, |account| {
            let chat = account.chats.entry(chat.to_owned()).or_default();
            if chat.file.is_empty() {
                chat.file = Uuid::new_v4().simple().to_string();
            }
            chat.file.clone()
        })
    }

    /// Сохраняет сообщение и показывает его. `false` — такое уже было.
    pub(crate) fn record(
        &self,
        online: &Online,
        chat: &str,
        message: Message,
        unread: bool,
    ) -> Result<bool> {
        let file = self.chat_file(online, chat)?;
        if !self.vault()?.history.lock().add(&file, &message)? {
            return Ok(false);
        }
        let unread = unread && !self.is_viewing(online, chat);
        self.change_account(online, |account| {
            let known: &mut Chat = account.chats.entry(chat.to_owned()).or_default();
            known.last = known.last.max(message.at);
            known.unread += u32::from(unread);
        })?;
        // Адресат мог получить письмо ещё до того, как оно попало в переписку.
        let left = |a: &Account| a.outbox.iter().any(|p| p.id == message.id && p.is_waiting());
        let waiting = self.account(online, left);
        let (base, chat) = (online.base.clone(), chat.to_owned());
        self.emit(Event::Message { base, chat, waiting, message });
        Ok(true)
    }

    pub fn history(&self, base: &str, chat: &str, before: Option<usize>) -> Result<Page> {
        let online = self.online(base)?;
        let file = self.chat_file(&online, chat)?;
        let mut page = self.vault()?.history.lock().page(&file, before, PAGE)?;
        page.waiting = self.account(&online, |account| {
            let waiting = account.outbox.iter().filter(|p| p.is_waiting() && p.chat() == chat);
            waiting.map(|parcel| parcel.id).collect()
        });
        Ok(page)
    }

    /// Стирает переписку на этом устройстве; у собеседника она остаётся.
    pub fn forget_history(&self, base: &str, chat: &str) -> Result<()> {
        let online = self.online(base)?;
        let removed = self.change_account(&online, |account| account.chats.remove(chat))?;
        match removed {
            Some(chat) => self.vault()?.history.lock().forget(&chat.file),
            None => Ok(()),
        }
    }

    pub async fn send(&self, base: &str, chat: &str, text: &str) -> Result<()> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(());
        }
        if text.len() > 8000 {
            bail!("Сообщение слишком длинное: разделите его на части");
        }
        let online = self.online(base)?;
        let id = Uuid::new_v4();
        self.mail(&online, chat, id, Letter::Text { text: text.to_owned() }).await?;
        let body = Body::Text { text: text.to_owned() };
        self.record(
            &online,
            chat,
            Message { id, from: online.user.clone(), at: now(), body },
            false,
        )?;
        Ok(())
    }

    /// Кому адресовано письмо, кроме нас самих, и в каком оно канале.
    pub(crate) fn addressees(
        &self,
        online: &Online,
        chat: &str,
    ) -> Result<(Vec<String>, Option<String>)> {
        let (people, channel) = match self.place(online, chat)? {
            Place::Person(user) => (vec![user], None),
            Place::Channel { server, id } => {
                let members = self.account(online, |account| {
                    let server = account.servers.iter().find(|known| known.id == server);
                    let members = server.into_iter().flat_map(|server| &server.members);
                    members.map(|member| member.id.clone()).collect::<Vec<_>>()
                });
                (members, Some(id))
            }
        };
        Ok((people.into_iter().filter(|user| *user != online.user).collect(), channel))
    }

    /// Забирает письма, которые через сервер прислали устройства с версией до 0.3.
    pub(crate) async fn fetch_mail(self: &Arc<Self>, online: &Arc<Online>) {
        let (Some(device), Ok(client)) = (online.device(), online.client()) else { return };
        loop {
            let arguments = json!({ "p_device": device });
            match client.call::<Vec<Envelope>>("fetch_mail", arguments).await {
                Ok(letters) if letters.is_empty() => return,
                Ok(letters) => {
                    if !self.receive(online, letters).await {
                        return;
                    }
                }
                Err(error) => {
                    tracing::info!("почта: {}", p2c_net::explain(&error));
                    return;
                }
            }
        }
    }

    /// Читает письма и отпускает их с сервера. `false` — отпустить не вышло.
    pub(crate) async fn receive(
        self: &Arc<Self>,
        online: &Arc<Online>,
        letters: Vec<Envelope>,
    ) -> bool {
        let (Some(device), Ok(client)) = (online.device(), online.client()) else { return false };
        let mut done = Vec::new();
        for letter in letters.into_iter().filter(|letter| letter.to == device) {
            let mail = letter.mail.clone();
            match self.read(online, &device, letter).await {
                Ok(()) => done.push(mail),
                // Письмо останется на сервере, и его ещё раз заберут при следующей связи.
                Err(error) => tracing::warn!("письмо: {error:#}"),
            }
        }
        if done.is_empty() {
            return false;
        }
        let arguments = json!({ "p_device": device, "p_mail": done });
        match client.call::<()>("ack_mail", arguments).await {
            Ok(()) => true,
            Err(error) => {
                tracing::info!("почта: {}", p2c_net::explain(&error));
                false
            }
        }
    }

    pub(crate) async fn read(
        self: &Arc<Self>,
        online: &Arc<Online>,
        device: &str,
        letter: Envelope,
    ) -> Result<()> {
        if letter.from == online.user {
            return Ok(());
        }
        let chat = match &letter.channel {
            None => dm(&letter.from),
            Some(id) => {
                let known = || {
                    self.account(online, |account| {
                        let server = account
                            .servers
                            .iter()
                            .find(|server| server.channels.iter().any(|channel| channel.id == *id));
                        server.is_some_and(|s| s.members.iter().any(|m| m.id == letter.from))
                    })
                };
                // Канал или участник могли появиться только что.
                if !known() {
                    self.refresh_servers(online).await;
                }
                if !known() {
                    tracing::info!("письмо в чужой канал отброшено");
                    return Ok(());
                }
                channel(id)
            }
        };
        let key = self.key(online, &letter.from, &letter.device).await;
        let person = self.person(online, &letter.from).unwrap_or_default();
        if person.blocked {
            return Ok(());
        }
        let number = letter.id.to_string();
        let binding = Binding {
            id: &number,
            place: letter.channel.as_deref().unwrap_or_default(),
            from_device: &letter.device,
            to_device: device,
        };
        let opened = key.context("отправитель неизвестен").and_then(|key| {
            let text = online.identity.open(&key, binding, &letter.body)?;
            Ok(serde_json::from_slice::<Letter>(&text)?)
        });
        let body = match opened {
            Ok(Letter::Text { text }) => Body::Text { text },
            Ok(Letter::Missed) => Body::Call { mine: false, seconds: None },
            Err(error) => {
                tracing::warn!("письмо не расшифровать: {error:#}");
                Body::Unreadable
            }
        };
        if letter.channel.is_none() && !person.contact {
            self.change_account(online, |account| account.set_contact(&letter.from, true))?;
            online.contacts.notify_one();
        }
        let alert = self.alert(online, &chat, &letter.from, &body);
        let message = Message { id: letter.id, from: letter.from, at: letter.at, body };
        if self.record(online, &chat, message, true)? && !self.is_viewing(online, &chat) {
            self.emit(Event::Alert(alert));
        }
        Ok(())
    }

    fn alert(&self, online: &Online, chat: &str, from: &str, body: &Body) -> Alert {
        let name = self.profile(online, from).name;
        let title = match chat.strip_prefix("ch:") {
            None => name,
            Some(id) => self.account(online, |account| {
                let channels = account.servers.iter().flat_map(|server| &server.channels);
                let title = channels.filter(|c| c.id == id).map(|c| c.name.clone()).next();
                format!("{name} — #{}", title.unwrap_or_default())
            }),
        };
        let text = match body {
            Body::Text { text } if self.settings().notify_text => text.chars().take(200).collect(),
            Body::Call { .. } => "Пропущенный звонок".to_owned(),
            _ => "Новое сообщение".to_owned(),
        };
        Alert { base: online.base.clone(), chat: chat.to_owned(), title, text }
    }

    // ---------------------------------------------------------------- сигналы

    /// Сигнал звонка. Отправителя подставил сервер, а подлинность проверит само рукопожатие.
    pub(crate) async fn on_signal(self: &Arc<Self>, online: &Arc<Online>, mut signal: Value) {
        let text = |name: &str| signal[name].as_str().unwrap_or_default().to_owned();
        let (to, user, device) = (text("to"), text("from"), text("device"));
        if Some(&to) != online.device().as_ref() || Some(&device) == online.device().as_ref() {
            return;
        }
        let Some(key) = self.key(online, &user, &device).await else {
            tracing::info!("сигнал от незнакомого устройства отброшен");
            return;
        };
        if self.person(online, &user).is_some_and(|person| person.blocked) {
            return;
        }
        let body = signal["body"].take();
        if online.open().is_some() && body["card"].is_object() {
            self.on_card(online, &user, &body["card"]);
        }
        if body["t"] == "mail" {
            // Поиск дороги занимает секунды, а новости ждать не должны.
            let (core, online) = (self.clone(), online.clone());
            tokio::spawn(async move {
                if let Err(error) = core.on_mail(&online, user, device, key, &body).await {
                    tracing::info!("прямое соединение: {error:#}");
                }
            });
        } else {
            self.voice.signal(online.clone(), user, device, key, body);
        }
    }

    /// Можно ли этому человеку звонить нам: только знакомым и соседям по серверу.
    pub(crate) fn may_ring(&self, online: &Online, user: &str) -> bool {
        self.account(online, |account| {
            let person = account.people.get(user);
            let neighbour = || {
                let mut members = account.servers.iter().flat_map(|server| &server.members);
                members.any(|member| member.id == user)
            };
            person.is_some_and(|p| {
                !p.blocked && p.trust != Trust::Changed && (p.contact || neighbour())
            })
        })
    }

    pub(crate) fn is_member(&self, online: &Online, server: &str, user: &str) -> bool {
        self.account(online, |account| {
            let server = account.servers.iter().find(|known| known.id == server);
            server.is_some_and(|server| server.members.iter().any(|member| member.id == user))
        })
    }
}
