//! Знакомство без сервера и место встречи знакомых на чужих узлах.
//!
//! Знакомятся по `Noise_XX`: стороны показывают друг другу долгие ключи так, что посторонний их
//! не видит. По ссылке к нему добавляется общий ключ из неё (`psk0`): без ссылки не получится
//! даже начать, а подменить собеседника, не зная её, нельзя.
//!
//! Имя места встречи — HMAC-SHA256 от общего секрета двоих и времени. Узел не может ни
//! вычислить следующее имя, ни связать его с прошлым.

use anyhow::{Context, Result, anyhow, bail};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use snow::{HandshakeState, TransportState};
use zeroize::Zeroizing;

use crate::{Binding, Identity, PublicKey, decode, encode, noise, pad, random, read, unpad, write};

const LINK: &str = "Noise_XXpsk0_25519_ChaChaPoly_BLAKE2s";
const NEAR: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
const SIGNAL: &str = "Noise_K_25519_ChaChaPoly_BLAKE2s";
/// Имя соседу: прочтёт его только тот, чей одноразовый ключ объявлен.
const HELLO: &str = "Noise_N_25519_ChaChaPoly_BLAKE2s";
/// Больше не помещается в одно сообщение Noise.
pub const MAX_SIGNAL: usize = 60_000;

/// Случайное число, которое знают только двое.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<[u8; 32]>);

impl Secret {
    pub fn generate() -> Result<Self> {
        Ok(Self(Zeroizing::new(random()?)))
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Ok(Self(Zeroizing::new(bytes.try_into().map_err(|_| anyhow!("секрет не той длины"))?)))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn parse(text: &str) -> Result<Self> {
        Self::from_bytes(&Zeroizing::new(decode(text)?))
    }

    /// Только для запечатанного хранилища и зашифрованного канала.
    pub fn to_text(&self) -> String {
        encode(self.0.as_slice())
    }

    /// Имя места встречи. `listener` — тот, кто в нём слушает: у направлений имена разные.
    pub fn place(&self, purpose: &str, listener: &str, period: i64) -> [u8; 32] {
        mac(self.0.as_slice(), "p2call/place/1", &[purpose, listener, &period.to_string()])
            .finalize()
            .into_bytes()
            .into()
    }
}

pub(crate) fn mac(key: &[u8], purpose: &str, fields: &[&str]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("годится ключ любой длины");
    for field in [&[purpose], fields].concat() {
        // Длина перед каждым полем: иначе «ab»+«c» совпало бы с «a»+«bc».
        mac.update(&(field.len() as u32).to_le_bytes());
        mac.update(field.as_bytes());
    }
    mac
}

impl Identity {
    /// Начинает знакомство или отвечает на него. `secret` — из ссылки; без него — «Рядом».
    pub fn meet(&self, secret: Option<&Secret>, first: bool) -> Result<Meeting> {
        let mut builder = noise(if secret.is_some() { LINK } else { NEAR })?
            .local_private_key(&self.private)?
            .prologue(b"p2call/meeting/1")?;
        if let Some(secret) = secret {
            builder = builder.psk(0, secret.as_bytes())?;
        }
        let state = if first { builder.build_initiator()? } else { builder.build_responder()? };
        Ok(Meeting(state))
    }

    /// Запечатывает сигнал для знакомого. Долгих ключей в нём не видно.
    pub fn seal_signal(&self, to: &PublicKey, context: Binding, data: &[u8]) -> Result<Vec<u8>> {
        if data.len() > MAX_SIGNAL {
            bail!("сигнал слишком длинный");
        }
        let mut state = noise(SIGNAL)?
            .local_private_key(&self.private)?
            .remote_public_key(&to.0)?
            .prologue(&context.prologue("p2call/signal/1"))?
            .build_initiator()?;
        write(&mut state, &pad(data))
    }

    /// Открывает сигнал и заодно убеждается, что его написал владелец ключа `from`.
    pub fn open_signal(
        &self,
        from: &PublicKey,
        context: Binding,
        sealed: &[u8],
    ) -> Result<Vec<u8>> {
        let mut state = noise(SIGNAL)?
            .local_private_key(&self.private)?
            .remote_public_key(&from.0)?
            .prologue(&context.prologue("p2call/signal/1"))?
            .build_responder()?;
        unpad(&read(&mut state, sealed)?)
    }
}

/// Запечатывает имя для соседа, который объявил одноразовый ключ `to`. Кто написал, не доказано:
/// это выяснит само знакомство.
pub fn seal_hello(to: &PublicKey, ends: &[u8], name: &str) -> Result<Vec<u8>> {
    let prologue = [b"p2call/hello/1", ends].concat();
    let mut state =
        noise(HELLO)?.remote_public_key(&to.0)?.prologue(&prologue)?.build_initiator()?;
    write(&mut state, &pad(name.as_bytes()))
}

impl Identity {
    /// Открывает имя соседа одноразовым ключом.
    pub fn open_hello(&self, ends: &[u8], sealed: &[u8]) -> Result<String> {
        let prologue = [b"p2call/hello/1", ends].concat();
        let mut state = noise(HELLO)?
            .local_private_key(&self.private)?
            .prologue(&prologue)?
            .build_responder()?;
        Ok(String::from_utf8(unpad(&read(&mut state, sealed)?)?)?)
    }
}

/// Знакомство, которое ещё не закончилось: стороны пишут по очереди, всего три раза.
pub struct Meeting(HandshakeState);

impl Meeting {
    pub fn write(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        write(&mut self.0, &pad(data))
    }

