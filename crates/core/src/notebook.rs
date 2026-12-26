//! Список знакомых в базе: он нужен, чтобы на новом устройстве они были на месте. Владелец базы видит
//! только шифротекст, потому что ключ вычислен из пароля.
//!
//! Вместе с людьми лежат и ключи, которым мы уже поверили: новое устройство не примет чужой ключ
//! со слов базы.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use p2c_crypto::{Sealer, decode, encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::core::{Core, Online, dm, now};
use crate::model::Contact;
use crate::store::Account;

/// Столько раз пробуем записать, если одновременно пишет другое своё устройство.
const TRIES: usize = 5;
/// Список, закрытый прежним паролем, перепечатает устройство, на котором пароль сменили. Если за это
/// время не перепечатало, его больше нет.
const ORPHANED: i64 = 7 * 24 * 3600;

/// Ключ списка и то, каким он был в последний раз.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Book {
    pub key: String,
    /// Ключ от прежнего пароля, пока список не перепечатан.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    pub version: i64,
    pub notes: BTreeMap<String, Note>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Note {
    pub username: String,
    pub name: String,
    pub at: i64,
    /// Ключи устройств, которым поверили.
    pub keys: BTreeSet<String>,
}

#[derive(Deserialize)]
struct Page {
    /// Ноль — списка ещё нет.
    version: i64,
    /// Пусто, если версия та же, что у нас.
    sealed: Option<String>,
    /// Сколько секунд назад его записали.
    age: i64,
    blocked: BTreeSet<String>,
}

fn label(user: &str, version: i64) -> String {
    format!("contacts/{user}/{version}")
}

impl Book {
    fn sealer(key: &str) -> Result<Sealer> {
        let key = Zeroizing::new(decode(key)?);
        Ok(Sealer::new(key.as_slice().try_into()?))
    }

    /// Меняет ключ: вошли с другим паролем или сменили его.
    pub fn with_key(before: Option<Self>, key: &[u8; 32]) -> Self {
        let key = encode(key);
        let before = before.unwrap_or_default();
        if before.key == key {
            return before;
        }
        let old = Some(before.key).filter(|old| !old.is_empty());
        Self { key, old, ..before }
    }

    fn seal(&self, user: &str, version: i64, notes: &BTreeMap<String, Note>) -> Result<String> {
        let data = Zeroizing::new(serde_json::to_vec(notes)?);
        Ok(encode(&Self::sealer(&self.key)?.seal(&label(user, version), &data)?))
    }

    /// Второе — открылся ли список прежним ключом.
    fn open(
        &self,
        user: &str,
        version: i64,
        sealed: &str,
    ) -> Result<(BTreeMap<String, Note>, bool)> {
        let sealed = decode(sealed)?;
        for (key, old) in
            std::iter::once((&self.key, false)).chain(self.old.iter().map(|k| (k, true)))
        {
            if let Ok(data) = Self::sealer(key)?.open(&label(user, version), &sealed) {
                return Ok((serde_json::from_slice(&data)?, old));
            }
        }
        bail!("список знакомых закрыт другим паролем")
    }
}

impl Account {
    /// Приводит знакомых к списку. Свои незаписанные перемены важнее.
    fn adopt_notes(&mut self, notes: &BTreeMap<String, Note>, blocked: &BTreeSet<String>) {
        for (id, person) in &mut self.people {
            if person.contact && !notes.contains_key(id) && !self.contacts_pending.contains_key(id)
            {
                person.contact = false;
            }
            if person.contact {
                person.blocked = blocked.contains(id);
            }
        }
        for (id, note) in notes {
            if self.contacts_pending.get(id) == Some(&false) {
                continue;
            }
            let person = self.people.entry(id.clone()).or_default();
            if person.username.is_empty() {
                (person.username, person.name) = (note.username.clone(), note.name.clone());
            }
            if !person.listed && !note.keys.is_empty() {
                // Этому устройству человек ещё не попадался, а другое своё его ключи уже знает.
                (person.sure, person.listed) = (note.keys.clone(), true);
            }
            (person.contact, person.blocked) = (true, blocked.contains(id));
            let chat = self.chats.entry(dm(id)).or_default();
            chat.last = chat.last.max(note.at);
        }
    }

