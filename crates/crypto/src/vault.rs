//! Запечатанные файлы на этом устройстве: ключи, вход, переписка.

use anyhow::{Context, Result, anyhow};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

use crate::random;

const NONCE: usize = 24;

/// Шифрует всё одним ключом. Хранит его система: связка ключей, DPAPI или Android Keystore.
#[derive(Clone)]
pub struct Sealer(XChaCha20Poly1305);

impl Sealer {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(XChaCha20Poly1305::new(key.into()))
    }

    /// `label` — что это за файл: подсунуть один вместо другого не выйдет.
    pub fn seal(&self, label: &str, data: &[u8]) -> Result<Vec<u8>> {
        let nonce = random::<NONCE>()?;
        let sealed = self
            .0
            .encrypt(&XNonce::from(nonce), Payload { msg: data, aad: label.as_bytes() })
            .map_err(|_| anyhow!("не удалось зашифровать"))?;
        Ok([nonce.as_slice(), &sealed].concat())
    }

    pub fn open(&self, label: &str, sealed: &[u8]) -> Result<Vec<u8>> {
        let (nonce, data) = sealed.split_first_chunk::<NONCE>().context("файл обрезан")?;
        self.0
            .decrypt(&XNonce::from(*nonce), Payload { msg: data, aad: label.as_bytes() })
            .map_err(|_| anyhow!("файл повреждён или зашифрован другим ключом"))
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
}
