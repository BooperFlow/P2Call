//! Сквозное шифрование. Сервер и все, кто между собеседниками, видят только шифротекст.
//!
//! Своей криптографии здесь нет, только готовые протоколы [Noise](https://noiseprotocol.org):
//!
//! - сообщения — `Noise_K`: одно письмо, прочесть которое может только владелец ключа, а
//!   отправителя подтверждает сам шифр;
//! - звонки — `Noise_KK`: обе стороны знают ключи друг друга, а ключ разговора временный. Тот,
//!   кто позже украдёт долгий ключ, записанный разговор не расшифрует;
//! - знакомство без сервера — `Noise_XX`, подробнее в `meeting`;
//! - группа без базы — подписи Ed25519, подробнее в `circle`.

mod backup;
mod circle;
mod friend;
mod hall;
mod meeting;
mod tunnel;
mod vault;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha512};
use snow::{Builder, HandshakeState};
use zeroize::Zeroizing;

pub use backup::{PasswordKeys, open_backup, password_keys, seal_backup};
pub use circle::{Signer, is_signed, sign_key};
pub use friend::{FriendMark, friend_code, read_friend_code};
pub use hall::{Hall, is_sealed_name};
pub use meeting::{Channel, MAX_SIGNAL, Meeting, Secret, seal_hello};
pub use tunnel::Tunnel;
pub use vault::Sealer;

const MESSAGE: &str = "Noise_K_25519_ChaChaPoly_BLAKE2s";
const CALL: &str = "Noise_KK_25519_ChaChaPoly_BLAKE2s";
/// То же, когда у сторон есть ещё и сменный общий секрет.
const SEALED_CALL: &str = "Noise_KKpsk0_25519_ChaChaPoly_BLAKE2s";
/// Письмо, которое повезут чужие руки: сверх ключей закрыто сменным секретом двоих.
const CARRIED: &str = "Noise_Kpsk0_25519_ChaChaPoly_BLAKE2s";
/// Длина сообщения не должна выдавать его содержание, поэтому она округляется.
const PADDING: usize = 256;
/// Больше не помещается в одно сообщение Noise.
pub const MAX_TEXT: usize = 12_000;
/// Письмо вместе со своей печатью.
const MAX_CARRIED: usize = 40_000;

/// Общий секрет разговора: из него WebRTC-движок шифрует обмен адресами и отпечатками DTLS.
pub type CallKey = Zeroizing<Vec<u8>>;
pub const CALL_KEY: usize = 256;

pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|error| anyhow!("нет случайных чисел: {error}"))?;
    Ok(bytes)
}

pub fn encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub fn decode(text: &str) -> Result<Vec<u8>> {
    STANDARD.decode(text).context("повреждённые данные")
}

/// Открытый ключ чужого устройства.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PublicKey([u8; 32]);

impl PublicKey {
    pub fn parse(text: &str) -> Result<Self> {
        let bytes = decode(text)?;
        Ok(Self(bytes.try_into().map_err(|_| anyhow!("ключ не той длины"))?))
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Ok(Self(bytes.try_into().context("ключ не той длины")?))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_text(&self) -> String {
        encode(&self.0)
    }

    /// Отпечаток: по нему человека без аккаунта отличают от остальных.
    pub fn mark(&self) -> [u8; 32] {
        digest(&[b"p2call/user/1", self.0.as_slice()].concat())
    }
}

/// SHA-256: для отпечатков и проверки, что текст скопирован целиком.
pub fn digest(data: &[u8]) -> [u8; 32] {
    sha2::Sha256::digest(data).into()
}

/// Ключ этого устройства. Закрытая часть никогда его не покидает.
pub struct Identity {
    private: Zeroizing<Vec<u8>>,
    pub public: PublicKey,
}

/// К чему относится шифротекст. Перенести его в другой чат, к другому человеку или под другим
/// номером нельзя: расшифровка не удастся.
#[derive(Debug, Clone, Copy)]
pub struct Binding<'a> {
    pub id: &'a str,
    /// Канал сервера; пусто — личная переписка.
    pub place: &'a str,
    pub from_device: &'a str,
    pub to_device: &'a str,
}