    /// Список новее нашего, полученный от своего устройства.
    fn catch_up(&mut self, version: i64, notes: BTreeMap<String, Note>) {
        // Пока его открывали, такой же мог прийти и из базы.
        if self.book.as_ref().is_none_or(|book| book.version >= version) {
            return;
        }
        let blocked = self.people.iter().filter(|(_, person)| person.blocked);
        let blocked = blocked.map(|(id, _)| id.clone()).collect();
        self.adopt_notes(&notes, &blocked);
        if let Some(book) = &mut self.book {
            (book.notes, book.version) = (notes, version);
        }
    }

    /// Знакомые из открытого списка. Вписать в него человека могла и сама база, поэтому, когда свой
    /// список уже закрыт, незнакомому отсюда наш адрес не покажут, пока это не разрешат в карточке.
    pub(crate) fn adopt_open(&mut self, known: Vec<Contact>) {
        let contacts = self.people.iter().filter(|(_, person)| person.contact);
        let before: BTreeSet<String> = contacts.map(|(id, _)| id.clone()).collect();
        self.adopt_contacts(known);
        if self.book.is_some() {
            let people = self.people.iter_mut();
            for (_, person) in people.filter(|(id, one)| one.contact && !before.contains(*id)) {
                person.hidden = true;
            }
        }
    }

    /// Закрытого списка это устройство ещё не видело: его знакомые должны туда попасть, а не
    /// пропасть, если список уже завело другое.
    fn bring_contacts(&mut self) {
        let contacts = self.people.iter().filter(|(_, person)| person.contact);
        let contacts: Vec<_> = contacts.map(|(id, _)| id.clone()).collect();
        for id in contacts {
            self.contacts_pending.entry(id).or_insert(true);
        }
    }

    /// Каким список должен стать. Второе — есть ли ради чего его переписывать.
    fn wanted_notes(&self) -> (BTreeMap<String, Note>, bool) {
        let mut notes = self.book.as_ref().map(|book| book.notes.clone()).unwrap_or_default();
        let mut news = false;
        for (id, on) in &self.contacts_pending {
            news |= notes.contains_key(id) != *on;
            if *on {
                let at = self.chats.get(&dm(id)).map_or_else(now, |chat| chat.last);
                notes.entry(id.clone()).or_insert_with(|| Note { at, ..Note::default() });
            } else {
                notes.remove(id);
            }
        }
        for (id, note) in &mut notes {
            let Some(person) = self.people.get(id) else { continue };
            (note.username, note.name) = (person.username.clone(), person.name.clone());
            // О том, какие устройства есть, все свои узнают из базы одинаково, поэтому список у всех
            // сойдётся, даже если согласились с ними не везде.
            let listed: BTreeSet<&String> =
                person.devices.values().chain(person.strangers.values()).collect();
            if listed.is_empty() {
                continue;
            }
            let sure = person.sure.iter().chain(&note.keys);
            let keys = sure.filter(|key| listed.contains(key)).cloned().collect();
            news |= keys != note.keys;
            note.keys = keys;
        }
        (notes, news)
    }
}

