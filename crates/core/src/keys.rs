//! Ключ хранилища и место, где система его бережёт.
//!
//! Файл рядом с данными говорит, кому ключ доверен. Поэтому, если сейф временно недоступен,
//! приложение скажет об этом, а не заведёт новый ключ поверх старых данных.

use std::path::Path;

use anyhow::{Context, Result, bail};
use p2c_crypto::{Sealer, decode, encode, random};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::files;

#[cfg(target_os = "linux")]
#[path = "keys/linux.rs"]
mod system;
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
    /// Связка ключей, DPAPI или Android Keystore.
    System,
    /// Обычный файл, который может прочесть только владелец.
    File,
}

#[derive(Serialize, Deserialize)]
struct Card {
    guard: Guard,
    /// Что вернул сейф: номер записи, запечатанный ключ или, без сейфа, сам ключ.
    token: String,
}

/// Открывает хранилище; при первом запуске придумывает ключ. `wanted` — кому его доверить.
pub fn unlock(dir: &Path, wanted: Guard) -> Result<(Sealer, Guard)> {
    let path = dir.join(FILE);
    if let Some(card) = files::read(&path)? {
        let card: Card = serde_json::from_slice(&card).context("файл ключа повреждён")?;
        let key = match card.guard {
            Guard::System => system::restore(&card.token).context("Ключ хранилища недоступен")?,
            Guard::File => key(decode(&card.token)?)?,
        };
        return Ok((Sealer::new(&key), card.guard));
    }
    let key: Key = Zeroizing::new(random()?);
    let card = match wanted {
        Guard::System => match system::protect(&key).and_then(|token| {
            // Лучше сразу узнать, что сейф не отдаёт обратно, чем при следующем запуске.
            if *system::restore(&token)? != *key {
                bail!("сейф вернул другой ключ");
            }
            Ok(token)
        }) {
            Ok(token) => Card { guard: Guard::System, token },
            Err(error) => {
                tracing::warn!("системный сейф недоступен, ключ останется в файле: {error:#}");
                Card { guard: Guard::File, token: encode(key.as_slice()) }
            }
        },
        Guard::File => Card { guard: Guard::File, token: encode(key.as_slice()) },
    };
    files::write(&path, &serde_json::to_vec(&card)?)?;
    Ok((Sealer::new(&key), card.guard))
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
        let (first, guard) = unlock(&dir, Guard::File).unwrap();
        assert_eq!(guard, Guard::File);
        let sealed = first.seal("x", b"data").unwrap();
        assert_eq!(unlock(&dir, Guard::File).unwrap().0.open("x", &sealed).unwrap(), b"data");

        std::fs::write(dir.join(FILE), "мусор").unwrap();
        assert!(unlock(&dir, Guard::File).is_err(), "старые данные потеряли бы ключ");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
