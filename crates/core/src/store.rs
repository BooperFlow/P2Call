//! Всё, что приложение помнит между запусками, кроме самой переписки: один запечатанный файл.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};
use p2c_crypto::{Identity, PublicKey, Sealer, digest, encode};
use p2c_net::{Connection, Session};
use p2c_shared::{AudioSettings, StreamQuality};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::core::dm;
use crate::crest::Crest;
use crate::face::Worn;
use crate::files;
use crate::halls::Keyring;
use crate::keys::{self, Change, Guard, OldKey, Opened};
use crate::mail::Parcel;
use crate::model::{Contact, Profile, Server};
use crate::notebook::Book;
use crate::open::{Circle, OPEN};
use crate::road::MediaServer;
use crate::seals::Seal;

const FILE: &str = "vault.bin";
const LABEL: &str = "vault/1";
/// То же хранилище под новым ключом, пока он не вступил в силу.
const NEXT: &str = "vault.next";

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
    /// Прежние ключи хранилища, пока не всё перепечатано новым.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) old_keys: Vec<OldKey>,
    /// Жизнь без аккаунта; пусто — человек её не заводил.
    pub open: Option<Open>,
}

/// То, что нужно без аккаунта сверх обычного [`Account`]: он лежит среди остальных.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Open {
    /// Секрет, по которому встречаются устройства с одним и тем же ключом.
    pub own: String,
    /// Номер этой установки: в резервную копию он не попадает.
    pub install: String,
    /// С какого времени ключ работает здесь: из двух устройств остаётся то, где он позже.
    pub since: i64,
    /// Ключ сейчас работает на другом устройстве, а здесь остановлен.
    pub paused: bool,
    /// Свой список узлов; пусто — обычный.
    pub nodes: Option<Vec<String>>,
    /// Когда сделали последнюю копию и менялись ли с тех пор друзья.
    pub backup: Option<i64>,
    pub unsaved: bool,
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

    /// Переносит то, что прежние версии хранили иначе.
    fn upgrade(&mut self) {
        for account in self.accounts.values_mut().filter(|account| account.before_privacy) {
            // Прежним серверам всё остаётся как было, а о новых уже спросим.
            let known = account.servers.iter().map(|server| (server.id.clone(), true));
            account.shown_to = known.collect();
            account.before_privacy = false;
        }
        self.accounts.values_mut().for_each(Account::drop_stale_seals);
        // Без аккаунта ключ узнают один раз, при знакомстве, и сменить его никто не может.
        let bases = self.accounts.iter_mut().filter(|(id, _)| *id != OPEN);
        bases.flat_map(|(_, account)| account.people.values_mut()).for_each(Person::carry_over);
        let (code, session) = (self.server.take(), self.session.take());
        let Some(code) = code.filter(|_| self.bases.is_empty()) else { return };
        if let Ok(connection) = Connection::parse(&code) {
            let id = connection.id();
            self.bases.push(Base { id, title: None, code, session });
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    pub me: Option<Profile>,
    pub(crate) private_key: String,
    pub(crate) public_key: String,
    pub device: Option<String>,
    /// Сервер знает не пароль, а то, что из него вычислено.
    pub hidden_password: bool,
    pub people: BTreeMap<String, Person>,
    pub servers: Vec<Server>,
    pub chats: BTreeMap<String, Chat>,
    /// Знакомые, о которых серверу ещё не сказали: добавлен человек или убран.
    pub contacts_pending: BTreeMap<String, bool>,
    /// Сверялись ли знакомые с сервером хоть раз.
    pub contacts_synced: bool,
    /// Список знакомых, закрытый от базы паролем.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) book: Option<Book>,
    /// Письма, которые ещё не все получили.
    pub outbox: Vec<Parcel>,
    /// Фото и файлы из переписки, по номерам их сообщений.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<Uuid, Held>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaServer>,
    /// Своя внешность и то, какую из них видело каждое чужое устройство.
    #[serde(skip_serializing_if = "Worn::is_plain")]
    pub(crate) worn: Worn,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) shown: BTreeMap<String, i64>,
    /// О каких своих устройствах уже рассказали каждому чужому.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) vouched: BTreeMap<String, String>,
    /// Сменные секреты с каждым чужим устройством.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) seals: BTreeMap<String, Vec<Seal>>,
    /// Ключи серверов, которых база не знает.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) halls: BTreeMap<String, Keyring>,
    /// Ключи, которые ещё не нашли своего сервера.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) brought: Vec<String>,
    /// Серверы, которые мы знали ещё без ключа: первый ключ им пришлёт владелец.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) legacy: BTreeSet<String>,
    /// Под каким именем лежат чужие письма, которые мы везём.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) carry: Option<Uuid>,
    /// Группы без базы. Серверами они становятся в [`Account::servers`].
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) circles: BTreeMap<String, Circle>,
    /// Картинки серверов.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) crests: BTreeMap<String, Crest>,
    /// Серверы, про которые человек решил, видеть ли их участникам наш сетевой адрес.
    pub(crate) shown_to: BTreeMap<String, bool>,
    /// Хранилище из версии до 0.7: там адрес видели участники всех серверов.
    #[serde(default = "yes")]
    pub(crate) before_privacy: bool,
}