impl Binding<'_> {
    fn prologue(&self, purpose: &str) -> Vec<u8> {
        // Длина перед каждым полем: иначе «ab»+«c» совпало бы с «a»+«bc».
        let fields = [purpose, self.id, self.place, self.from_device, self.to_device];
        let mut bytes = Vec::new();
        for field in fields {
            bytes.extend_from_slice(&(field.len() as u32).to_le_bytes());
            bytes.extend_from_slice(field.as_bytes());
        }
        bytes
    }
}

fn noise(pattern: &str) -> Result<Builder<'_>> {
    Ok(Builder::new(pattern.parse()?))
}

impl Identity {
    pub fn generate() -> Result<Self> {
        let pair = noise(MESSAGE)?.generate_keypair()?;
        let public = pair.public.as_slice().try_into().map_err(|_| anyhow!("ключ не той длины"))?;
        Ok(Self { private: Zeroizing::new(pair.private.to_vec()), public: PublicKey(public) })
    }

    pub fn restore(private: &str, public: &str) -> Result<Self> {
        let private = Zeroizing::new(decode(private)?);
        if private.len() != 32 {
            bail!("ключ не той длины");
        }
        Ok(Self { private, public: PublicKey::parse(public)? })
    }

    /// Только для запечатанного хранилища.
    pub fn private_text(&self) -> Zeroizing<String> {
        Zeroizing::new(encode(&self.private))
    }

    /// Запечатывает сообщение для одного устройства.
    pub fn seal(&self, to: &PublicKey, context: Binding, text: &[u8]) -> Result<String> {
        if text.len() > MAX_TEXT {
            bail!("Сообщение слишком длинное");
        }
        let prologue = context.prologue("p2call/message/1");
        let mut state = noise(MESSAGE)?
            .local_private_key(&self.private)?
            .remote_public_key(&to.0)?
            .prologue(&prologue)?
            .build_initiator()?;
        Ok(encode(&write(&mut state, &pad(text))?))
    }

    /// Открывает сообщение и заодно убеждается, что его написал владелец ключа `from`.
    pub fn open(&self, from: &PublicKey, context: Binding, sealed: &str) -> Result<Vec<u8>> {
        let prologue = context.prologue("p2call/message/1");
        let mut state = noise(MESSAGE)?
            .local_private_key(&self.private)?
            .remote_public_key(&from.0)?
            .prologue(&prologue)?
            .build_responder()?;
        unpad(&Zeroizing::new(read(&mut state, &decode(sealed)?)?))
    }

    /// Запечатывает для одного устройства то, что какое-то время полежит у другого человека.
    /// `secret` — сменный секрет: без него копию открыл бы и позже украденный ключ.
    pub fn seal_carried(
        &self,
        to: &PublicKey,
        context: Binding,
        data: &[u8],
        secret: Option<&Secret>,
    ) -> Result<String> {
        if data.len() > MAX_CARRIED {
            bail!("Сообщение слишком длинное");
        }
        let prologue = context.prologue("p2call/carried/1");
        let mut state = self.carried(to, &prologue, secret)?.build_initiator()?;
        Ok(encode(&write(&mut state, &pad(data))?))
    }

    /// Открывает привезённое и заодно убеждается, что его запечатал владелец ключа `from`.
    pub fn open_carried(
        &self,
        from: &PublicKey,
        context: Binding,
        sealed: &str,
        secret: Option<&Secret>,
    ) -> Result<Vec<u8>> {
        let prologue = context.prologue("p2call/carried/1");
        let mut state = self.carried(from, &prologue, secret)?.build_responder()?;
        unpad(&Zeroizing::new(read(&mut state, &decode(sealed)?)?))
    }

