//! Ключ хранилища и место, где система его бережёт.
//!
//! Файл рядом с данными говорит, кому ключ доверен. Поэтому, если сейф временно недоступен,
//! приложение скажет об этом, а не заведёт новый ключ поверх старых данных.

use std::path::Path;

use anyhow::{Context, Result, bail};
use p2c_crypto::{Sealer, decode, encode, open_backup, random, seal_backup};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::files;

#[cfg(target_os = "linux")]
#[path = "keys/linux.rs"]
mod system;
#[cfg(any(target_os = "macos", target_os = "ios"))]
#[path = "keys/macos.rs"]
mod system;
#[cfg(target_os = "macos")]
pub use system::update;
#[cfg(windows)]
#[path = "keys/windows.rs"]
mod system;
#[cfg(target_os = "android")]
#[path = "keys/android.rs"]
mod system;

const FILE: &str = "key.json";

type Key = Zeroizing<[u8; 32]>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Guard {
    /// Связка ключей Linux, macOS и iOS, DPAPI или Android Keystore.
    System,
    /// Обычный файл, который может прочесть только владелец.
    File,
}

#[derive(Clone, Serialize, Deserialize)]
struct Card {
    guard: Guard,
    /// Что вернул сейф: номер записи, запечатанный ключ или, без сейфа, сам ключ.
    token: String,
    /// Запечатан ли `token` ещё и паролем человека.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    locked: bool,
}

/// Хранилище закрыто паролем, а его ещё не спросили.
#[derive(Debug)]
pub struct Locked;

impl std::fmt::Display for Locked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Приложение закрыто паролем")
    }
}

impl std::error::Error for Locked {}

pub struct Opened {
    pub sealer: Sealer,
    pub guard: Guard,
    /// Нужен ли пароль при запуске.
    pub locked: bool,
}

fn read(dir: &Path) -> Result<Option<Card>> {
    let card = files::read(&dir.join(FILE))?;
    card.map(|card| serde_json::from_slice(&card).context("файл ключа повреждён")).transpose()
}

/// Снимает с карточки пароль, если он есть.
fn open(card: &Card, password: Option<&str>) -> Result<Zeroizing<String>> {
    if !card.locked {
        return Ok(Zeroizing::new(card.token.clone()));
    }
    let password = password.ok_or(Locked)?;
    let token = open_backup(password, &decode(&card.token)?)
        .map_err(|_| anyhow::anyhow!("Пароль не подходит"))?;
    Ok(Zeroizing::new(String::from_utf8(token.to_vec()).context("файл ключа повреждён")?))
}

/// Открывает хранилище; при первом запуске придумывает ключ. `wanted` — кому его доверить.
pub fn unlock(dir: &Path, wanted: Guard, password: Option<&str>) -> Result<Opened> {
    if let Some(card) = read(dir)? {
        let token = open(&card, password)?;
        let key = match card.guard {
            Guard::System => system::restore(&token).context("Ключ хранилища недоступен")?,
            Guard::File => key(decode(&token)?)?,
        };
        return Ok(Opened { sealer: Sealer::new(&key), guard: card.guard, locked: card.locked });
    }
    let key: Key = Zeroizing::new(random()?);
    let in_file = || Card { guard: Guard::File, token: encode(key.as_slice()), locked: false };
    let card = match wanted {
        Guard::System => match system::protect(&key).and_then(|token| {
            // Лучше сразу узнать, что сейф не отдаёт обратно, чем при следующем запуске.
            if *system::restore(&token)? != *key {
                bail!("сейф вернул другой ключ");
            }
            Ok(token)
        }) {
            Ok(token) => Card { guard: Guard::System, token, locked: false },
            Err(error) => {
                tracing::warn!("системный сейф недоступен, ключ останется в файле: {error:#}");
                in_file()
            }
        },
        Guard::File => in_file(),
    };
    files::write(&dir.join(FILE), &serde_json::to_vec(&card)?)?;
    Ok(Opened { sealer: Sealer::new(&key), guard: card.guard, locked: false })
}

/// Снимает пароль. Ключ остаётся прежним и дальше лежит только в системном сейфе.
pub fn bare(dir: &Path, password: &str) -> Result<()> {
    let card = read(dir)?.context("файла ключа нет")?;
    let token = open(&card, Some(password))?.to_string();
    files::write(&dir.join(FILE), &serde_json::to_vec(&Card { token, locked: false, ..card })?)
}

/// Тот ли это пароль.
pub fn check(dir: &Path, password: &str) -> Result<()> {
    open(&read(dir)?.context("файла ключа нет")?, Some(password)).map(drop)
}