fn yes() -> bool {
    true
}

/// Файл из переписки: где он лежит или у кого его просить.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Held {
    pub chat: String,
    pub size: u64,
    /// Фото лежит запечатанным рядом с перепиской, а не в папке человека.
    pub photo: bool,
    /// Весь ли он здесь.
    pub whole: bool,
    /// Куда сохранён или сохраняется; у фото пусто.
    pub place: String,
    /// Убирать ли из него скрытые данные, пока отдаём.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub scrub: bool,
    /// Когда файл меняли: изменённый под прежним именем не отдаём.
    pub changed: Option<i64>,
    /// Человек и устройство, которые его прислали.
    pub from: Option<(String, String)>,
    pub paused: bool,
    pub lost: bool,
}

impl Held {
    /// Пора ли его получать: фото — сразу, остальное — когда человек выбрал место.
    pub fn wanted(&self) -> bool {
        let chosen = self.photo || !self.place.is_empty();
        !self.whole && !self.paused && !self.lost && chosen
    }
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
    /// Устройства и их ключи, которым можно писать и звонить.
    pub devices: BTreeMap<String, String>,
    /// Устройства, о которых сказал только сервер: им ничего не уходит, и от них ничего не
    /// принимается, пока человек не согласится или за них не поручится уже известное устройство.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub strangers: BTreeMap<String, String>,
    /// Ключи, которым поверили. Кого убрали из списка, того забываем: отвязанное устройство могло
    /// попасть в чужие руки, и, вернувшись, оно спросит заново.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub sure: BTreeSet<String>,
    /// Видели ли устройства этого человека: с первого раза им верят, дальше уже нет.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub listed: bool,
    pub trust: Trust,
    /// Друг без аккаунта: общий секрет для места встречи и узлы, которые он слушает.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub secret: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<String>,
    #[serde(skip_serializing_if = "Worn::is_plain")]
    pub(crate) worn: Worn,
    /// Не показывать этому человеку свой сетевой адрес.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// Соединялись ли с ним хоть раз. Такой человек нас знает и, вернувшись, скажет об этом сам.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub met: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    /// Код безопасности не сверяли.
    #[default]
    Unchecked,
    Verified,
    /// Появилось новое устройство, и его ещё не подтвердили.
    Changed,
}

/// Столько ключей одного человека помним: устройств у людей немного.
const MAX_KEYS: usize = 64;

impl Person {
    /// Все ключи, о которых говорит сервер, вместе с неподтверждёнными: их и сверяют кодом.
    pub fn keys(&self) -> Vec<PublicKey> {
        let all = self.devices.values().chain(self.strangers.values());
        all.filter_map(|key| PublicKey::parse(key).ok()).collect()
    }

    /// Что показать человеку: сверен ли код и не появилось ли незнакомых устройств.
    pub fn standing(&self) -> Trust {
        if self.strangers.is_empty() { self.trust } else { Trust::Changed }
    }

