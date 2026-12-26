//! Внешность людей: аватарка, цвет и строка о себе.
//!
//! Ходит только внутри прямых соединений: серверу её не показывают, а от него — не принимают.
//! Поэтому базе знать о ней нечего, а картинку не подменит даже тот, кто ею владеет.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use p2c_crypto::{PublicKey, decode, encode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::core::{Core, Online, now};
use crate::files;
use crate::model::Look;
use crate::shelf::picture;
use crate::store::{Account, Person};

/// Интерфейс сжимает картинку до 256×256 и двадцати килобайт. Тяжёлой не место ни в одном
/// сообщении, которым она едет, ни на устройствах у всех знакомых.
const MAX_FACE: usize = 24_000;
const MAX_SIDE: u32 = 512;
const MAX_ABOUT: usize = 120;
const TINTS: u8 = 8;
/// Скольким устройствам за раз показать новую аватарку, если соединения с ними нет.
const OFFERS: usize = 50;

/// Внешность вместе с тем, где лежит картинка.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Worn {
    #[serde(flatten)]
    pub look: Look,
    /// Имя придумываем сами: имени из сети в пути к файлу делать нечего.
    pub place: Option<Uuid>,
}

impl Worn {
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }
}

impl Look {
    /// Чужое и своё проверяем одинаково.
    fn neat(mut self) -> Self {
        let odd = |letter: &char| {
            letter.is_control()
                || matches!(letter, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}')
        };
        let about: String = self.about.chars().filter(|l| !odd(l)).take(MAX_ABOUT).collect();
        self.about = about.trim().to_owned();
        self.tint = self.tint.filter(|tint| *tint < TINTS);
        self
    }
}

pub(crate) fn check(data: &[u8]) -> Result<()> {
    let size = picture(data).context("Это не картинка")?;
    if data.len() > MAX_FACE || size.iter().any(|side| *side > MAX_SIDE) {
        bail!("Картинка слишком большая");
    }
    Ok(())
}

/// Что говорят о внешности внутри соединения.
#[derive(Serialize, Deserialize)]
struct Word {
    t: String,
    /// Как выглядит говорящий.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    look: Option<Look>,
    /// Картинка целиком: только в ответ на просьбу.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<String>,
    /// Какую внешность собеседника говорящий уже знает.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seen: Option<i64>,
    /// Просьба прислать картинку.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    want: Option<i64>,
}

impl Default for Word {
    fn default() -> Self {
        Self { t: "look".to_owned(), look: None, data: None, seen: None, want: None }
    }
}

/// О чём уже договорились по этому соединению.
#[derive(Default)]
pub(crate) struct Fitting {
    asked: Option<i64>,
    gave: Option<i64>,
    /// Отпечатки картинок серверов, которые уже отдали.
    pub crests: BTreeSet<String>,
}

impl Core {
    fn face_path(&self, place: Uuid) -> PathBuf {
        self.options.dir.join("faces").join(format!("{}.bin", place.simple()))
    }

    pub(crate) fn keep_face(&self, data: &[u8]) -> Result<Uuid> {
        let place = Uuid::new_v4();
        let path = self.face_path(place);
        files::folder(path.parent().expect("папка задана выше"))?;
        let sealed = self.vault()?.store.sealer().seal(&format!("face/{place}"), data)?;
        files::write(&path, &sealed)?;
        Ok(place)
    }

    pub(crate) fn erase_face(&self, place: Option<Uuid>) {
        if let Some(place) = place {
            let _ = std::fs::remove_file(self.face_path(place));
        }
    }

    /// Аккаунта больше нет: лица знакомых тоже ни к чему.
    pub(crate) fn erase_faces(&self, account: &Account) {
        let people = account.people.values().map(|person| &person.worn);
        people.chain([&account.worn]).for_each(|worn| self.erase_face(worn.place));
        account.crests.values().for_each(|one| self.erase_face(Some(one.place)));
    }