impl Core {
    /// Сверяет закрытый список. `false` — он здесь не ведётся: старая база или старый пароль.
    pub(crate) async fn sync_notebook(self: &Arc<Self>, online: &Arc<Online>) -> Result<bool> {
        let client = online.client()?;
        for _ in 0..TRIES {
            let Some(book) = self.account(online, |account| account.book.clone()) else {
                return Ok(false);
            };
            let page = client.call::<Page>("my_notebook", json!({ "p_known": book.version })).await;
            let page = match page {
                // Списка нет вместе с функцией, а он уже был: старой базой только притворяются.
                Err(error) if p2c_net::is_missing(&error) => return Ok(book.version > 0),
                page => page?,
            };
            let rewrite;
            if book.version == 0 {
                self.change_account(online, Account::bring_contacts)?;
            }
            // Старее того, что мы уже видели, список бывает, только если его подменила база.
            if page.version == 0 && book.version == 0 {
                // Устройство, которое уже сверялось, знает всех само.
                if !self.account(online, |account| account.contacts_synced) {
                    let known: Vec<Contact> = client.call("my_contacts", json!({})).await?;
                    self.change_account(online, |account| {
                        account.adopt_open(known);
                        account.bring_contacts();
                        account.contacts_synced = true;
                    })?;
                }
                rewrite = true;
            } else if page.version < book.version {
                tracing::warn!("база вернула старый список знакомых");
                rewrite = true;
            } else if let Some(sealed) = &page.sealed {
                match book.open(&online.user, page.version, sealed) {
                    Ok((notes, old)) => {
                        rewrite = old;
                        self.change_account(online, |account| {
                            account.adopt_notes(&notes, &page.blocked);
                            if let Some(book) = &mut account.book {
                                (book.notes, book.version) = (notes, page.version);
                            }
                        })?;
                    }
                    Err(error) if page.age < ORPHANED => {
                        tracing::info!("знакомые: {error:#}");
                        return Ok(true);
                    }
                    Err(_) => rewrite = true,
                }
            } else {
                // Пароль сменили, а список в базе ещё закрыт прежним.
                rewrite = book.old.is_some();
                self.change_account(online, |account| {
                    let notes = book.notes.clone();
                    account.adopt_notes(&notes, &page.blocked);
                })?;
            }

            let (pending, (notes, news)) = self.account(online, |account| {
                (account.contacts_pending.clone(), account.wanted_notes())
            });
            if !news && !rewrite {
                self.settle_pending(online, &pending)?;
                return Ok(true);
            }
            let version = page.version.max(book.version) + 1;
            let sealed = book.seal(&online.user, version, &notes)?;
            let arguments =
                json!({ "p_from": page.version, "p_version": version, "p_sealed": sealed });
            if client.call::<bool>("set_notebook", arguments).await? {
                self.settle_pending(online, &pending)?;
                self.change_account(online, |account| {
                    if let Some(known) = &mut account.book {
                        (known.notes, known.version) = (notes, version);
                        if known.key == book.key {
                            known.old = None;
                        }
                    }
                })?;
                return Ok(true);
            }
            // Опередило другое своё устройство: перечитаем и добавим своё.
        }
        bail!("список знакомых всё время меняется")
    }

    /// Говорит своему устройству, какой список знакомых у нас, а если оно отстало — и сам список.
    /// Новому устройству база могла отдать старый, и по ней одной этого не узнать.
    pub(crate) fn say_book(&self, online: &Online, device: &str, whole: bool) {
        let book = self.account(online, |account| account.book.clone());
        let Some(book) = book.filter(|book| book.version > 0) else { return };
        let sealed = || book.seal(&online.user, book.version, &book.notes).ok();
        let word = json!({ "t": "book", "v": book.version, "list": whole.then(sealed).flatten() });
        online.mail.lock().whisper(device, &word);
    }

    /// Слово о списке. Годится только изнутри соединения со своим подтверждённым устройством.
    pub(crate) fn on_book(&self, online: &Online, device: &str, body: &Value) -> Result<()> {
        let version = body["v"].as_i64().context("список без номера")?;
        let Some(book) = self.account(online, |account| account.book.clone()) else {
            return Ok(());
        };
        if version < book.version {
            self.say_book(online, device, true);
            return Ok(());
        }
        let Some(sealed) = body["list"].as_str().filter(|_| version > book.version) else {
            return Ok(());
        };
        let (notes, _) = book.open(&online.user, version, sealed)?;
        self.change_account(online, |account| account.catch_up(version, notes))?;
        self.touch();
        Ok(())
    }