    /// Запоминает устройства, о которых сказал сервер. `true` — появилось незнакомое.
    /// Соседям по серверу верим и дальше: кто на нём состоит, всё равно решает его база.
    pub fn meet(&mut self, devices: BTreeMap<String, String>) -> bool {
        if !self.contact && self.trust == Trust::Unchecked && self.strangers.is_empty() {
            self.listed |= !devices.is_empty();
            self.sure = devices.values().cloned().collect();
            self.devices = devices;
            return false;
        }
        if !self.listed && !devices.is_empty() {
            self.sure.extend(devices.values().cloned());
        }
        self.sort_out(devices)
    }

    /// Ключ подтверждён мимо сервера: кодом друга. Остальные устройства ждут, что за них поручится
    /// это.
    pub fn prove(&mut self, key: &str) {
        let mut devices = std::mem::take(&mut self.devices);
        devices.append(&mut self.strangers.clone());
        if !self.contact {
            // Кому верили просто так, пока не были знакомы, тем верить больше незачем.
            self.sure.clear();
        }
        self.sure.insert(key.to_owned());
        self.trust = Trust::Verified;
        self.sort_out(devices);
    }

    /// То же о себе. Своим без вопросов бывает только это устройство: про остальные, даже
    /// увиденные впервые, решает человек.
    pub fn meet_own(&mut self, devices: BTreeMap<String, String>, own: &str) -> bool {
        self.sure.insert(own.to_owned());
        self.sort_out(devices)
    }

    fn sort_out(&mut self, devices: BTreeMap<String, String>) -> bool {
        self.listed |= !devices.is_empty();
        self.sure.retain(|key| devices.values().any(|listed| listed == key));
        let (known, strangers) = devices.into_iter().partition(|(_, key)| self.sure.contains(key));
        let before = std::mem::replace(&mut self.strangers, strangers);
        self.devices = known;
        self.strangers.values().any(|key| !before.values().any(|known| known == key))
    }

    /// Человек согласился с новыми устройствами.
    pub fn accept(&mut self) {
        self.sure.extend(self.strangers.values().cloned());
        self.devices.append(&mut self.strangers);
    }

    /// За ключи поручилось известное устройство того же человека. `true` — кого-то признали.
    pub fn vouch(&mut self, keys: impl IntoIterator<Item = String>) -> bool {
        for key in keys {
            if self.sure.len() < MAX_KEYS {
                self.sure.insert(key);
            }
        }
        let before = self.devices.len();
        let sure = |key: &String| self.sure.contains(key);
        let (known, strangers) =
            std::mem::take(&mut self.strangers).into_iter().partition(|(_, key)| sure(key));
        self.strangers = strangers;
        self.devices.extend::<BTreeMap<_, _>>(known);
        self.devices.len() > before
    }