    fn worn(&self, online: &Online, user: &str) -> Worn {
        self.account(online, |account| {
            if user == online.user {
                return account.worn.clone();
            }
            account.people.get(user).map(|person| person.worn.clone()).unwrap_or_default()
        })
    }

    /// Аватарка человека; ошибка — её нет.
    pub fn face(&self, base: &str, user: &str) -> Result<Vec<u8>> {
        let place = self.worn(&*self.online(base)?, user).place;
        self.open_face(place.context("аватарки нет")?)
    }

    pub(crate) fn open_face(&self, place: Uuid) -> Result<Vec<u8>> {
        let sealed = files::read(&self.face_path(place))?.context("аватарка потерялась")?;
        self.vault()?.store.sealer().open(&format!("face/{place}"), &sealed)
    }

    /// Меняет свою аватарку; `None` убирает её.
    pub fn set_face(self: &Arc<Self>, base: &str, data: Option<Vec<u8>>) -> Result<()> {
        let online = self.online(base)?;
        let place = match &data {
            Some(data) => {
                check(data)?;
                Some(self.keep_face(data)?)
            }
            None => None,
        };
        let look = Look { face: place.is_some(), ..self.worn(&online, &online.user).look };
        self.wear(&online, look, place)
    }

    /// Меняет свой цвет и строку о себе.
    pub fn set_look(self: &Arc<Self>, base: &str, tint: Option<u8>, about: String) -> Result<()> {
        let online = self.online(base)?;
        let worn = self.worn(&online, &online.user);
        self.wear(&online, Look { tint, about, ..worn.look }, worn.place)
    }

    fn wear(self: &Arc<Self>, online: &Arc<Online>, look: Look, place: Option<Uuid>) -> Result<()> {
        // Новее прежней она должна быть, даже если часы перевели назад.
        let at = now().max(look.at + 1);
        self.put_on(online, &online.user, Worn { look: Look { at, ..look.neat() }, place })?;
        self.show_face(online);
        Ok(())
    }

    fn put_on(&self, online: &Online, user: &str, worn: Worn) -> Result<()> {
        let place = worn.place;
        let before = self.change_account(online, |account| {
            let known = match user == online.user {
                true => &mut account.worn,
                false => &mut account.people.entry(user.to_owned()).or_default().worn,
            };
            std::mem::replace(known, worn).place
        })?;
        self.erase_face(before.filter(|_| before != place));
        Ok(())
    }

    /// Показывает свою внешность тем, с кем соединение уже есть, а остальных позовёт почта.
    fn show_face(self: &Arc<Self>, online: &Arc<Online>) {
        let near = online.mail.lock().show_again();
        for (user, device) in near {
            self.say_look(online, &user, &device);
        }
        online.mailbox.notify_one();
    }

    /// Рассказывает собеседнику о своей внешности. Картинку он попросит сам, если её не видел.
    pub(crate) fn say_look(&self, online: &Online, user: &str, device: &str) {
        let look = self.worn(online, &online.user).look;
        let seen = Some(self.worn(online, user).look.at);
        self.say(online, device, &Word { look: Some(look), seen, ..Word::default() });
    }

    pub(crate) fn say(&self, online: &Online, device: &str, word: &impl Serialize) {
        if let Ok(body) = serde_json::to_value(word) {
            online.mail.lock().whisper(device, &body);
        }
    }

    /// Устройства, которым стоит показать новую внешность или рассказать о новом своём
    /// устройстве: знакомых и свои.
    pub(crate) fn unseen(&self, online: &Online) -> Vec<(String, String, PublicKey)> {
        let own = online.device();
        self.account(online, |account| {
            let at = account.worn.look.at;
            let voucher =
                if online.open().is_none() { account.voucher(&online.user) } else { None };
            if at == 0 && voucher.is_none() {
                return Vec::new();
            }
            let known = |(id, person): &(&String, &Person)| {
                **id == online.user || person.contact && !person.blocked
            };
            let devices = account.people.iter().filter(known).flat_map(|(id, person)| {
                person.devices.iter().map(move |(device, key)| (id, device, key))
            });
            devices
                .filter(|(_, device, _)| Some(*device) != own.as_ref())
                .filter(|(_, device, _)| {
                    account.shown.get(*device).is_none_or(|seen| *seen < at) && at > 0
                        || voucher.is_some() && account.vouched.get(*device) != voucher.as_ref()
                })
                .filter_map(|(id, device, key)| {
                    Some((id.clone(), device.clone(), PublicKey::parse(key).ok()?))
                })
                .take(OFFERS)
                .collect()
        })
    }

