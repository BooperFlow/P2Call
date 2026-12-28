//! Знакомые, их ключи и переписка.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use p2c_crypto::{Binding, PublicKey, read_friend_code, safety_code};
use serde_json::{Value, json};
use tokio::time::Instant;
use uuid::Uuid;

use crate::core::{Core, Online, channel, dm, now};
use crate::history::{Added, Body, Message, Page};
use crate::mail::Lane;
use crate::model::*;
use crate::shelf::{FileCard, file_name};
use crate::store::{Account, Chat, Person, Trust};

/// Сколько верить тому, что сервер сказал о ключах: новое устройство должно получать письма.
pub(crate) const FRESH: Duration = Duration::from_secs(20);
const PAGE: usize = 60;
/// Своё сообщение, которое шло с другого устройства дольше, встаёт на своё место по времени.
const LATE: i64 = 60 * 1000;

const MAX_TEXT: usize = 8000;
const MIN_TIMER: u32 = 10;
const MAX_TIMER: u32 = 366 * 24 * 3600;

/// Сообщение, каким его видно в переписке. `device` — чьё устройство держит файл.
fn message(id: Uuid, from: &str, at: i64, note: Note, device: String) -> Message {
    let Note { text, file, ttl, timer, .. } = note;
    let body = match (file, timer) {
        (_, Some(seconds)) => Body::Timer { seconds },
        (Some(file), _) => {
            let name = file_name(&file.name);
            Body::File { file: FileCard { name, ..file }, device }
        }
        _ => Body::Text { text },
    };
    let until = ttl.map(|ttl| at + i64::from(ttl) * 1000);
    Message { until, ..Message::new(id, from, at, body) }
}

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
            let mut entered = false;
            self.change_account(online, |account| {
                for card in cards {
                    let devices: BTreeMap<_, _> = card
                        .devices
                        .into_iter()
                        .filter(|device| PublicKey::parse(&device.key).is_ok())
                        .map(|device| (device.id, device.key))
                        .collect();
                    let Profile { id, username, name, .. } = card.profile;
                    online.met.lock().insert(id.clone(), Instant::now());
                    let person = account.people.entry(id.clone()).or_default();
                    (person.username, person.name) = (username, name);
                    if id == online.user {
                        // При первом входе здесь о прежних устройствах спросит сама страница.
                        let first = !person.listed;
                        let own = online.identity.public.to_text();
                        entered |= person.meet_own(devices.clone(), &own) && !first;
                        account.check_passes(&id, &devices);
                    } else {
                        account.check_passes(&id, &devices);
                        let devices = account.proven(&id, devices);
                        let person = account.people.entry(id.clone()).or_default();
                        if person.meet(devices) && person.contact {
                            changed.push(id);
                        }
                    }
                }
            })?;
            if entered {
                self.emit(Event::Alert(Alert {
                    base: online.base.clone(),
                    chat: String::new(),
                    title: "В ваш аккаунт вошли с нового устройства".to_owned(),
                    text: "Пока вы его не подтвердите, оно ничего не получит. Если это не вы, отвяжите его и смените пароль"
                        .to_owned(),
                    quote: false,
                }));
            }
            for user in changed {
                let note = Message::new(Uuid::new_v4(), &user, now(), Body::NewDevice);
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
                return Profile { look: account.worn.look.clone(), ..me.clone() };
            }
            let person = account.people.get(user).cloned().unwrap_or_default();
            let Person { username, name, worn, .. } = person;
            Profile { id: user.to_owned(), username, name, look: worn.look }
        })
    }

    /// Ключ устройства. Незнакомое — ещё не повод для тревоги: сначала переспросим сервер.
    pub(crate) async fn key(&self, online: &Online, user: &str, device: &str) -> Option<PublicKey> {
        for force in [false, true] {
            let known = self.person(online, user);
            if let Some(key) = known.as_ref().and_then(|person| person.devices.get(device)) {
                return PublicKey::parse(key).ok();
            }
            // Сервер о нём говорит, а человек ещё не согласился: спрашивать снова незачем.
            if known.is_some_and(|person| person.strangers.contains_key(device)) {
                return None;
            }
            if !force && let Err(error) = self.learn(online, &[user.to_owned()], true).await {
                tracing::info!("ключи: {}", p2c_net::explain(&error));
                return None;
            }
        }
        None
    }

    /// Находит человека по логину или по коду друга. В коде есть отпечаток ключа, и подменить ключ
    /// база уже не сможет.
    pub async fn add_contact(self: &Arc<Self>, base: &str, text: &str) -> Result<String> {
        let online = self.online(base)?;
        let (login, mark) = read_friend_code(text).map_err(anyhow::Error::msg)?;
        let found: Option<Profile> =
            online.client()?.call("find_user", json!({ "p_login": login })).await?;
        let found = found.context("Такого логина нет")?;
        if found.id == online.user {
            bail!("Это вы");
        }
        if let Some(mark) = mark {
            let user = &found.id;
            self.learn(&online, std::slice::from_ref(user), true).await?;
            let keys = self.person(&online, user).unwrap_or_default().keys();
            let key = keys.iter().find(|key| mark.fits(&login, key)).context(
                "Ключ этого человека в базе не такой, как в коде. Проверьте код или попросите новый: \
                 базу могли подменить",
            )?;
            self.change_account(&online, |account| {
                account.people.entry(user.clone()).or_default().prove(&key.to_text());
            })?;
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
        let known = |online: &Online| self.person(online, user).unwrap_or_default();
        self.learn(&online, &[user.to_owned()], false).await?;
        if !known(&online).contact && known(&online).keys().is_empty() {
            // Сосед без пропуска на общий сервер: о знакомых решают не по нему.
            self.change_account(&online, |account| account.set_contact(user, true))?;
            self.learn(&online, &[user.to_owned()], true).await?;
        }
        self.change_account(&online, |account| {
            account.set_contact(user, true);
            let chat = account.chats.entry(dm(user)).or_default();
            chat.last = chat.last.max(now());
        })?;
        online.contacts.notify_one();
        self.greet(&online, Some(&[user.to_owned()]));
        self.share_friend_secret(&online, user);
        Ok(())
    }

    /// Убирает человека из списка вместе с перепиской на этом устройстве.
    pub fn remove_contact(self: &Arc<Self>, base: &str, user: &str) -> Result<()> {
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
            // Соседом по группе бывший друг остаётся.
            self.show_circles(&online);
        }
        online.contacts.notify_one();
        Ok(())
    }

    /// Сверяет знакомых с сервером: на новом устройстве они должны быть те же. Переписку сервер
    /// не хранит, поэтому она остаётся там, где была.
    pub(crate) async fn sync_contacts(self: &Arc<Self>, online: &Arc<Online>) -> Result<()> {
        if !self.sync_notebook(online).await? {
            self.sync_open_contacts(online).await?;
        }

        // Здоровались раньше, чем узнали этих людей, и об этом устройстве они ещё не слышали.
        let unmet = |online: &Online| -> Vec<String> {
            self.account(online, |account| {
                let people = account.people.iter().filter(|(_, person)| person.contact);
                let people = people.filter(|(_, person)| person.keys().is_empty());
                people.map(|(id, _)| id.clone()).collect()
            })
        };
        let strangers = unmet(online);
        self.learn(online, &strangers, true).await?;
        if unmet(online).len() < strangers.len() {
            self.greet(online, None);
        }
        Ok(())
    }

    /// То же, пока пароль или база старые: список лежит в базе открытым. Если пароль уже новый, а
    /// база старая, список только читаем: новые знакомые дождутся здесь её обновления.
    async fn sync_open_contacts(&self, online: &Online) -> Result<()> {
        let pending = self.change_account(online, |account| {
            if !std::mem::replace(&mut account.contacts_synced, true) {
                let known = account.people.iter().filter(|(_, person)| person.contact);
                let known: Vec<_> = known.map(|(id, _)| (id.clone(), true)).collect();
                account.contacts_pending.extend(known);
            }
            match account.book {
                Some(_) => BTreeMap::new(),
                None => account.contacts_pending.clone(),
            }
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
        self.change_account(online, |account| account.adopt_open(known))
    }

    pub async fn set_blocked(
        self: &Arc<Self>,
        base: &str,
        user: &str,
        blocked: bool,
    ) -> Result<()> {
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
            self.greet(&online, Some(&[user.to_owned()]));
            online.mailbox.notify_one();
        }
        Ok(())
    }

    /// Код безопасности: если он одинаковый у обоих, ключи никто не подменил. О самом себе его
    /// сверяют между своими устройствами.
    pub async fn safety(&self, base: &str, user: &str) -> Result<Safety> {
        let online = self.online(base)?;
        let people = [user.to_owned(), online.user.clone()];
        self.learn(&online, &people, true).await?;
        let person = self.person(&online, user).unwrap_or_default();
        let code = self.account(&online, |account| Self::code_with(&online, account, user));
        let devices = person.devices.len() + person.strangers.len();
        Ok(Safety { code, devices, trust: person.standing() })
    }

    pub(crate) fn code_with(online: &Online, account: &Account, user: &str) -> String {
        let keys = |user: &str| account.people.get(user).map(Person::keys).unwrap_or_default();
        let mut own = keys(&online.user);
        // Свой ключ берём у себя: сервер мог бы о нём и соврать.
        if !own.contains(&online.identity.public) {
            own.push(online.identity.public.clone());
        }
        let theirs = if user == online.user { own.clone() } else { keys(user) };
        safety_code((&online.user, &own), (user, &theirs))
    }

    /// Признаёт новые устройства. `verified` — код сверили; `code` — что при этом было на экране:
    /// пока человек сверял, сервер мог добавить ещё одно устройство.
    pub fn trust(
        self: &Arc<Self>,
        base: &str,
        user: &str,
        verified: bool,
        code: Option<&str>,
    ) -> Result<()> {
        let online = self.online(base)?;
        let own = user == online.user;
        self.change_account(&online, |account| {
            if code.is_some_and(|code| code != Self::code_with(&online, account, user)) {
                bail!("Пока вы сверяли, список устройств изменился. Сверьте код ещё раз");
            }
            let person = account.people.entry(user.to_owned()).or_default();
            person.accept();
            person.trust = if verified && !own { Trust::Verified } else { Trust::Unchecked };
            Ok(())
        })??;
        if own {
            self.vouch(&online);
            // С кем соединения сейчас нет, тех позовёт почта.
            online.mail.lock().show_again();
            // Этому устройству нужны ключи серверов, или они ждут нас от него.
            online.servers.notify_one();
            // Вдруг на этом устройстве идёт разговор, который можно продолжить здесь.
            self.voice.look_elsewhere(online.clone());
        }
        // Пока мы не решили, верить ли новым ключам, его приглашения оставались без ответа.
        self.greet(&online, Some(&[user.to_owned()]));
        if let Some(open) = online.open() {
            open.friends_changed();
        }
        online.mailbox.notify_one();
        Ok(())
    }

    /// Ручается за свои признанные устройства перед всеми, с кем есть соединение.
    fn vouch(&self, online: &Online) {
        let devices: Vec<String> = self.account(online, |account| {
            let people = account.people.values().filter(|person| !person.blocked);
            people.flat_map(|person| person.devices.keys().cloned()).collect()
        });
        devices.iter().for_each(|device| self.vouch_to(online, device));
    }

    /// Собеседнику не придётся верить на слово серверу: о наших устройствах ему говорим мы сами,
    /// внутри соединения, которое подтверждает ключ этого устройства.
    pub(crate) fn vouch_to(&self, online: &Online, device: &str) {
        if online.open().is_some() {
            return;
        }
        let me = self.person(online, &online.user).unwrap_or_default();
        if me.devices.len() > 1 {
            let keys: Vec<&String> = me.devices.values().collect();
            let word = json!({ "t": "vouch", "keys": keys });
            let said = online.mail.lock().whisper(device, &word);
            let news = |account: &Account| {
                let voucher = account.voucher(&online.user)?;
                (account.vouched.get(device) != Some(&voucher)).then_some(voucher)
            };
            if said && let Some(voucher) = self.account(online, news) {
                let mark = |a: &mut Account| a.vouched.insert(device.to_owned(), voucher);
                if let Err(error) = self.change_account(online, mark) {
                    tracing::warn!("свои устройства: {error:#}");
                }
            }
        }
    }

    /// Устройство ручается за другие устройства того же человека.
    pub(crate) fn on_vouch(
        self: &Arc<Self>,
        online: &Arc<Online>,
        user: &str,
        body: &Value,
    ) -> Result<()> {
        if online.open().is_some() {
            return Ok(());
        }
        let keys = body["keys"].as_array().context("нет ключей")?;
        let keys = keys.iter().take(16).filter_map(|key| PublicKey::parse(key.as_str()?).ok());
        let keys: Vec<String> = keys.map(|key| key.to_text()).collect();
        // Хранилище переписывается целиком, поэтому без нужды его не трогаем.
        if self
            .person(online, user)
            .is_none_or(|person| person.blocked || keys.iter().all(|key| person.sure.contains(key)))
        {
            return Ok(());
        }
        let found = self.change_account(online, |account| {
            account.people.get_mut(user).is_some_and(|person| person.vouch(keys))
        })?;
        if found {
            self.greet(online, Some(&[user.to_owned()]));
            online.mailbox.notify_one();
        }
        Ok(())
    }

    /// Ключи, которым можно писать и звонить. Новых устройств среди них нет, пока их не признали.
    pub(crate) fn trusted(
        &self,
        online: &Online,
        user: &str,
    ) -> Result<BTreeMap<String, PublicKey>> {
        let person = self.person(online, user).unwrap_or_default();
        if person.devices.is_empty() && !person.strangers.is_empty() {
            bail!(
                "У собеседника осталось только новое устройство. Сверьте код безопасности или \
                 подтвердите его"
            );
        }
        let keys = person.devices.iter();
        Ok(keys.filter_map(|(id, key)| Some((id.clone(), PublicKey::parse(key).ok()?))).collect())
    }

    // ---------------------------------------------------------------- переписка

    pub(crate) fn chat_file(&self, online: &Online, chat: &str) -> Result<String> {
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
        if message.until.is_some_and(|until| until <= now()) {
            return Ok(false);
        }
        let file = self.chat_file(online, chat)?;
        let (message, added) = {
            let mut history = self.vault()?.history.lock();
            let Some(message) = history.settle(&file, message)? else { return Ok(false) };
            let added = history.add(&file, &message)?;
            (message, added)
        };
        if added == Added::Repeat {
            return Ok(false);
        }
        let answered = message.from == online.user
            && matches!(message.body, Body::Text { .. } | Body::File { .. });
        if message.until.is_some() {
            self.clock.notify_one();
        }
        self.offered(online, chat, &message)?;
        let unread = unread && !self.is_viewing(online, chat);
        self.change_account(online, |account| {
            let known: &mut Chat = account.chats.entry(chat.to_owned()).or_default();
            // Ответили — значит, прочитали, пусть и на другом устройстве.
            if answered && message.at >= known.last {
                known.unread = 0;
            }
            known.last = known.last.max(message.at);
            known.until = known.until.into_iter().chain(message.until).min();
            known.unread += u32::from(unread);
        })?;
        // Адресат мог получить письмо ещё до того, как оно попало в переписку.
        let left = |a: &Account| a.outbox.iter().any(|p| p.id == message.id && p.is_waiting());
        let waiting = self.account(online, left);
        let (base, chat) = (online.base.clone(), chat.to_owned());
        let between = added == Added::Between;
        self.emit(Event::Message { base, chat, waiting, between, message });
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
        let files = page.messages.iter().filter(|m| matches!(m.body, Body::File { .. }));
        page.files = files.filter_map(|m| Some((m.id, self.file_view(&online, m.id)?))).collect();
        Ok(page)
    }

    /// Стирает переписку на этом устройстве; у собеседника она остаётся.
    pub fn forget_history(&self, base: &str, chat: &str) -> Result<()> {
        let online = self.online(base)?;
        self.drop_files(&online, chat)?;
        let file = self.change_account(&online, |account| {
            // Срок хранения выбрали оба, и он остаётся.
            let known = account.chats.get_mut(chat)?;
            let (timer, timer_at) = (known.timer, known.timer_at);
            Some(std::mem::replace(known, Chat { timer, timer_at, ..Chat::default() }).file)
        })?;
        file.map_or(Ok(()), |file| self.vault()?.history.lock().forget(&file))
    }

    pub async fn send(&self, base: &str, chat: &str, text: &str) -> Result<()> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(());
        }
        if text.len() > MAX_TEXT {
            bail!("Сообщение слишком длинное: разделите его на части");
        }
        let online = self.online(base)?;
        let note = Note { text: text.to_owned(), ..Note::default() };
        self.write(&online, chat, Uuid::new_v4(), note).await
    }

    /// Отправляет сообщение и сохраняет его у себя.
    pub(crate) async fn write(
        &self,
        online: &Online,
        chat: &str,
        id: Uuid,
        mut note: Note,
    ) -> Result<()> {
        if note.timer.is_none() {
            let timer = self.account(online, |a| a.chats.get(chat).map_or(0, |chat| chat.timer));
            note.ttl = Some(timer).filter(|timer| *timer > 0);
        }
        self.mail(online, chat, id, Letter::Text(note.clone())).await?;
        let message = message(id, &online.user, now(), note, online.device().unwrap_or_default());
        self.record(online, chat, message, false)?;
        Ok(())
    }

    // ---------------------------------------------------------------- правка и удаление

    /// Меняет текст своего сообщения у всех, кто в разговоре.
    pub async fn edit(&self, base: &str, chat: &str, id: Uuid, text: &str) -> Result<()> {
        let text = text.trim();
        if text.is_empty() {
            bail!("Пустым сообщение быть не может: удалите его");
        }
        if text.len() > MAX_TEXT {
            bail!("Сообщение слишком длинное");
        }
        self.alter(base, chat, id, Some(text)).await
    }

    /// Удаляет сообщение: своё — у всех, а в своём канале и чужое.
    pub async fn erase(&self, base: &str, chat: &str, id: Uuid) -> Result<()> {
        self.alter(base, chat, id, None).await
    }

    async fn alter(&self, base: &str, chat: &str, id: Uuid, text: Option<&str>) -> Result<()> {
        let online = self.online(base)?;
        let file = self.chat_file(&online, chat)?;
        let known = self.vault()?.history.lock().get(&file, id)?;
        let known = known.context("Этого сообщения больше нет")?;
        let own = known.from == online.user;
        let allowed = match text {
            Some(_) => own && matches!(known.body, Body::Text { .. }),
            None => known.is_written() && (own || self.may_clean(&online, chat, &online.user)),
        };
        if !allowed {
            bail!("Изменить можно только своё сообщение");
        }
        // Прежние версии прочтут только текст.
        let words = match text {
            Some(text) => format!("Исправлено: {text}"),
            None => "Сообщение удалено. Чтобы оно исчезло и у вас, обновите P2Call до 0.10 или \
                     новее."
                .to_owned(),
        };
        let change = Change { id, text: text.map(str::to_owned) };
        let note = Note { text: words, change: Some(change.clone()), ..Note::default() };
        self.mail(&online, chat, Uuid::new_v4(), Letter::Text(note)).await?;
        self.adopt_change(&online, chat, &online.user, now(), &change)?;
        online.mailbox.notify_one();
        Ok(())
    }

    /// Стирает сообщение только на этом устройстве.
    pub fn hide(&self, base: &str, chat: &str, id: Uuid) -> Result<()> {
        let online = self.online(base)?;
        self.apply_change(&online, chat, "", now(), &Change { id, text: None })
    }

    /// Кому можно удалять чужое: владельцу сервера в его каналах.
    fn may_clean(&self, online: &Online, chat: &str, user: &str) -> bool {
        chat.starts_with("ch:") && self.may_set_timer(online, chat, user)
    }

    /// Правка от `from`: ему можно менять своё, а владельцу сервера — удалять любое.
    fn adopt_change(
        &self,
        online: &Online,
        chat: &str,
        from: &str,
        at: i64,
        change: &Change,
    ) -> Result<()> {
        let clean = change.text.is_none() && self.may_clean(online, chat, from);
        let long = change.text.as_ref().is_some_and(|text| text.len() > MAX_TEXT);
        anyhow::ensure!(!long, "слишком длинная правка");
        self.apply_change(online, chat, if clean { "" } else { from }, at, change)
    }

    fn apply_change(
        &self,
        online: &Online,
        chat: &str,
        by: &str,
        at: i64,
        change: &Change,
    ) -> Result<()> {
        let Change { id, text } = change;
        let file = self.chat_file(online, chat)?;
        let unread = self.account(online, |a| a.chats.get(chat).map_or(0, |chat| chat.unread));
        let (fresh, new) = {
            let mut history = self.vault()?.history.lock();
            let last = history.page(&file, None, unread as usize)?.messages;
            let new = last.iter().any(|one| one.id == *id && one.from != online.user);
            (history.change(&file, *id, by, at, text.as_deref())?, new)
        };
        let Some(message) = fresh else { return Ok(()) };
        let (base, place) = (online.base.clone(), chat.to_owned());
        if let Some(text) = text {
            self.change_account(online, |account| {
                let parcels = account.outbox.iter_mut().filter(|parcel| parcel.id == *id);
                parcels.for_each(|parcel| parcel.retext(text));
            })?;
            self.emit(Event::Changed { base, chat: place, message });
        } else {
            self.drop_file(online, *id)?;
            self.change_account(online, |account| {
                account.outbox.retain(|parcel| parcel.id != *id);
                if let Some(chat) = account.chats.get_mut(chat).filter(|_| new) {
                    chat.unread = chat.unread.saturating_sub(1);
                }
            })?;
            self.emit(Event::Gone { base, chat: place, ids: vec![*id] });
        }
        self.touch();
        Ok(())
    }

    // ---------------------------------------------------------------- автоудаление

    /// Через сколько секунд удалять новые сообщения этого разговора; ноль — никогда. О выборе
    /// узнают все, кто в разговоре.
    pub async fn set_timer(&self, base: &str, chat: &str, seconds: u32) -> Result<()> {
        if seconds != 0 && !(MIN_TIMER..=MAX_TIMER).contains(&seconds) {
            bail!("Срок может быть от десяти секунд до года");
        }
        let online = self.online(base)?;
        if !self.may_set_timer(&online, chat, &online.user) {
            bail!("В каналах срок выбирает владелец сервера");
        }
        let text = match seconds {
            0 => "Автоудаление сообщений выключено.".to_owned(),
            _ => "Включено автоудаление сообщений. Чтобы оно работало и у вас, обновите P2Call до \
                  0.6 или новее."
                .to_owned(),
        };
        let note = Note { text, timer: Some(seconds), ..Note::default() };
        self.write(&online, chat, Uuid::new_v4(), note).await?;
        self.adopt_timer(&online, chat, seconds, now())
    }

    fn may_set_timer(&self, online: &Online, chat: &str, user: &str) -> bool {
        match self.place(online, chat) {
            Ok(Place::Person(_)) => true,
            Ok(Place::Channel { server, .. }) => self.account(online, |account| {
                account.servers.iter().any(|known| known.id == server && known.owner == user)
            }),
            Err(_) => false,
        }
    }

    fn adopt_timer(&self, online: &Online, chat: &str, seconds: u32, at: i64) -> Result<()> {
        self.change_account(online, |account| {
            let chat = account.chats.entry(chat.to_owned()).or_default();
            if at >= chat.timer_at {
                (chat.timer, chat.timer_at) = (seconds.min(MAX_TIMER), at);
            }
        })
    }

    /// Узнаёт срок из пришедшего сообщения.
    fn learn_timer(
        &self,
        online: &Online,
        chat: &str,
        from: &str,
        at: i64,
        note: &Note,
    ) -> Result<()> {
        if let Some(seconds) = note.timer {
            if self.may_set_timer(online, chat, from) {
                self.adopt_timer(online, chat, seconds, at)?;
            }
        } else if let Some(ttl) = note.ttl {
            // О сроке договорились ещё без этого устройства.
            let unknown =
                |account: &Account| account.chats.get(chat).is_none_or(|c| c.timer_at == 0);
            if self.account(online, unknown) {
                self.adopt_timer(online, chat, ttl, at)?;
            }
        }
        Ok(())
    }

    /// Удаляет сообщения, у которых вышел срок.
    pub(crate) fn keep_time(self: &Arc<Self>) {
        let (weak, bell) = (Arc::downgrade(self), self.clock.clone());
        tokio::spawn(async move {
            loop {
                let next = {
                    let Some(core) = weak.upgrade() else { return };
                    let sweeps = core.everywhere().into_iter().map(|online| {
                        core.sweep(&online).unwrap_or_else(|error| {
                            tracing::warn!("автоудаление: {error:#}");
                            None
                        })
                    });
                    sweeps.flatten().min()
                };
                // Часы могли перевести, поэтому надолго не засыпаем.
                let left = next.map_or(30_000, |next| (next - now()).clamp(50, 30_000));
                let pause = Duration::from_millis(left as u64);
                let _ = tokio::time::timeout(pause, bell.notified()).await;
            }
        });
    }

    /// Возвращает, когда истечёт следующее сообщение.
    fn sweep(&self, online: &Online) -> Result<Option<i64>> {
        let timed = self.account(online, |account| {
            let chats = account.chats.iter();
            let timed = chats.filter_map(|(id, c)| Some((id.clone(), c.file.clone(), c.until?)));
            timed.collect::<Vec<_>>()
        });
        let mut next: Option<i64> = None;
        for (chat, file, mut until) in timed {
            if until <= now() {
                let (ids, left) = self.vault()?.history.lock().sweep(&file, now())?;
                for id in &ids {
                    self.drop_file(online, *id)?;
                }
                self.change_account(online, |account| {
                    account.outbox.retain(|parcel| !ids.contains(&parcel.id));
                    if let Some(chat) = account.chats.get_mut(&chat) {
                        chat.until = left;
                        chat.unread = chat.unread.saturating_sub(ids.len() as u32);
                    }
                })?;
                if !ids.is_empty() {
                    self.emit(Event::Gone { base: online.base.clone(), chat, ids });
                }
                match left {
                    Some(left) => until = left,
                    None => continue,
                }
            }
            next = Some(next.map_or(until, |next| next.min(until)));
        }
        Ok(next)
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

    /// Знает ли устройство канал и состоит ли в нём отправитель.
    async fn is_heard_in(
        self: &Arc<Self>,
        online: &Arc<Online>,
        id: &str,
        (from, device): (&str, &str),
    ) -> bool {
        let known = || {
            self.account(online, |account| {
                let mut servers = account.servers.iter();
                let server = servers.find(|server| server.channels.iter().any(|c| c.id == id));
                let key = account.people.get(from).and_then(|person| person.devices.get(device));
                server.is_some_and(|server| {
                    server.members.iter().any(|member| member.id == from)
                        && (from == online.user
                            || key.is_some_and(|key| account.admits(server, from, key)))
                })
            })
        };
        // Канал или участник могли появиться только что.
        if !known() {
            self.refresh_servers(online).await;
            if let Err(error) = self.learn(online, &[from.to_owned()], false).await {
                tracing::info!("ключи: {}", p2c_net::explain(&error));
            }
        }
        known()
    }

    fn open_letter(
        online: &Online,
        device: &str,
        letter: &Envelope,
        key: Option<PublicKey>,
    ) -> Result<Letter> {
        let binding = Binding {
            id: &letter.id.to_string(),
            place: letter.channel.as_deref().unwrap_or_default(),
            from_device: &letter.device,
            to_device: device,
        };
        let text =
            online.identity.open(&key.context("отправитель неизвестен")?, binding, &letter.body)?;
        Ok(serde_json::from_slice(&text)?)
    }

    /// Сообщение, которое человек отправил с другого своего устройства.
    async fn read_own(
        self: &Arc<Self>,
        online: &Arc<Online>,
        device: &str,
        letter: Envelope,
    ) -> Result<()> {
        let key = self.key(online, &letter.from, &letter.device).await;
        let Letter::Own { with, note } = Self::open_letter(online, device, &letter, key)? else {
            bail!("своё устройство прислало чужое письмо");
        };
        let chat = match (&letter.channel, with) {
            (Some(id), None)
                if self.is_heard_in(online, id, (&letter.from, &letter.device)).await =>
            {
                channel(id)
            }
            (None, Some(user)) if user != online.user && Uuid::parse_str(&user).is_ok() => {
                if !self.person(online, &user).is_some_and(|person| person.contact) {
                    // Знакомство завели на том устройстве: здесь о нём расскажет сервер.
                    online.contacts.notify_one();
                }
                dm(&user)
            }
            _ => return Ok(()),
        };
        if let Some(change) = &note.change {
            return self.adopt_change(online, &chat, &letter.from, letter.at, change);
        }
        self.learn_timer(online, &chat, &letter.from, letter.at, &note)?;
        let late = now() - letter.at > LATE;
        let message = message(letter.id, &letter.from, letter.at, note, letter.device);
        let message = Message { late, ..message };
        self.record(online, &chat, message, false)?;
        Ok(())
    }

    pub(crate) async fn read(
        self: &Arc<Self>,
        online: &Arc<Online>,
        device: &str,
        letter: Envelope,
    ) -> Result<()> {
        if letter.from == online.user {
            return self.read_own(online, device, letter).await;
        }
        let chat = match &letter.channel {
            None => dm(&letter.from),
            Some(id) => {
                if !self.is_heard_in(online, id, (&letter.from, &letter.device)).await {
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
        let Envelope { id, from, at, .. } = &letter;
        let plain = |body| Message::new(*id, from, *at, body);
        let message = match Self::open_letter(online, device, &letter, key) {
            Ok(Letter::Text(Note { change: Some(change), .. })) => {
                // У незнакомца, который ещё ничего не написал, и править нечего.
                let known = letter.channel.is_some() || person.contact || person.asks;
                if known {
                    self.adopt_change(online, &chat, from, *at, &change)?;
                }
                return Ok(());
            }
            Ok(Letter::Text(note)) => {
                self.learn_timer(online, &chat, from, *at, &note)?;
                message(*id, from, *at, note, letter.device.clone())
            }
            Ok(Letter::Missed) => plain(Body::Call { mine: false, seconds: None }),
            Ok(Letter::Own { .. }) => {
                tracing::warn!("чужое устройство выдаёт себя за своё");
                return Ok(());
            }
            Err(error) => {
                tracing::warn!("письмо не расшифровать: {error:#}");
                plain(Body::Unreadable)
            }
        };
        if letter.channel.is_none() && !person.contact {
            // Знакомым показывают свой адрес, поэтому решает человек, а не чужое письмо.
            self.change_account(online, |account| match account.shows_address(&letter.from) {
                true => account.set_contact(&letter.from, true),
                false => account.people.entry(letter.from.clone()).or_default().asks = true,
            })?;
            online.contacts.notify_one();
            self.share_friend_secret(online, &letter.from);
        }
        let alert = self.alert(online, &chat, &letter.from, &message.body);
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
            Body::File { file, .. } if file.photo.is_some() => "Фото".to_owned(),
            Body::File { file, .. } if self.settings().notify_text => format!("Файл {}", file.name),
            Body::File { .. } => "Файл".to_owned(),
            _ => "Новое сообщение".to_owned(),
        };
        let quote = matches!(body, Body::Text { .. }) && self.settings().notify_text;
        Alert { base: online.base.clone(), chat: chat.to_owned(), title, text, quote }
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
        if let Some(mark) = body["n"].as_str()
            && !online.mail.lock().is_news(mark)
        {
            return;
        }
        if online.open().is_some() && body["card"].is_object() {
            self.on_card(online, &user, &body["card"]);
        }
        if let Some(lane) = Lane::of(online, &user, &body["t"]) {
            // Поиск дороги занимает секунды, а новости ждать не должны.
            let (core, online) = (self.clone(), online.clone());
            tokio::spawn(async move {
                if let Err(error) = core.on_mail(&online, user, device, key, lane, &body).await {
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
            person.is_some_and(|p| !p.blocked && (p.contact || neighbour()))
        })
    }

    pub(crate) fn is_member(&self, online: &Online, server: &str, user: &str) -> bool {
        self.account(online, |account| {
            let server = account.servers.iter().find(|known| known.id == server);
            server.is_some_and(|server| server.members.iter().any(|member| member.id == user))
        })
    }
}