    /// Устройства, которые знала прежняя версия: признанные остаются признанными.
    fn carry_over(&mut self) {
        if self.listed || self.devices.is_empty() {
            return;
        }
        self.listed = true;
        if self.trust == Trust::Changed {
            self.trust = Trust::Unchecked;
            self.strangers = std::mem::take(&mut self.devices);
        } else {
            self.sure = self.devices.values().cloned().collect();
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Chat {
    /// Имя файла с перепиской: случайное, чтобы по папке нельзя было понять, с кем вы говорите.
    pub file: String,
    pub unread: u32,
    pub last: i64,
    /// Через сколько секунд удалять новые сообщения; ноль — никогда.
    pub timer: u32,
    /// Когда срок выбрали: из двух выбранных разом остаётся поздний.
    pub timer_at: i64,
    /// Когда истечёт ближайшее сообщение.
    pub until: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub audio: AudioSettings,
    pub camera: Option<String>,
    pub quality: StreamQuality,
    pub stream_sound: bool,
    /// Распаковывать чужие стримы видеокартой прямо на странице, если она умеет.
    pub light_streams: bool,
    /// Android: стрим остаётся в окошке, когда приложение сворачивают.
    pub float_streams: bool,
    /// Чем сжимать видео: номер видеокарты, `software` или ничего — решает приложение.
    pub encoder: String,
    /// Никому не показывать свой сетевой адрес, даже знакомым.
    pub hide_address: bool,
    /// Доставлять сообщения через других: и отдавать им свои, и возить чужие.
    pub carry: bool,
    /// Соединяться ли напрямую с незнакомыми людьми своих баз, чтобы передавать письма; пусто —
    /// человека ещё не спросили.
    pub strangers: Option<bool>,
    /// Через сколько минут без дела закрыться паролем; ноль — никогда.
    pub lock_after: u32,
    /// Не давать снимать экран приложения: Windows и Android.
    pub hide_screen: bool,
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
    pub design: Design,
    pub cues: Cues,
    pub nav: Nav,
    pub overlay: Overlay,
}

/// Кто в разговоре — поверх других программ.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Overlay {
    pub on: bool,
    pub corner: Corner,
    /// Только те, кто сейчас говорит.
    pub talking: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// Какие действия озвучивать.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cues {
    /// От нуля до единицы; ноль — без звуков.
    pub volume: f32,
    pub message: bool,
    /// Кто-то вошёл в разговор или вышел из него, в том числе мы.
    pub people: bool,
    /// Свой микрофон и звук.
    pub own: bool,
    pub stream: bool,
}

impl Default for Cues {
    fn default() -> Self {
        Self { volume: 0.6, message: true, people: true, own: true, stream: true }
    }
}

/// Как человек разложил список слева. Имена выбирает интерфейс.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Nav {
    /// Строки, которые свёрнуты не так, как обычно.
    pub folded: BTreeSet<String>,
    /// Закреплённые разговоры по порядку.
    pub pinned: Vec<String>,
    /// О чём человек просил больше не напоминать.
    pub quiet: BTreeSet<String>,
}

/// Как выглядит само приложение. Значения выбирает интерфейс, незнакомые он пропускает.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Design {
    /// `system`, `dark`, `light`, `black` или номер своей темы.
    pub theme: String,
    pub accent: String,
    /// Размер букв в процентах.
    pub size: u16,
    /// Сообщения и списки плотнее.
    pub dense: bool,
    /// Сообщения облачками, а не лентой.
    pub bubbles: bool,
    /// Узор позади переписки из версий до 0.9; новее — `paper`.
    pub wall: String,
    /// Фон переписки и свои фоны отдельных разговоров.
    pub paper: Option<Paper>,
    pub papers: BTreeMap<String, Paper>,
    /// Фон виден и под списками.
    pub spread: bool,
    pub font: String,
    /// Размер букв в сообщениях, в процентах от остальных.
    pub text: u16,
    /// Скругление и прозрачность облачков.
    pub radius: u8,
    pub clear: u8,
    /// Свои сообщения справа.
    pub sides: bool,
    pub faces: bool,
    /// Имена разного цвета.
    pub names: bool,
    /// Аватарки квадратные.
    pub square: bool,
    /// Темы, которые человек собрал сам.
    pub own: Vec<Palette>,
}

/// Что позади переписки.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Paper {
    /// Пусто — цвет темы, `color` — свои цвета, `picture` — картинка.
    pub kind: String,
    pub colors: Vec<String>,
    pub pattern: String,
    /// Насколько заметен узор, в процентах.
    pub strength: u8,
    pub picture: Option<Uuid>,
    pub dim: u8,
    pub blur: u8,
    pub tile: bool,
    /// Какая часть картинки видна, когда она не помещается, в процентах.
    pub x: u8,
    pub y: u8,
}

impl Default for Paper {
    fn default() -> Self {
        Self {
            kind: String::new(),
            colors: Vec::new(),
            pattern: String::new(),
            strength: 50,
            picture: None,
            dim: 0,
            blur: 0,
            tile: false,
            x: 50,
            y: 50,
        }
    }
}

/// Своя тема: три цвета, остальные интерфейс выводит из них.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Palette {
    pub id: String,
    pub name: String,
    pub ground: String,
    pub text: String,
    pub accent: String,
    /// Цвета, которые человек поменял сам.
    pub more: BTreeMap<String, String>,
}