    /// Собеседник говорит о внешности. Кто он, подтвердило само соединение.
    pub(crate) fn on_look(
        self: &Arc<Self>,
        online: &Arc<Online>,
        (user, device): (&str, &str),
        body: Value,
    ) -> Result<()> {
        let own = user == online.user;
        let person = self.person(online, user).context("незнакомый человек")?;
        if person.blocked {
            return Ok(());
        }
        let word: Word = serde_json::from_value(body)?;
        let mine = self.worn(online, &online.user);
        if let Some(seen) = word.seen {
            self.mark_shown(online, device, mine.look.at.min(seen))?;
        }
        if word.want == Some(mine.look.at) && mine.look.face {
            // Одну и ту же картинку по одному соединению дважды не просят.
            if online.mail.lock().fitting(device).gave.replace(mine.look.at) == Some(mine.look.at) {
                return Ok(());
            }
            let data = Some(encode(&self.face(&online.base, &online.user)?));
            self.say(online, device, &Word { look: Some(mine.look), data, ..Word::default() });
        }
        let Some(look) = word.look.map(Look::neat) else { return Ok(()) };
        if look.at <= self.worn(online, user).look.at {
            return Ok(());
        }
        let place = match word.data {
            _ if !look.face => None,
            None => {
                online.mail.lock().fitting(device).asked = Some(look.at);
                self.say(online, device, &Word { want: Some(look.at), ..Word::default() });
                return Ok(());
            }
            Some(data) => {
                if online.mail.lock().fitting(device).asked.take() != Some(look.at) {
                    bail!("картинку не просили");
                }
                let data = decode(&data)?;
                check(&data)?;
                Some(self.keep_face(&data)?)
            }
        };
        let seen = Some(look.at);
        self.put_on(online, user, Worn { look, place })?;
        self.say(online, device, &Word { seen, ..Word::default() });
        if own {
            // Поменяли на другом своём устройстве: тем, кто на связи с этим, расскажет оно.
            self.show_face(online);
        }
        Ok(())
    }

    fn mark_shown(&self, online: &Online, device: &str, at: i64) -> Result<()> {
        // Хранилище переписывается целиком, поэтому без нужды его не трогаем.
        if at > 0 && self.account(online, |account| account.shown.get(device) != Some(&at)) {
            self.change_account(online, |account| account.shown.insert(device.to_owned(), at))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_look_is_made_neat() {
        let about = format!(" при\u{202E}вет\n{}", "я".repeat(500));
        let look = Look { at: 5, tint: Some(200), about, face: false }.neat();
        assert_eq!(look.tint, None);
        assert!(look.about.starts_with("привет") && look.about.chars().count() <= MAX_ABOUT);
    }

    #[test]
    fn only_small_pictures_become_faces() {
        let png = |side: u32, extra: usize| {
            let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            data.extend([side.to_be_bytes(), side.to_be_bytes()].concat());
            data.extend([8, 2, 0, 0, 0, 0, 0, 0, 0]);
            data.resize(data.len() + extra, 7);
            data
        };
        check(&png(256, 20_000)).unwrap();
        assert!(check(&png(256, 30_000)).is_err());
        assert!(check(&png(4000, 100)).is_err());
        assert!(check(b"<svg onload='alert(1)'/>").is_err());
        assert!(check(b"").is_err());
    }
}
