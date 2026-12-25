//! Всё, что приложение помнит между запусками, кроме самой переписки: один запечатанный файл.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use p2c_crypto::{Identity, PublicKey, Sealer};
use p2c_net::{Connection, Session};
use p2c_shared::{AudioSettings, StreamQuality};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::core::dm;
use crate::files;
use crate::keys::{self, Guard};
use crate::mail::Parcel;
use crate::model::{Contact, Profile, Server};

const FILE: &str = "vault.bin";
const LABEL: &str = "vault/1";

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    /// Подключённые базы в том порядке, в каком их добавляли.
    pub bases: Vec<Base>,
    /// До версии 0.2 база была одна и лежала здесь.
    #[serde(skip_serializing)]
    server: Option<String>,
    #[serde(skip_serializing)]
    session: Option<Session>,
    /// Свои ключи и знакомые у каждого аккаунта отдельные.
    pub accounts: BTreeMap<String, Account>,
    pub settings: Settings,
}

/// База Supabase и вход в неё.
#[derive(Clone, Serialize, Deserialize)]
pub struct Base {
    /// Адрес без протокола: он же имя базы внутри приложения.
    pub id: String,
    /// Как человек назвал её у себя.
    #[serde(default)]
    pub title: Option<String>,
    /// Код подключения.
    pub code: String,
    #[serde(default)]
    pub session: Option<Session>,
}

impl Saved {
    pub fn base(&self, id: &str) -> Option<&Base> {
        self.bases.iter().find(|base| base.id == id)
    }

    pub fn base_mut(&mut self, id: &str) -> Option<&mut Base> {
        self.bases.iter_mut().find(|base| base.id == id)
    }

    /// Переносит единственную базу из хранилища прежних версий.
    fn upgrade(&mut self) {
        let (code, session) = (self.server.take(), self.session.take());
        let Some(code) = code.filter(|_| self.bases.is_empty()) else { return };
        if let Ok(connection) = Connection::parse(&code) {
            let id = connection.host().to_owned();
            self.bases.push(Base { id, title: None, code, session });
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    pub me: Option<Profile>,
    private_key: String,
    public_key: String,
    pub device: Option<String>,
    pub people: BTreeMap<String, Person>,
    pub servers: Vec<Server>,
    pub chats: BTreeMap<String, Chat>,
    /// Знакомые, о которых серверу ещё не сказали: добавлен человек или убран.
    pub contacts_pending: BTreeMap<String, bool>,
    /// Сверялись ли знакомые с сервером хоть раз.
    pub contacts_synced: bool,
    /// Письма, которые ещё не все получили.
    pub outbox: Vec<Parcel>,
}

/// Человек, чьи ключи мы видели.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Person {
    pub username: String,
    pub name: String,
    /// Есть ли с ним личная переписка.
    pub contact: bool,
    pub blocked: bool,
    /// Незнакомый человек хочет написать и ждёт разрешения.
    pub asks: bool,
    /// Устройства и их ключи: запоминаются с первого раза, перемены видны.
    pub devices: BTreeMap<String, String>,
    pub trust: Trust,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    /// Код безопасности не сверяли.
    #[default]
    Unchecked,
    Verified,
    /// Сверяли, но с тех пор появилось новое устройство.
    Changed,
}

impl Person {
    pub fn keys(&self) -> Vec<PublicKey> {
        self.devices.values().filter_map(|key| PublicKey::parse(key).ok()).collect()
    }

