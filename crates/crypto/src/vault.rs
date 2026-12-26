//! Запечатанные файлы на этом устройстве: ключи, вход, переписка.

use std::sync::{Arc, PoisonError, RwLock};

use anyhow::{Context, Result, anyhow};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

use crate::{digest, random};

const NONCE: usize = 24;

/// Шифрует всё одним ключом. Хранит его система: связка ключей, DPAPI или Android Keystore.
///
/// Ключ можно сменить: новое сразу запечатывается им, а прежнее открывается, пока его не
/// перепечатают. Копии `Sealer` меняют ключ вместе.
#[derive(Clone)]
pub struct Sealer(Arc<RwLock<Ring>>);

struct Ring {
    now: XChaCha20Poly1305,
    old: Vec<([u8; 32], XChaCha20Poly1305)>,
}

fn unseal(cipher: &XChaCha20Poly1305, label: &str, sealed: &[u8]) -> Result<Vec<u8>> {
    let (nonce, data) = sealed.split_first_chunk::<NONCE>().context("файл обрезан")?;
    cipher
        .decrypt(&XNonce::from(*nonce), Payload { msg: data, aad: label.as_bytes() })
        .map_err(|_| anyhow!("файл повреждён или зашифрован другим ключом"))
}

impl Sealer {
    pub fn new(key: &[u8; 32]) -> Self {
        let now = XChaCha20Poly1305::new(key.into());
        Self(Arc::new(RwLock::new(Ring { now, old: Vec::new() })))
    }

    /// Помнит ещё один прежний ключ: им запечатано то, до чего руки не дошли.
    pub fn remember(&self, old: &[u8; 32]) {
        let mut ring = self.0.write().unwrap_or_else(PoisonError::into_inner);
        ring.old.push((digest(old), XChaCha20Poly1305::new(old.into())));
    }

    /// Дальше запечатывает ключом `key`, а прежний остаётся, чтобы открывать.
    pub fn renew(&self, old: &[u8; 32], key: &[u8; 32]) {
        self.remember(old);
        self.0.write().unwrap_or_else(PoisonError::into_inner).now =
            XChaCha20Poly1305::new(key.into());
    }

    /// Прежним ключом больше ничего не запечатано.
    pub fn forget(&self, old: &[u8; 32]) {
        let mark = digest(old);
        let mut ring = self.0.write().unwrap_or_else(PoisonError::into_inner);
        ring.old.retain(|(known, _)| *known != mark);
    }

    /// Запечатано ли это нынешним ключом.
    pub fn is_fresh(&self, label: &str, sealed: &[u8]) -> bool {
        let ring = self.0.read().unwrap_or_else(PoisonError::into_inner);
        ring.old.is_empty() || unseal(&ring.now, label, sealed).is_ok()
    }

    /// `label` — что это за файл: подсунуть один вместо другого не выйдет.
    pub fn seal(&self, label: &str, data: &[u8]) -> Result<Vec<u8>> {
        let nonce = random::<NONCE>()?;
        let ring = self.0.read().unwrap_or_else(PoisonError::into_inner);
        let sealed = ring
            .now
            .encrypt(&XNonce::from(nonce), Payload { msg: data, aad: label.as_bytes() })
            .map_err(|_| anyhow!("не удалось зашифровать"))?;
        Ok([nonce.as_slice(), &sealed].concat())
    }

    pub fn open(&self, label: &str, sealed: &[u8]) -> Result<Vec<u8>> {
        let ring = self.0.read().unwrap_or_else(PoisonError::into_inner);
        unseal(&ring.now, label, sealed).or_else(|error| {
            let mut old = ring.old.iter().rev();
            old.find_map(|(_, cipher)| unseal(cipher, label, sealed).ok()).ok_or(error)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_open_only_with_their_key_and_label() {
        let sealer = Sealer::new(&[1; 32]);
        let sealed = sealer.seal("history", b"text").unwrap();
        assert_eq!(sealer.open("history", &sealed).unwrap(), b"text");
        assert!(sealer.open("session", &sealed).is_err());
        assert!(Sealer::new(&[2; 32]).open("history", &sealed).is_err());
        assert!(sealer.open("history", &sealed[..20]).is_err());
        assert_ne!(sealed, sealer.seal("history", b"text").unwrap());
    }

    #[test]
    fn the_key_can_be_changed_without_losing_anything() {
        let (one, two) = ([1; 32], [2; 32]);
        let sealer = Sealer::new(&one);
        let copy = sealer.clone();
        let before = sealer.seal("a", b"old").unwrap();
        sealer.renew(&one, &two);
        assert_eq!(copy.open("a", &before).unwrap(), b"old");
        assert!(!copy.is_fresh("a", &before));
        let after = copy.seal("a", b"new").unwrap();
        assert!(sealer.is_fresh("a", &after) && Sealer::new(&one).open("a", &after).is_err());
        sealer.forget(&one);
        assert!(copy.open("a", &before).is_err() && copy.open("a", &after).is_ok());
    }
}