impl Default for Design {
    fn default() -> Self {
        Self {
            theme: "system".to_owned(),
            accent: "mint".to_owned(),
            size: 100,
            dense: false,
            bubbles: false,
            wall: String::new(),
            paper: None,
            papers: BTreeMap::new(),
            spread: false,
            font: String::new(),
            text: 100,
            radius: 14,
            clear: 0,
            sides: false,
            faces: true,
            names: false,
            square: false,
            own: Vec::new(),
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            audio: AudioSettings::default(),
            camera: None,
            quality: StreamQuality::default(),
            stream_sound: true,
            light_streams: true,
            float_streams: true,
            encoder: String::new(),
            hide_address: false,
            carry: true,
            strangers: None,
            lock_after: 0,
            hide_screen: false,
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
            design: Design::default(),
            cues: Cues::default(),
            nav: Nav::default(),
            overlay: Overlay::default(),
        }
    }
}

impl Account {
    /// Отпечаток списка своих устройств; пусто — устройство одно, и ручаться не за кого.
    pub(crate) fn voucher(&self, user: &str) -> Option<String> {
        let me = self.people.get(user).filter(|me| me.devices.len() > 1)?;
        let mut keys: Vec<&str> = me.devices.values().map(String::as_str).collect();
        keys.sort_unstable();
        Some(encode(&digest(keys.concat().as_bytes())[..8]))
    }

    /// Можно ли раскрыть человеку свой сетевой адрес. Знакомым — да, если не решили иначе, а
    /// соседям по серверу — только когда это разрешили для всего сервера.
    pub fn shows_address(&self, user: &str) -> bool {
        let Some(person) = self.people.get(user).filter(|one| !one.blocked && !one.hidden) else {
            return false;
        };
        let shown = |server: &&Server| self.shown_to.get(&server.id) == Some(&true);
        let mut members = self.servers.iter().filter(shown).flat_map(|server| &server.members);
        person.contact || members.any(|member| member.id == user)
    }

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
            let Profile { id, username, name, .. } = profile;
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
    /// Нужен ли пароль при запуске.
    pub locked: AtomicBool,
    saved: Mutex<Saved>,
}

impl Store {
    pub fn open(dir: &Path, guard: Guard, password: Option<&str>) -> Result<Self> {
        files::folder(dir)?;
        let Opened { sealer, guard, locked } = keys::unlock(dir, guard, password)?;
        let path = dir.join(FILE);
        // Рядом лежит хранилище под новым ключом, если смену ключа оборвали на полпути. Какое из
        // двух настоящее, решает ключ.
        let next = dir.join(NEXT);
        let mut data = files::read(&path)?.map(|sealed| sealer.open(LABEL, &sealed));
        if let Some(sealed) = files::read(&next)? {
            match sealer.open(LABEL, &sealed) {
                Ok(fresh) if !matches!(data, Some(Ok(_))) => {
                    std::fs::rename(&next, &path)?;
                    data = Some(Ok(fresh));
                }
                _ => std::fs::remove_file(&next)?,
            }
        }
        let mut saved: Saved = match data.transpose().context("Хранилище не открывается")?
        {
            Some(data) => serde_json::from_slice(&data).context("Хранилище повреждено")?,
            None => Saved::default(),
        };
        for old in &saved.old_keys {
            sealer.remember(&*old.key()?);
        }
        saved.upgrade();
        Ok(Self { path, sealer, guard, locked: locked.into(), saved: Mutex::new(saved) })
    }

    /// Переходит на новый ключ. Обрыв в любой миг оставит хранилище, которое открывается.
    pub fn rekey(&self, dir: &Path, change: &Change) -> Result<()> {
        let mut saved = self.saved.lock();
        let before = change.old.key()?;
        saved.old_keys.push(change.old.clone());
        let next = dir.join(NEXT);
        let turn = || -> Result<Vec<u8>> {
            let data = zeroize::Zeroizing::new(serde_json::to_vec(&*saved)?);
            let sealed = Sealer::new(&change.key).seal(LABEL, &data)?;
            files::write(&next, &sealed)?;
            change.commit(dir)?;
            Ok(sealed)
        };
        match turn() {
            Ok(sealed) => {
                self.sealer.renew(&before, &change.key);
                if std::fs::rename(&next, &self.path).is_err() {
                    files::write(&self.path, &sealed)?;
                    let _ = std::fs::remove_file(&next);
                }
                Ok(())
            }
            Err(error) => {
                saved.old_keys.pop();
                let _ = std::fs::remove_file(&next);
                Err(error)
            }
        }
    }