    /// Запоминает устройства, о которых сказал сервер. `true` — у знакомого появилось новое.
    pub fn meet(&mut self, devices: BTreeMap<String, String>) -> bool {
        let known = !self.devices.is_empty();
        let fresh = devices.iter().any(|(id, key)| self.devices.get(id) != Some(key));
        self.devices = devices;
        if known && fresh && self.trust == Trust::Verified {
            self.trust = Trust::Changed;
        }
        known && fresh
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Chat {
    /// Имя файла с перепиской: случайное, чтобы по папке нельзя было понять, с кем вы говорите.
    pub file: String,
    pub unread: u32,
    pub last: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub audio: AudioSettings,
    pub camera: Option<String>,
    pub quality: StreamQuality,
    pub stream_sound: bool,
    pub notify: bool,
    /// Показывать ли текст сообщения в уведомлении.
    pub notify_text: bool,
    /// Компьютер: звенеть о входящем вызове и подсвечивать приложение.
    pub ring_sound: bool,
    pub ring_flash: bool,
    pub tray: bool,
    pub start_hidden: bool,
    pub auto_update: bool,
    /// Android: оставаться на связи, когда приложение закрыто.
    pub background: bool,
    pub volumes: BTreeMap<String, f32>,
    pub stream_volumes: BTreeMap<String, f32>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            audio: AudioSettings::default(),
            camera: None,
            quality: StreamQuality::default(),
            stream_sound: true,
            notify: true,
            notify_text: false,
            ring_sound: true,
            ring_flash: true,
            tray: true,
            start_hidden: true,
            auto_update: true,
            background: true,
            volumes: BTreeMap::new(),
            stream_volumes: BTreeMap::new(),
        }
    }
}

impl Account {
    /// Добавляет человека в знакомые или убирает; об этом узнают и другие свои устройства.
    pub fn set_contact(&mut self, user: &str, on: bool) {
        let person = self.people.entry(user.to_owned()).or_default();
        if person.contact != on {
            person.contact = on;
            person.asks = false;
            self.contacts_pending.insert(user.to_owned(), on);
        }
    }

    /// Приводит знакомых к тому, что помнит сервер. Свои несказанные перемены важнее.
    pub fn adopt_contacts(&mut self, known: Vec<Contact>) {
        let listed: BTreeSet<&String> = known.iter().map(|contact| &contact.profile.id).collect();
        for (id, person) in &mut self.people {
            if person.contact && !listed.contains(id) && !self.contacts_pending.contains_key(id) {
                person.contact = false;
            }
        }
        for Contact { profile, blocked, at } in known {
            let Profile { id, username, name } = profile;
            let removed = self.contacts_pending.get(&id) == Some(&false);
            let person = self.people.entry(id.clone()).or_default();
            (person.username, person.name, person.blocked) = (username, name, blocked);
            if !removed {
                person.contact = true;
                let chat = self.chats.entry(dm(&id)).or_default();
                chat.last = chat.last.max(at);
            }
        }
    }

    /// Ключ этого устройства; при первом входе придумывается.
    pub fn identity(&mut self) -> Result<Identity> {
        if self.private_key.is_empty() {
            let identity = Identity::generate()?;
            self.private_key = identity.private_text().to_string();
            self.public_key = identity.public.to_text();
        }
        Identity::restore(&self.private_key, &self.public_key)
    }
}

pub struct Store {
    path: PathBuf,
    sealer: Sealer,
    pub guard: Guard,
    saved: Mutex<Saved>,
}

impl Store {
    pub fn open(dir: &Path, guard: Guard) -> Result<Self> {
        files::folder(dir)?;
        let (sealer, guard) = keys::unlock(dir, guard)?;
        let path = dir.join(FILE);
        let mut saved: Saved = match files::read(&path)? {
            Some(sealed) => {
                let data = sealer.open(LABEL, &sealed).context("Хранилище не открывается")?;
                serde_json::from_slice(&data).context("Хранилище повреждено")?
            }
            None => Saved::default(),
        };
        saved.upgrade();
        Ok(Self { path, sealer, guard, saved: Mutex::new(saved) })
    }

    pub fn sealer(&self) -> Sealer {
        self.sealer.clone()
    }

    pub fn read<T>(&self, look: impl FnOnce(&Saved) -> T) -> T {
        look(&self.saved.lock())
    }

