//! Резервная копия под паролем: Argon2id превращает пароль в ключ, а запечатывает
//! XChaCha20-Poly1305 — тот же, что и хранилище.

use anyhow::{Context, Result, anyhow, bail};
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use zeroize::Zeroizing;

use crate::random;

const HEAD: &[u8; 8] = b"P2CBAK\x01\n";
const SALT: usize = 16;
const NONCE: usize = 24;
/// 64 МиБ и три прохода: на телефоне около секунды, а перебор обходится дорого.
const MEMORY: u32 = 64 * 1024;
const PASSES: u32 = 3;

fn cipher(password: &str, salt: &[u8]) -> Result<XChaCha20Poly1305> {
    let failed = |error| anyhow!("пароль не обработать: {error}");
    let params = Params::new(MEMORY, PASSES, 1, Some(32)).map_err(failed)?;
    let mut key = Zeroizing::new([0; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, key.as_mut_slice())
        .map_err(failed)?;
    Ok(XChaCha20Poly1305::new((&*key).into()))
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
}