    pub fn read(&mut self, message: &[u8]) -> Result<Vec<u8>> {
        unpad(&read(&mut self.0, message)?)
    }

    /// Ключи показаны и подтверждены; дальше можно говорить открыто.
    pub fn finish(self) -> Result<(PublicKey, Channel)> {
        let key = self.0.get_remote_static().context("собеседник не показал ключ")?;
        let key = PublicKey(key.try_into().map_err(|_| anyhow!("ключ не той длины"))?);
        Ok((key, Channel(self.0.into_transport_mode()?)))
    }
}

/// Канал познакомившихся. Каждое сообщение читается один раз и строго по порядку.
pub struct Channel(TransportState);

impl Channel {
    pub fn seal(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        let padded = pad(data);
        let mut out = vec![0; padded.len() + 16];
        let length = self.0.write_message(&padded, &mut out).context("не удалось зашифровать")?;
        out.truncate(length);
        Ok(out)
    }

    pub fn open(&mut self, sealed: &[u8]) -> Result<Vec<u8>> {
        let mut out = Zeroizing::new(vec![0; sealed.len()]);
        let length = self
            .0
            .read_message(sealed, &mut out)
            .map_err(|_| anyhow!("не расшифровать: это повтор или подделка"))?;
        unpad(&out[..length])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meet(ours: Option<&Secret>, theirs: Option<&Secret>) -> Result<()> {
        let (guest, host) = (Identity::generate()?, Identity::generate()?);
        let mut one = guest.meet(ours, true)?;
        let mut two = host.meet(theirs, false)?;
        assert_eq!(two.read(&one.write(b"")?)?, b"");
        assert_eq!(one.read(&two.write("Анна".as_bytes())?)?, "Анна".as_bytes());
        assert_eq!(two.read(&one.write(b"Boris")?)?, b"Boris");
        let ((host_key, mut one), (guest_key, mut two)) = (one.finish()?, two.finish()?);
        assert!(host_key == host.public && guest_key == guest.public);
        let sealed = two.seal(b"yes")?;
        assert_eq!(one.open(&sealed)?, b"yes");
        assert!(one.open(&sealed).is_err(), "повтор принят");
        Ok(())
    }

    #[test]
    fn meeting_needs_the_very_same_link() {
        let link = Secret::generate().unwrap();
        meet(Some(&link), Some(&link)).unwrap();
        meet(None, None).unwrap();
        assert!(meet(Some(&Secret::generate().unwrap()), Some(&link)).is_err());
        assert!(meet(None, Some(&link)).is_err(), "без ссылки");
    }

    #[test]
    fn places_differ_by_time_and_direction() {
        let secret = Secret::parse(&Secret::generate().unwrap().to_text()).unwrap();
        let place = secret.place("signal", "a", 5);
        assert_eq!(place, secret.clone().place("signal", "a", 5));
        for other in [
            secret.place("signal", "a", 6),
            secret.place("signal", "b", 5),
            secret.place("signala", "", 5),
            Secret::generate().unwrap().place("signal", "a", 5),
        ] {
            assert_ne!(place, other);
        }
    }

    #[test]
    fn signal_opens_only_where_it_was_sent() {
        let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let at = |place| Binding { id: "1", place, from_device: "a", to_device: "b" };
        let sealed = a.seal_signal(&b.public, at("p"), b"offer").unwrap();
        assert_eq!(b.open_signal(&a.public, at("p"), &sealed).unwrap(), b"offer");
        assert!(b.open_signal(&a.public, at("q"), &sealed).is_err());
        assert!(b.open_signal(&b.public, at("p"), &sealed).is_err());
        assert!(!sealed.windows(32).any(|part| part == a.public.0));
        let long = a.seal_signal(&b.public, at("p"), &vec![7; MAX_SIGNAL]).unwrap();
        assert_eq!(b.open_signal(&a.public, at("p"), &long).unwrap().len(), MAX_SIGNAL);
    }

    #[test]
    fn a_name_is_read_only_by_the_announced_key() {
        let (once, other) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let sealed = seal_hello(&once.public, b"ab", "Анна").unwrap();
        assert!(!sealed.windows(4).any(|part| part == "Ан".as_bytes()));
        assert_eq!(once.open_hello(b"ab", &sealed).unwrap(), "Анна");
        assert!(
            once.open_hello(b"ba", &sealed).is_err() && other.open_hello(b"ab", &sealed).is_err()
        );
        // По длине имя не угадать.
        assert_eq!(sealed.len(), seal_hello(&once.public, b"ab", "Александра").unwrap().len());
    }
}