    /// Прежними ключами `count` первых смен больше ничего не запечатано.
    pub fn drop_old_keys(&self, count: usize) {
        let old: Vec<OldKey> = self.change(|saved| saved.old_keys.drain(..count).collect());
        for old in old {
            if let Ok(key) = old.key() {
                self.sealer.forget(&key);
            }
            old.destroy();
        }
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
    fn only_this_device_is_ours_without_a_question() {
        let mut me = Person::default();
        assert!(!me.meet_own(devices(&[("pc", "a")]), "a"), "первый вход в новый аккаунт");
        assert!(!me.meet_own(devices(&[("pc2", "a")]), "a"), "вошли здесь же заново");
        assert_eq!(me.standing(), Trust::Unchecked);
        assert!(me.meet_own(devices(&[("pc2", "a"), ("phone", "b")]), "a"), "а это кто-то другой");
        assert_eq!(me.standing(), Trust::Changed);
        assert_eq!(me.devices, devices(&[("pc2", "a")]), "ему ничего не уходит");
        assert!(!me.meet_own(devices(&[("pc2", "a"), ("phone", "b")]), "a"), "об этом уже сказали");
        me.accept();
        assert_eq!((me.standing(), me.devices.len()), (Trust::Unchecked, 2));

        // На новом устройстве список тоже пришёл с сервера, и верить ему рано.
        let mut phone = Person::default();
        assert!(phone.meet_own(devices(&[("pc2", "a"), ("phone", "b")]), "b"));
        assert_eq!(phone.strangers, devices(&[("pc2", "a")]));
    }

    #[test]
    fn new_device_of_a_friend_gets_nothing_until_accepted() {
        let mut person = Person { contact: true, ..Person::default() };
        assert!(!person.meet(devices(&[("1", "a")])), "первому знакомству верим");
        assert!(!person.meet(devices(&[("1", "a")])));
        assert!(person.meet(devices(&[("1", "a"), ("2", "b")])));
        assert_eq!((person.standing(), person.trust), (Trust::Changed, Trust::Unchecked));
        assert_eq!(person.devices, devices(&[("1", "a")]), "прежнее устройство работает дальше");
        assert_eq!(person.keys().len(), 0, "ненастоящие ключи в код не попадают");

        // Устройство осталось тем же, хотя номер у него новый, а незнакомое ушло.
        assert!(!person.meet(devices(&[("4", "a")])));
        assert_eq!(person.standing(), Trust::Unchecked);
        // Пустой список не повод знакомиться с начала.
        assert!(!person.meet(devices(&[])));
        assert!(person.meet(devices(&[("3", "подменили")])));
        assert!(person.devices.is_empty());
        // Отвязанное устройство вернулось: в чьих оно руках, неизвестно.
        assert!(person.meet(devices(&[("4", "a")])));
        person.accept();

        person.trust = Trust::Verified;
        assert!(person.meet(devices(&[("4", "a"), ("5", "c")])));
        assert!(!person.vouch(["x".to_owned()]), "поручились за кого-то другого");
        assert!(person.vouch(["c".to_owned()]));
        assert_eq!((person.standing(), person.devices.len()), (Trust::Verified, 2));
    }

    #[test]
    fn neighbours_are_pinned_only_after_becoming_friends() {
        let mut person = Person::default();
        person.meet(devices(&[("1", "a")]));
        assert!(!person.meet(devices(&[("2", "b")])));
        assert_eq!(person.devices, devices(&[("2", "b")]));
        person.contact = true;
        assert!(person.meet(devices(&[("2", "b"), ("3", "c")])));
        // Убрали из друзей, а вопрос остался: молча его не снимаем.
        person.contact = false;
        assert!(!person.meet(devices(&[("2", "b"), ("3", "c")])));
        assert_eq!(person.standing(), Trust::Changed);
    }

    #[test]
    fn devices_known_to_an_older_version_stay_known() {
        let person = |trust| Person { devices: devices(&[("1", "a")]), trust, ..Person::default() };
        let mut saved = Saved::default();
        let account = saved.accounts.entry("base/me".to_owned()).or_default();
        account.people.insert("known".into(), person(Trust::Verified));
        account.people.insert("doubted".into(), person(Trust::Changed));
        let open = saved.accounts.entry(OPEN.to_owned()).or_default();
        open.people.insert("friend".into(), person(Trust::Verified));
        (0..2).for_each(|_| saved.upgrade());
        let people = &saved.accounts["base/me"].people;
        assert_eq!(people["known"].standing(), Trust::Verified);
        assert!(people["known"].sure.contains("a"));
        assert_eq!(people["doubted"].standing(), Trust::Changed);
        assert!(people["doubted"].devices.is_empty(), "прежний вопрос ещё не решён");
        assert!(!saved.accounts[OPEN].people["friend"].listed);
    }

    #[test]
    fn contacts_follow_the_server_but_own_changes_win() {
        let contact = |id: &str| Contact {
            profile: Profile {
                id: id.into(),
                username: id.into(),
                name: id.to_uppercase(),
                ..Profile::default()
            },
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
    fn address_is_shown_only_to_those_who_were_allowed() {
        let member = |id: &str| Profile { id: id.to_owned(), ..Profile::default() };
        let server = |id: &str, members| Server {
            id: id.to_owned(),
            members,
            ..serde_json::from_value(serde_json::json!({
                "id": "", "name": "", "owner": "", "invite": "", "channels": [], "members": [],
            }))
            .unwrap()
        };
        let servers = vec![server("s1", vec![member("a")]), server("s2", vec![member("b")])];
        let mut account = Account { servers, ..Account::default() };
        for user in ["a", "b", "friend"] {
            account.people.entry(user.to_owned()).or_default();
        }
        account.set_contact("friend", true);
        let shown = |account: &Account| {
            ["a", "b", "friend", "stranger"].map(|user| account.shows_address(user))
        };
        assert_eq!(shown(&account), [false, false, true, false]);
        account.shown_to.insert("s1".to_owned(), true);
        account.shown_to.insert("s2".to_owned(), false);
        assert_eq!(shown(&account), [true, false, true, false]);
        account.people.get_mut("friend").unwrap().hidden = true;
        account.people.get_mut("a").unwrap().blocked = true;
        assert_eq!(shown(&account), [false; 4]);
    }

    #[test]
    fn vault_keeps_the_identity_and_hides_everything() {
        let dir = files::tests::folder();
        let store = Store::open(&dir, Guard::File, None).unwrap();
        let first = store.change(|saved| {
            let code = "p2call1.secret".to_owned();
            saved.bases.push(Base { id: "secret".into(), title: None, code, session: None });
            saved.accounts.entry("me".into()).or_default().identity().unwrap().public
        });
        drop(store);

        let store = Store::open(&dir, Guard::File, None).unwrap();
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

    /// Хранилище в том виде, в каком его писала версия 0.3.0.
    #[test]
    fn a_vault_of_the_last_version_opens_without_losses() {
        let dir = files::tests::folder();
        let store = Store::open(&dir, Guard::File, None).unwrap();
        let identity = Identity::generate().unwrap();
        let person = serde_json::json!({
            "username": "boris", "name": "Борис", "contact": true, "blocked": false, "asks": false,
            "devices": { "d1": "key" }, "trust": "verified",
        });
        let letter = serde_json::json!({
            "id": "6f0b0d0e-7a53-4b86-9f0a-1d5a2a9f7f11", "at": 5, "channel": null,
            "letter": { "kind": "text", "text": "жду" }, "to": ["u2"], "done": [],
        });
        let account = serde_json::json!({
            "me": { "id": "u1", "username": "anna", "name": "Анна" },
            "private_key": *identity.private_text(), "public_key": identity.public.to_text(),
            "device": "d0", "people": { "u2": person }, "servers": [{
                "id": "s1", "name": "Дом", "owner": "u1", "invite": "i", "channels": [],
                "members": [],
            }],
            "chats": { "dm:u2": { "file": "f", "unread": 3, "last": 7 } },
            "contacts_pending": {}, "contacts_synced": true, "outbox": [letter],
        });
        let base =
            serde_json::json!({ "id": "b.example", "title": "Дом", "code": "c", "session": null });
        let old = serde_json::json!({
            "bases": [base], "accounts": { "b.example/u1": account },
            "settings": { "ring_sound": false, "volumes": { "u2": 0.5 } },
        });
        let sealed = store.sealer.seal(LABEL, &serde_json::to_vec(&old).unwrap()).unwrap();
        files::write(&dir.join(FILE), &sealed).unwrap();
        drop(store);

        // Открыли, записали уже новой версией и открыли ещё раз.
        for _ in 0..2 {
            let store = Store::open(&dir, Guard::File, None).unwrap();
            store.change(|saved| {
                assert!(saved.open.is_none(), "без аккаунта никто не просил");
                assert_eq!(saved.base("b.example").unwrap().title.as_deref(), Some("Дом"));
                assert!(!saved.settings.ring_sound && saved.settings.volumes["u2"] == 0.5);
                let account = saved.accounts.get_mut("b.example/u1").unwrap();
                assert!(account.identity().unwrap().public == identity.public);
                let person = &account.people["u2"];
                assert!(person.contact && person.trust == Trust::Verified);
                assert!(account.shown_to["s1"], "прежним серверам всё остаётся как было");
                assert_eq!((person.devices.len(), account.outbox.len()), (1, 1));
                assert_eq!((account.chats["dm:u2"].unread, account.chats["dm:u2"].last), (3, 7));
            });
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_broken_change_of_the_key_loses_nothing() {
        let title = |store: &Store| store.read(|saved| saved.bases[0].id.clone());
        let base =
            |id: &str| Base { id: id.to_owned(), title: None, code: String::new(), session: None };
        for commit in [false, true] {
            let dir = files::tests::folder();
            let store = Store::open(&dir, Guard::File, None).unwrap();
            store.change(|saved| saved.bases.push(base("a")));
            // Приложение остановили после записи нового хранилища: до смены ключа или сразу после.
            let change = keys::change(&dir, None, "первый пароль").unwrap();
            let mut data = store.read(|saved| serde_json::to_value(saved).unwrap());
            data["old_keys"] = serde_json::json!([change.old]);
            let sealed = Sealer::new(&change.key).seal(LABEL, data.to_string().as_bytes()).unwrap();
            files::write(&dir.join(NEXT), &sealed).unwrap();
            if commit {
                change.commit(&dir).unwrap();
            }
            let store = Store::open(&dir, Guard::File, commit.then_some("первый пароль")).unwrap();
            assert_eq!(title(&store), "a");
            assert_eq!(store.read(|saved| saved.old_keys.len()), usize::from(commit));
            assert!(!dir.join(NEXT).exists());
            std::fs::remove_dir_all(dir).unwrap();
        }

        let dir = files::tests::folder();
        let store = Store::open(&dir, Guard::File, None).unwrap();
        store.change(|saved| saved.bases.push(base("b")));
        let photo = store.sealer().seal("photo", b"1").unwrap();
        store.rekey(&dir, &keys::change(&dir, None, "первый пароль").unwrap()).unwrap();
        let again = Store::open(&dir, Guard::File, Some("первый пароль")).unwrap();
        assert_eq!(
            (title(&again).as_str(), again.sealer().open("photo", &photo).unwrap()),
            ("b", b"1".to_vec())
        );
        again.drop_old_keys(1);
        assert!(again.sealer().open("photo", &photo).is_err());
        let last = Store::open(&dir, Guard::File, Some("первый пароль")).unwrap();
        assert_eq!((title(&last).as_str(), last.read(|saved| saved.old_keys.len())), ("b", 0));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