    /// Эти перемены записаны. Пока база отвечала, человек мог и передумать.
    fn settle_pending(&self, online: &Online, done: &BTreeMap<String, bool>) -> Result<()> {
        self.change_account(online, |account| {
            account.contacts_pending.retain(|user, on| done.get(user) != Some(on));
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Person;

    fn set(keys: &[&str]) -> BTreeSet<String> {
        keys.iter().map(|key| (*key).to_owned()).collect()
    }

    /// База отдала новому устройству старый список, и там ещё есть человек, которого убрали.
    #[test]
    fn another_own_device_brings_the_newer_list() {
        let note = |name: &str| Note { username: name.to_owned(), ..Note::default() };
        let old: BTreeMap<_, _> =
            [("anna".to_owned(), note("anna")), ("eva".to_owned(), note("eva"))].into();
        let mut account = Account { book: Some(Book::default()), ..Account::default() };
        account.catch_up(3, old.clone());
        assert!(account.people["eva"].contact);
        let mut fresh = old.clone();
        fresh.remove("eva");
        account.catch_up(5, fresh);
        assert!(account.people["anna"].contact && !account.people["eva"].contact);
        // Прежний список обратно уже не возьмём.
        account.catch_up(4, old);
        assert!(!account.people["eva"].contact && account.book.unwrap().version == 5);
    }

    #[test]
    fn the_list_opens_only_with_its_key_and_version() {
        let notes = BTreeMap::from([("anna".to_owned(), Note::default())]);
        let book = Book::with_key(None, &[1; 32]);
        let sealed = book.seal("me", 3, &notes).unwrap();
        assert!(!sealed.contains("anna"));
        assert_eq!(book.open("me", 3, &sealed).unwrap(), (notes.clone(), false));
        assert!(book.open("me", 4, &sealed).is_err() && book.open("other", 3, &sealed).is_err());
        let changed = Book::with_key(Some(book), &[2; 32]);
        assert_eq!(changed.open("me", 3, &sealed).unwrap(), (notes, true));
        assert!(Book::with_key(None, &[2; 32]).open("me", 3, &sealed).is_err());
    }

    #[test]
    fn the_base_cannot_slip_in_a_friend() {
        let mut account = Account::default();
        account.people.insert("anna".into(), Person { contact: true, ..Person::default() });
        account.book = Some(Book::with_key(None, &[1; 32]));
        account.bring_contacts();
        let list = |ids: &[&str]| -> Vec<Contact> {
            let one = |id: &&str| json!({ "id": id, "username": id, "name": id, "blocked": false, "at": 1 });
            serde_json::from_value(ids.iter().map(one).collect()).unwrap()
        };
        account.adopt_open(list(&["spy"]));
        assert!(account.shows_address("anna"), "своих знакомых база не вычеркнет");
        assert!(account.people["spy"].contact && !account.shows_address("spy"));
        // Со старым паролем открытый список остаётся единственным.
        account.book = None;
        account.adopt_open(list(&["anna", "boris"]));
        assert!(account.shows_address("boris"));
    }

    #[test]
    fn devices_agree_on_the_list_and_keep_the_keys() {
        let person = |devices: &[&str], strangers: &[&str], contact| {
            let map = |keys: &[&str]| keys.iter().map(|k| (format!("d{k}"), (*k).into())).collect();
            Person {
                contact,
                listed: true,
                sure: set(devices),
                devices: map(devices),
                strangers: map(strangers),
                ..Person::default()
            }
        };
        let mut pc = Account { book: Some(Book::with_key(None, &[1; 32])), ..Account::default() };
        pc.people.insert("anna".into(), person(&["1"], &["2"], true));
        pc.people.insert("boris".into(), person(&["5"], &[], true));
        pc.contacts_pending = BTreeMap::from([("anna".into(), true), ("boris".into(), true)]);
        let (notes, news) = pc.wanted_notes();
        assert!(news && notes["anna"].keys == set(&["1"]));
        pc.contacts_pending.clear();
        pc.book.as_mut().unwrap().notes = notes.clone();
        assert!(!pc.wanted_notes().1, "то же самое второй раз не пишем");

        // Новое устройство: ключ, которого компьютер не знал, база выдать за Аннин не сможет.
        let mut phone = Account { book: pc.book.clone(), ..Account::default() };
        phone.adopt_notes(&notes, &set(&["boris"]));
        let anna = phone.people.get_mut("anna").unwrap();
        anna.meet(BTreeMap::from([("d1".into(), "1".into()), ("evil".into(), "9".into())]));
        assert_eq!((anna.devices.len(), anna.strangers.len()), (1, 1));
        assert!(phone.people["boris"].blocked && !phone.people["anna"].blocked);

        // Убрали на телефоне — исчез и на компьютере, а нового знакомого компьютер не потеряет.
        phone.contacts_pending.insert("boris".into(), false);
        let (after, news) = phone.wanted_notes();
        assert!(news && !after.contains_key("boris"));
        pc.people.insert("vera".into(), person(&["7"], &[], true));
        pc.contacts_pending.insert("vera".into(), true);
        pc.adopt_notes(&after, &set(&[]));
        assert!(!pc.people["boris"].contact && pc.people["vera"].contact);
        assert!(pc.people["anna"].contact);
    }
}