    fn carried<'a>(
        &'a self,
        other: &'a PublicKey,
        prologue: &'a [u8],
        secret: Option<&'a Secret>,
    ) -> Result<Builder<'a>> {
        let builder = noise(if secret.is_some() { CARRIED } else { MESSAGE })?
            .local_private_key(&self.private)?
            .remote_public_key(&other.0)?
            .prologue(prologue)?;
        Ok(match secret {
            Some(secret) => builder.psk(0, secret.as_bytes())?,
            None => builder,
        })
    }

    /// Начинает звонок: возвращает незаконченное рукопожатие и предложение для собеседника.
    /// `secret` — сменный секрет: без него предложение открыл бы и позже украденный ключ.
    pub fn offer(
        &self,
        to: &PublicKey,
        context: Binding,
        note: &[u8],
        secret: Option<&Secret>,
    ) -> Result<(Offer, String)> {
        let mut state = self.call(to, context, secret)?.build_initiator()?;
        let first = write(&mut state, note)?;
        Ok((Offer(state), encode(&first)))
    }

    /// Читает предложение: что в нём и чем на него ответить.
    pub fn receive(
        &self,
        from: &PublicKey,
        context: Binding,
        offer: &str,
        secret: Option<&Secret>,
    ) -> Result<(Received, Vec<u8>)> {
        let mut state = self.call(from, context, secret)?.build_responder()?;
        let note = read(&mut state, &decode(offer)?)?;
        Ok((Received(state), note))
    }

    fn call<'a>(
        &'a self,
        other: &'a PublicKey,
        context: Binding,
        secret: Option<&'a Secret>,
    ) -> Result<CallBuilder<'a>> {
        let prologue = context.prologue("p2call/call/1");
        Ok(CallBuilder { identity: self, other, prologue, secret })
    }
}

struct CallBuilder<'a> {
    identity: &'a Identity,
    other: &'a PublicKey,
    prologue: Vec<u8>,
    secret: Option<&'a Secret>,
}

impl CallBuilder<'_> {
    fn builder(&self) -> Result<Builder<'_>> {
        let builder = noise(if self.secret.is_some() { SEALED_CALL } else { CALL })?
            .local_private_key(&self.identity.private)?
            .remote_public_key(&self.other.0)?
            .prologue(&self.prologue)?;
        Ok(match self.secret {
            Some(secret) => builder.psk(0, secret.as_bytes())?,
            None => builder,
        })
    }

    fn build_initiator(&self) -> Result<HandshakeState> {
        Ok(self.builder()?.build_initiator()?)
    }

    fn build_responder(&self) -> Result<HandshakeState> {
        Ok(self.builder()?.build_responder()?)
    }
}

/// Предложение отправлено, ждём ответа.
pub struct Offer(HandshakeState);

impl Offer {
    pub fn finish(mut self, answer: &str) -> Result<CallKey> {
        let key = Zeroizing::new(read(&mut self.0, &decode(answer)?)?);
        if key.len() != CALL_KEY {
            bail!("ключ разговора не той длины");
        }
        Ok(key)
    }
}

/// Предложение получено и подлинное; отвечать можно не сразу — например, пока идёт вызов.
pub struct Received(HandshakeState);

impl Received {
    /// Придумывает ключ разговора и запечатывает его в ответ.
    pub fn accept(mut self) -> Result<(CallKey, String)> {
        let key = Zeroizing::new(random::<CALL_KEY>()?.to_vec());
        let answer = write(&mut self.0, &key)?;
        Ok((key, encode(&answer)))
    }
}

/// Дополняет нулями до круглой длины.
fn pad(data: &[u8]) -> Zeroizing<Vec<u8>> {
    let mut padded = Zeroizing::new(Vec::with_capacity(data.len() + PADDING + 4));
    padded.extend_from_slice(&(data.len() as u32).to_le_bytes());
    padded.extend_from_slice(data);
    let full = padded.len().next_multiple_of(PADDING);
    padded.resize(full, 0);
    padded
}

fn unpad(padded: &[u8]) -> Result<Vec<u8>> {
    let (length, data) = padded.split_first_chunk().context("сообщение обрезано")?;
    let length = u32::from_le_bytes(*length) as usize;
    Ok(data.get(..length).context("сообщение обрезано")?.to_vec())
}

fn write(state: &mut HandshakeState, payload: &[u8]) -> Result<Vec<u8>> {
    let mut out = vec![0; payload.len() + 128];
    let length = state.write_message(payload, &mut out).context("не удалось зашифровать")?;
    out.truncate(length);
    Ok(out)
}

