//! Группа без базы: подписи её владельца и участников.
//!
//! Подпись — Ed25519 из `ring`. Долгий ключ устройства подписывать не умеет: он только для
//! соединений, поэтому для подписей у каждого в каждой группе свой.

use anyhow::{Result, anyhow};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use zeroize::Zeroizing;

use crate::{decode, encode, random};

pub struct Signer {
    seed: Zeroizing<[u8; 32]>,
    pair: Ed25519KeyPair,
}

impl Signer {
    pub fn generate() -> Result<Self> {
        Self::from_seed(Zeroizing::new(random()?))
    }

    fn from_seed(seed: Zeroizing<[u8; 32]>) -> Result<Self> {
        let pair = Ed25519KeyPair::from_seed_unchecked(&seed[..]);
        Ok(Self {
            pair: pair.map_err(|_| anyhow!("ключ подписи не подошёл"))?, seed
        })
    }

    pub fn parse(text: &str) -> Result<Self> {
        let seed = Zeroizing::new(decode(text)?);
        let seed = seed[..].try_into().map_err(|_| anyhow!("ключ подписи не той длины"))?;
        Self::from_seed(Zeroizing::new(seed))
    }

    /// Только для запечатанного хранилища.
    pub fn to_text(&self) -> String {
        encode(&self.seed[..])
    }

    /// Открытая часть.
    pub fn mark(&self) -> String {
        encode(self.pair.public_key().as_ref())
    }

    /// `purpose` — что это за слова: подпись под одним не подойдёт к другому.
    pub fn sign(&self, purpose: &str, text: &str) -> String {
        encode(self.pair.sign(&words(purpose, text)).as_ref())
    }
}

fn words(purpose: &str, text: &str) -> Vec<u8> {
    let length = (purpose.len() as u32).to_le_bytes();
    [&length[..], purpose.as_bytes(), text.as_bytes()].concat()
}

/// Открытый ключ Ed25519 к этому секрету: им сервер подтверждает, что ссылка — от него.
pub fn sign_key(seed: [u8; 32]) -> Result<[u8; 32]> {
    let signer = Signer::from_seed(Zeroizing::new(seed))?;
    signer.pair.public_key().as_ref().try_into().map_err(|_| anyhow!("ключ подписи не той длины"))
}

pub fn is_signed(mark: &str, purpose: &str, text: &str, sign: &str) -> bool {
    let (Ok(mark), Ok(sign)) = (decode(mark), decode(sign)) else { return false };
    UnparsedPublicKey::new(&ED25519, mark).verify(&words(purpose, text), &sign).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_fits_its_author_purpose_and_words() {
        let owner = Signer::generate().unwrap();
        let same = Signer::parse(&owner.to_text()).unwrap();
        let (mark, sign) = (owner.mark(), same.sign("устав", "слова"));
        assert!(is_signed(&mark, "устав", "слова", &sign));
        assert!(!is_signed(&mark, "устав", "другие слова", &sign));
        assert!(!is_signed(&mark, "уста", "вслова", &sign));
        assert!(!is_signed(&Signer::generate().unwrap().mark(), "устав", "слова", &sign));
        for bad in ["", "AA==", "не подпись"] {
            assert!(!is_signed(&mark, "устав", "слова", bad));
            assert!(!is_signed(bad, "устав", "слова", &sign));
            assert!(Signer::parse(bad).is_err());
        }
    }
}
