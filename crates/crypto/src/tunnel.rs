//! Прямой канал между двумя устройствами: каждый пакет UDP зашифрован и пронумерован.

use anyhow::{Context, Result, anyhow, bail};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use sha2::{Digest, Sha512};

use crate::CallKey;

const NUMBER: usize = 8;
/// Пакеты в сети обгоняют друг друга, но не больше чем на столько.
const WINDOW: u64 = 2048 - 64;
const WORDS: u64 = 32;

/// Ключи у направлений разные, поэтому вернуть отправителю его же пакет нельзя, а номера не
/// дают принять один пакет дважды.
pub struct Tunnel {
    ours: ChaCha20Poly1305,
    theirs: ChaCha20Poly1305,
    next: u64,
    /// Наибольший виденный номер и отметки о тех, что были перед ним: по биту на номер, по кругу.
    newest: u64,
    seen: [u64; WORDS as usize],
}

impl Tunnel {
    /// `first` — это устройство начинало соединение.
    pub fn new(key: &CallKey, first: bool) -> Self {
        let cipher = |side: &[u8]| {
            let mut hash = Sha512::new();
            hash.update(b"p2call/direct/1");
            hash.update(side);
            hash.update(key.as_slice());
            let digest = zeroize::Zeroizing::new(<[u8; 64]>::from(hash.finalize()));
            let half: &[u8; 32] = digest.first_chunk().expect("половина от 64 байт");
            ChaCha20Poly1305::new(half.into())
        };
        let (mut ours, mut theirs) = (cipher(b"first"), cipher(b"second"));
        if !first {
            std::mem::swap(&mut ours, &mut theirs);
        }
        Self { ours, theirs, next: 1, newest: 0, seen: [0; WORDS as usize] }
    }

    pub fn seal(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        let number = self.next;
        self.next += 1;
        let sealed = self
            .ours
            .encrypt(&nonce(number), data)
            .map_err(|_| anyhow!("не удалось зашифровать"))?;
        Ok([number.to_le_bytes().as_slice(), &sealed].concat())
    }

    /// Наибольший номер среди подлинных пакетов: по нему видно, что пакет не опоздал.
    pub fn newest(&self) -> u64 {
        self.newest
    }

    pub fn open(&mut self, packet: &[u8]) -> Result<Vec<u8>> {
        let (number, sealed) = packet.split_first_chunk::<NUMBER>().context("пакет обрезан")?;
        let number = u64::from_le_bytes(*number);
        let (word, bit) = ((number / 64 % WORDS) as usize, 1u64 << (number % 64));
        let known = number <= self.newest && self.seen[word] & bit != 0;
        if number == 0 || known || self.newest.saturating_sub(number) >= WINDOW {
            bail!("пакет уже был");
        }
        let data = self
            .theirs
            .decrypt(&nonce(number), sealed)
            .map_err(|_| anyhow!("чужой или испорченный пакет"))?;
        // Отмечаем только подлинные: иначе чужой мог бы сдвинуть номера.
        if number > self.newest {
            let passed = number / 64 - self.newest / 64;
            for step in 1..=passed.min(WORDS) {
                self.seen[((self.newest / 64 + step) % WORDS) as usize] = 0;
            }
            self.newest = number;
        }
        self.seen[word] |= bit;
        Ok(data)
    }
}

fn nonce(number: u64) -> Nonce {
    let mut bytes = [0; 12];
    bytes[4..].copy_from_slice(&number.to_le_bytes());
    Nonce::from(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (Tunnel, Tunnel) {
        let key = CallKey::new(vec![7; 256]);
        (Tunnel::new(&key, true), Tunnel::new(&key, false))
    }

    #[test]
    fn packets_open_once_and_only_on_the_other_side() {
        let (mut a, mut b) = pair();
        let packet = a.seal(b"text").unwrap();
        assert!(a.open(&packet).is_err(), "свой пакет вернулся и был принят");
        assert_eq!(b.open(&packet).unwrap(), b"text");
        assert!(b.open(&packet).is_err(), "пакет принят дважды");
        let mut broken = a.seal(b"text").unwrap();
        *broken.last_mut().unwrap() ^= 1;
        assert!(b.open(&broken).is_err());
        *broken.last_mut().unwrap() ^= 1;
        assert!(b.open(&broken).is_ok(), "подделка не должна закрывать дорогу настоящему");
        let mut stranger = Tunnel::new(&CallKey::new(vec![8; 256]), true);
        assert!(b.open(&stranger.seal(b"text").unwrap()).is_err());
        assert!(b.open(b"short").is_err());
    }

    #[test]
    fn packets_may_overtake_each_other_but_not_by_much() {
        let (mut a, mut b) = pair();
        // Номера начинаются с единицы.
        let packets: Vec<_> = (0..6000).map(|_| a.seal(b"x").unwrap()).collect();
        for number in [5, 3, 4, 1500, 1400, 2, 1986] {
            assert!(b.open(&packets[number]).is_ok(), "{number}");
        }
        for number in [3, 5, 1400, 1500, 2, 1, 1986] {
            assert!(b.open(&packets[number]).is_err(), "{number}");
        }
        assert!(b.open(&packets[5999]).is_ok(), "после разрыва");
        assert!(b.open(&packets[5999 - WINDOW as usize + 1]).is_ok());
        assert!(b.open(&packets[5999 - WINDOW as usize]).is_err());
        assert!(b.open(&packets[5000]).is_ok(), "старая отметка с того же места круга");
        assert!(b.open(&packets[5000]).is_err());
    }
}