/// Прежний ключ: нужен, пока им запечатан хотя бы один файл.
#[derive(Clone, Serialize, Deserialize)]
pub struct OldKey {
    key: String,
    guard: Guard,
    token: String,
}

impl OldKey {
    pub fn key(&self) -> Result<Key> {
        key(decode(&self.key)?)
    }

    /// Убирает ключ и из системного сейфа.
    pub fn destroy(&self) {
        if self.guard == Guard::System
            && let Err(error) = system::forget(&self.token)
        {
            tracing::warn!("прежний ключ остался в сейфе: {error:#}");
        }
    }
}

/// Новый ключ, закрытый паролем, и прежний. Действовать он начнёт после `commit`.
pub struct Change {
    pub key: Key,
    pub old: OldKey,
    card: Card,
}

/// Готовит новый ключ под паролем. Одного пароля мало: прежний ключ без него уже лежал в сейфе и
/// мог оттуда утечь. Сейф при этом остаётся: понадобится и он, и пароль.
pub fn change(dir: &Path, old: Option<&str>, new: &str) -> Result<Change> {
    let card = read(dir)?.context("файла ключа нет")?;
    let token = open(&card, old)?;
    let guard = card.guard;
    let before = match guard {
        Guard::System => system::restore(&token).context("Ключ хранилища недоступен")?,
        Guard::File => key(decode(&token)?)?,
    };
    let fresh: Key = Zeroizing::new(random()?);
    let held = Zeroizing::new(match guard {
        Guard::System => system::protect(&fresh)?,
        Guard::File => encode(fresh.as_slice()),
    });
    if guard == Guard::System && *system::restore(&held)? != *fresh {
        bail!("сейф вернул другой ключ");
    }
    let sealed = encode(&seal_backup(new, held.as_bytes())?);
    Ok(Change {
        key: fresh,
        old: OldKey { key: encode(before.as_slice()), guard, token: token.to_string() },
        card: Card { guard, token: sealed, locked: true },
    })
}

impl Change {
    /// С этого мига хранилище открывается новым ключом.
    pub fn commit(&self, dir: &Path) -> Result<()> {
        files::write(&dir.join(FILE), &serde_json::to_vec(&self.card)?)
    }
}

fn key(bytes: Vec<u8>) -> Result<Key> {
    let bytes = Zeroizing::new(bytes);
    Ok(Zeroizing::new(bytes.as_slice().try_into().context("ключ не той длины")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_survives_restarts_and_is_never_replaced() {
        let dir = files::tests::folder();
        let first = unlock(&dir, Guard::File, None).unwrap();
        assert_eq!((first.guard, first.locked), (Guard::File, false));
        let sealed = first.sealer.seal("x", b"data").unwrap();
        let again = unlock(&dir, Guard::File, None).unwrap();
        assert_eq!(again.sealer.open("x", &sealed).unwrap(), b"data");

        std::fs::write(dir.join(FILE), "мусор").unwrap();
        assert!(unlock(&dir, Guard::File, None).is_err(), "старые данные потеряли бы ключ");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn password_closes_the_vault_until_it_is_removed() {
        let dir = files::tests::folder();
        unlock(&dir, Guard::File, None).unwrap();
        let token = read(&dir).unwrap().unwrap().token;
        let change = change(&dir, None, "первый пароль").unwrap();
        assert!(unlock(&dir, Guard::File, None).is_ok(), "новый ключ ещё не вступил в силу");
        change.commit(&dir).unwrap();
        assert_eq!(encode(change.old.key().unwrap().as_slice()), token);
        assert_ne!(*change.key, *change.old.key().unwrap(), "прежний ключ мог утечь без пароля");
        let sealed = Sealer::new(&change.key).seal("x", b"data").unwrap();
        let file = std::fs::read_to_string(dir.join(FILE)).unwrap();
        for key in [token, encode(change.key.as_slice())] {
            assert!(!file.contains(&key), "ключ остался в файле открытым");
        }

        let failed = |password| unlock(&dir, Guard::File, password).err().unwrap();
        assert!(failed(None).is::<Locked>());
        assert!(!failed(Some("другой пароль")).is::<Locked>());
        assert!(bare(&dir, "другой пароль").is_err(), "сняли, не зная пароля");
        assert!(check(&dir, "первый пароль").is_ok() && check(&dir, "другой пароль").is_err());
        let opened = unlock(&dir, Guard::File, Some("первый пароль")).unwrap();
        assert!(opened.locked);
        assert_eq!(opened.sealer.open("x", &sealed).unwrap(), b"data");

        bare(&dir, "первый пароль").unwrap();
        let opened = unlock(&dir, Guard::File, None).unwrap();
        assert_eq!(opened.sealer.open("x", &sealed).unwrap(), b"data");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