fn read(state: &mut HandshakeState, message: &[u8]) -> Result<Vec<u8>> {
    let mut out = vec![0; message.len()];
    let length = state
        .read_message(message, &mut out)
        .map_err(|_| anyhow!("не расшифровать: ключ другой или данные подменили"))?;
    out.truncate(length);
    Ok(out)
}

/// Код безопасности двух людей: одинаковый у обоих, пока никто не подменил ключи.
/// Его сверяют голосом или при встрече.
pub fn safety_code(one: (&str, &[PublicKey]), two: (&str, &[PublicKey])) -> String {
    let side = |(user, keys): (&str, &[PublicKey])| {
        let mut keys = keys.to_vec();
        keys.sort();
        let mut hash = Sha512::new();
        hash.update(b"p2call/safety/1");
        hash.update((user.len() as u32).to_le_bytes());
        hash.update(user);
        for key in keys {
            hash.update(key.0);
        }
        hash.finalize()
    };
    let mut sides = [side(one), side(two)];
    sides.sort();
    let mut hash = Sha512::new();
    sides.iter().for_each(|side| hash.update(side));
    let digest = hash.finalize();
    let groups = digest.as_slice().as_chunks::<5>().0.iter().take(12).map(|bytes| {
        let number = bytes.iter().fold(0u64, |sum, byte| sum << 8 | u64::from(*byte));
        format!("{:05}", number % 100_000)
    });
    groups.collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: Binding = Binding { id: "1", place: "", from_device: "a", to_device: "b" };

    #[test]
    fn a_carried_letter_opens_only_for_its_reader() {
        let ((anna, boris), (vera, _)) = (pair(), pair());
        let (secret, other) = (Secret::generate().unwrap(), Secret::generate().unwrap());
        for key in [Some(&secret), None] {
            let sealed = anna.seal_carried(&boris.public, HERE, b"hi", key).unwrap();
            assert_eq!(boris.open_carried(&anna.public, HERE, &sealed, key).unwrap(), b"hi");
            // Ни попутчик, ни чужое имя, ни другое место, ни другой секрет не подойдут.
            assert!(vera.open_carried(&anna.public, HERE, &sealed, key).is_err());
            assert!(boris.open_carried(&vera.public, HERE, &sealed, key).is_err());
            let there = Binding { id: "2", ..HERE };
            assert!(boris.open_carried(&anna.public, there, &sealed, key).is_err());
            assert!(boris.open_carried(&anna.public, HERE, &sealed, Some(&other)).is_err());
            assert!(boris.open(&anna.public, HERE, &sealed).is_err());
        }
        assert!(anna.seal_carried(&boris.public, HERE, &[0; MAX_CARRIED + 1], None).is_err());
    }

    fn pair() -> (Identity, Identity) {
        (Identity::generate().unwrap(), Identity::generate().unwrap())
    }

    #[test]
    fn only_the_addressee_reads_a_message() {
        let (alice, bob) = pair();
        let eve = Identity::generate().unwrap();
        let sealed = alice.seal(&bob.public, HERE, "привет".as_bytes()).unwrap();
        assert_eq!(bob.open(&alice.public, HERE, &sealed).unwrap(), "привет".as_bytes());
        assert!(eve.open(&alice.public, HERE, &sealed).is_err(), "чужой прочёл сообщение");
        assert!(alice.open(&bob.public, HERE, &sealed).is_err());
        assert!(!decode(&sealed).unwrap().windows(12).any(|part| part == "привет".as_bytes()));
    }

    #[test]
    fn sender_cannot_be_forged() {
        let (alice, bob) = pair();
        let eve = Identity::generate().unwrap();
        let forged = eve.seal(&bob.public, HERE, b"hi").unwrap();
        assert!(bob.open(&alice.public, HERE, &forged).is_err());
    }

    #[test]
    fn message_is_bound_to_its_place() {
        let (alice, bob) = pair();
        let sealed = alice.seal(&bob.public, HERE, b"hi").unwrap();
        let moved = [
            Binding { id: "2", ..HERE },
            Binding { place: "channel", ..HERE },
            Binding { from_device: "x", ..HERE },
            Binding { to_device: "x", ..HERE },
        ];
        for context in moved {
            assert!(bob.open(&alice.public, context, &sealed).is_err(), "{context:?}");
        }
        let mut bytes = decode(&sealed).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        assert!(bob.open(&alice.public, HERE, &encode(&bytes)).is_err(), "подмена не замечена");
    }

    #[test]
    fn length_is_hidden() {
        let (alice, bob) = pair();
        let length = |text: &[u8]| alice.seal(&bob.public, HERE, text).unwrap().len();
        assert_eq!(length(b"da"), length(b"net, never"));
        assert!(length(&[b'a'; MAX_TEXT]) <= 24_000, "не поместится в почтовый ящик");
        assert!(alice.seal(&bob.public, HERE, &[0; MAX_TEXT + 1]).is_err());
    }

    #[test]
    fn call_sides_agree_on_a_fresh_key() {
        let (alice, bob) = pair();
        let mut seen = Vec::new();
        for _ in 0..2 {
            let (offer, first) = alice.offer(&bob.public, HERE, b"voice", None).unwrap();
            let (received, note) = bob.receive(&alice.public, HERE, &first, None).unwrap();
            assert_eq!(note, b"voice");
            let (key, answer) = received.accept().unwrap();
            assert_eq!(*offer.finish(&answer).unwrap(), *key);
            assert_eq!(key.len(), CALL_KEY);
            seen.push(key);
        }
        assert_ne!(*seen[0], *seen[1]);
    }

    #[test]
    fn nobody_can_step_into_a_call() {
        let (alice, bob) = pair();
        let eve = Identity::generate().unwrap();
        let (offer, first) = alice.offer(&bob.public, HERE, b"", None).unwrap();
        assert!(eve.receive(&alice.public, HERE, &first, None).is_err());
        let (_, forged) = eve.offer(&bob.public, HERE, b"", None).unwrap();
        assert!(bob.receive(&alice.public, HERE, &forged, None).is_err());
        // Ответ от другого рукопожатия не подходит.
        let (_, other) = alice.offer(&bob.public, HERE, b"", None).unwrap();
        let (received, _) = bob.receive(&alice.public, HERE, &other, None).unwrap();
        let (_, answer) = received.accept().unwrap();
        assert!(offer.finish(&answer).is_err());
    }

    #[test]
    fn safety_code_is_the_same_for_both() {
        let (alice, bob) = pair();
        let eve = Identity::generate().unwrap();
        let (a, b) = (("u1", &[alice.public.clone()][..]), ("u2", &[bob.public.clone()][..]));
        let code = safety_code(a, b);
        assert_eq!(code, safety_code(b, a));
        assert_eq!(code.len(), 71, "{code}");
        assert_ne!(code, safety_code(a, ("u2", std::slice::from_ref(&eve.public))));
        let both = [bob.public.clone(), eve.public.clone()];
        let swapped = [eve.public.clone(), bob.public.clone()];
        assert_eq!(safety_code(a, ("u2", &both)), safety_code(a, ("u2", &swapped)));
        assert_ne!(code, safety_code(a, ("u2", &both)));
    }

    #[test]
    fn identity_survives_saving() {
        let (alice, bob) = pair();
        let copy = Identity::restore(&alice.private_text(), &alice.public.to_text()).unwrap();
        let sealed = bob.seal(&alice.public, HERE, b"hi").unwrap();
        assert_eq!(copy.open(&bob.public, HERE, &sealed).unwrap(), b"hi");
    }

    /// Кто украл долгий ключ, но не сменный секрет, записанное предложение не откроет.
    #[test]
    fn a_stolen_key_alone_does_not_open_a_sealed_offer() {
        let [alice, bob] = [Identity::generate().unwrap(), Identity::generate().unwrap()];
        let secret = Secret::generate().unwrap();
        let (offer, first) = alice.offer(&bob.public, HERE, b"address", Some(&secret)).unwrap();
        assert!(bob.receive(&alice.public, HERE, &first, None).is_err());
        let other = Secret::generate().unwrap();
        assert!(bob.receive(&alice.public, HERE, &first, Some(&other)).is_err());
        let (received, note) = bob.receive(&alice.public, HERE, &first, Some(&secret)).unwrap();
        assert_eq!(note, b"address");
        let (key, answer) = received.accept().unwrap();
        assert_eq!(*offer.finish(&answer).unwrap(), *key);
    }
}
