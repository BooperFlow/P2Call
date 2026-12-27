//! Резервная копия под паролем: Argon2id превращает пароль в ключ, а запечатывает
//! XChaCha20-Poly1305 — тот же, что и хранилище.

use anyhow::{Context, Result, anyhow, bail};
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use zeroize::Zeroizing;

use hmac::Mac;

use crate::meeting::mac;
use crate::random;

const HEAD: &[u8; 8] = b"P2CBAK\x01\n";
const SALT: usize = 16;
const NONCE: usize = 24;
/// 64 МиБ и три прохода: на телефоне около секунды, а перебор обходится дорого.
const MEMORY: u32 = 64 * 1024;
const PASSES: u32 = 3;

fn stretch(password: &str, salt: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    let failed = |error| anyhow!("пароль не обработать: {error}");
    let params = Params::new(MEMORY, PASSES, 1, Some(32)).map_err(failed)?;
    let mut key = Zeroizing::new([0; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, key.as_mut_slice())
        .map_err(failed)?;
    Ok(key)
}

fn cipher(password: &str, salt: &[u8]) -> Result<XChaCha20Poly1305> {
    Ok(XChaCha20Poly1305::new((&*stretch(password, salt)?).into()))
}

/// Что получается из пароля вместо него самого.
pub struct PasswordKeys {
    /// Это узнаёт сервер, чтобы впустить.
    pub login: Zeroizing<String>,
    /// А этот ключ серверу неизвестен: им закрыт список знакомых.
    pub book: Zeroizing<[u8; 32]>,
}

/// Ни пароля, ни второго ключа из первого не достать, а к другому серверу или логину они не
/// подходят: и адрес, и логин подмешаны в соль.
pub fn password_keys(password: &str, host: &str, login: &str) -> Result<PasswordKeys> {
    let root = stretch(password, format!("p2call/password/1\n{host}\n{login}").as_bytes())?;
    let part = |purpose| {
        let mut key = Zeroizing::new([0; 32]);
        key.copy_from_slice(&mac(root.as_slice(), purpose, &[]).finalize().into_bytes());
        key
    };
    // Сервер может требовать в пароле буквы, цифры и знаки: начало годится под любые правила.
    let login = format!("P2c-1.{}", crate::encode(part("p2call/login/1").as_slice()));
    Ok(PasswordKeys { login: Zeroizing::new(login), book: part("p2call/contacts/1") })
}

pub fn seal_backup(password: &str, data: &[u8]) -> Result<Vec<u8>> {
    let (salt, nonce) = (random::<SALT>()?, random::<NONCE>()?);
    let sealed = cipher(password, &salt)?
        .encrypt(&XNonce::from(nonce), Payload { msg: data, aad: HEAD })
        .map_err(|_| anyhow!("не удалось зашифровать"))?;
    Ok([HEAD, salt.as_slice(), &nonce, &sealed].concat())
}

pub fn open_backup(password: &str, file: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let Some(rest) = file.strip_prefix(HEAD) else {
        bail!("Это не резервная копия P2Call")
    };
    let (salt, rest) = rest.split_first_chunk::<SALT>().context("Файл обрезан")?;
    let (nonce, sealed) = rest.split_first_chunk::<NONCE>().context("Файл обрезан")?;
    let opened = cipher(password, salt)?
        .decrypt(&XNonce::from(*nonce), Payload { msg: sealed, aad: HEAD })
        .map_err(|_| anyhow!("Пароль не подходит, или файл повреждён"))?;
    Ok(Zeroizing::new(opened))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_gets_neither_the_password_nor_a_key_for_another_server() {
        let keys = password_keys("верный пароль", "a.example", "anna").unwrap();
        let again = password_keys("верный пароль", "a.example", "anna").unwrap();
        assert_eq!((&keys.login, &keys.book), (&again.login, &again.book));
        let key = keys.login;
        assert!(!key.contains(&crate::encode(keys.book.as_slice())));
        assert!(!key.contains("пароль"));
        // Больше 72 байт сервер молча отрезал бы.
        assert!(key.len() <= 72, "{}", key.len());
        for (password, host, login) in [
            ("верный парол", "a.example", "anna"),
            ("верный пароль", "b.example", "anna"),
            ("верный пароль", "a.example", "boris"),
        ] {
            let other = password_keys(password, host, login).unwrap();
            assert!(key != other.login && keys.book != other.book);
        }
    }

    #[test]
    fn backup_opens_only_with_its_password() {
        let file = seal_backup("длинный пароль", b"contacts").unwrap();
        assert_eq!(*open_backup("длинный пароль", &file).unwrap(), b"contacts");
        assert!(open_backup("другой", &file).is_err());
        let mut broken = file.clone();
        *broken.last_mut().unwrap() ^= 1;
        assert!(open_backup("длинный пароль", &broken).is_err());
        assert!(open_backup("x", b"P2CBAK").is_err() && open_backup("x", &file[..30]).is_err());
        assert!(!file.windows(8).any(|part| part == b"contacts"));
    }

    /// То же число стоит в base_rules_test.go у P2Call Media: база там выдаёт временные пароли сама.
    #[test]
    fn the_home_base_hides_passwords_the_same_way() {
        let keys = password_keys("верный пароль", "p2call-abc", "alice").unwrap();
        assert_eq!(keys.login.as_str(), "P2c-1.cDVy5WDJ96HIqC//0Mdp/PmsbPysQ9mUiKQ7JLtVm9E=");
    }
}