    /// Меняет и сразу сохраняет. Если записать не вышло, изменение остаётся в памяти.
    pub fn change<T>(&self, edit: impl FnOnce(&mut Saved) -> T) -> T {
        let mut saved = self.saved.lock();
        let result = edit(&mut saved);
        let write = || -> Result<()> {
            let data = zeroize::Zeroizing::new(serde_json::to_vec(&*saved)?);
            files::write(&self.path, &self.sealer.seal(LABEL, &data)?)
        };
        if let Err(error) = write() {
            tracing::error!("хранилище: {error:#}");
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn devices(list: &[(&str, &str)]) -> BTreeMap<String, String> {
        list.iter().map(|(id, key)| ((*id).into(), (*key).into())).collect()
    }

    #[test]
    fn new_device_of_a_verified_person_is_noticed() {
        let mut person = Person::default();
        assert!(!person.meet(devices(&[("1", "a")])), "первое знакомство — не перемена");
        assert!(!person.meet(devices(&[("1", "a")])));
        assert!(person.meet(devices(&[("1", "a"), ("2", "b")])));
        assert_eq!(person.trust, Trust::Unchecked);

        person.trust = Trust::Verified;
        assert!(!person.meet(devices(&[("1", "a")])), "устройство ушло — бояться нечего");
        assert_eq!(person.trust, Trust::Verified);
        assert!(person.meet(devices(&[("1", "подменили")])));
        assert_eq!(person.trust, Trust::Changed);
    }

    #[test]
    fn contacts_follow_the_server_but_own_changes_win() {
        let contact = |id: &str| Contact {
            profile: Profile { id: id.into(), username: id.into(), name: id.to_uppercase() },
            blocked: false,
            at: 5,
        };
        let mut account = Account::default();
        for user in ["old", "new", "gone"] {
            account.set_contact(user, true);
        }
        account.contacts_pending.clear();
        account.set_contact("fresh", true);
        account.set_contact("gone", false);
        account.adopt_contacts(vec![contact("old"), contact("gone"), contact("phone")]);
        let known = account.people.iter().filter(|(_, person)| person.contact);
        let known: Vec<&str> = known.map(|(id, _)| id.as_str()).collect();
        assert_eq!(known, ["fresh", "old", "phone"]);
        assert_eq!(account.people["phone"].name, "PHONE");
        assert_eq!(account.chats[&dm("phone")].last, 5);
        // Повторять серверу то, что он сам и рассказал, незачем.
        assert_eq!(account.contacts_pending.len(), 2);
    }

    #[test]
    fn the_only_base_of_an_old_vault_is_kept() {
        let code = Connection::new("https://old.supabase.co", "sb_publishable_x").unwrap().code();
        let old = serde_json::json!({ "server": code, "accounts": { "old.supabase.co/1": {} } });
        let mut saved: Saved = serde_json::from_value(old).unwrap();
        saved.upgrade();
        assert_eq!(saved.base("old.supabase.co").unwrap().code, code);
        // В новом виде хранилище читается так же, и база не раздваивается.
        let mut again: Saved =
            serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        again.upgrade();
        assert_eq!((again.bases.len(), again.accounts.len()), (1, 1));
    }

    #[test]
    fn vault_keeps_the_identity_and_hides_everything() {
        let dir = files::tests::folder();
        let store = Store::open(&dir, Guard::File).unwrap();
        let first = store.change(|saved| {
            let code = "p2call1.secret".to_owned();
            saved.bases.push(Base { id: "secret".into(), title: None, code, session: None });
            saved.accounts.entry("me".into()).or_default().identity().unwrap().public
        });
        drop(store);

        let store = Store::open(&dir, Guard::File).unwrap();
        assert_eq!(
            store.read(|saved| saved.base("secret").unwrap().code.clone()),
            "p2call1.secret"
        );
        let again = store.change(|s| s.accounts.get_mut("me").unwrap().identity().unwrap().public);
        assert_eq!(first, again);
        let raw = std::fs::read(dir.join(FILE)).unwrap();
        assert!(!raw.windows(6).any(|part| part == b"secret"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
