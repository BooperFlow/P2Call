//! Сообщения STUN и TURN (RFC 8489 и 8656): только то, что нужно, чтобы узнать свой адрес и
//! пользоваться посредником.

use std::net::{IpAddr, SocketAddr};

use hmac::{Hmac, KeyInit, Mac};
use md5::{Digest, Md5};
use sha1::Sha1;

const COOKIE: [u8; 4] = 0x2112_A442_u32.to_be_bytes();
const HEAD: usize = 20;
const TAG: usize = 20;

pub const BINDING: u16 = 1;
pub const ALLOCATE: u16 = 3;
pub const REFRESH: u16 = 4;
pub const SEND: u16 = 6;
pub const DATA: u16 = 7;
pub const PERMIT: u16 = 8;
pub const BIND: u16 = 9;

pub const REQUEST: u16 = 0;
pub const NOTE: u16 = 0x010;
pub const DONE: u16 = 0x100;
pub const FAIL: u16 = 0x110;

pub const USERNAME: u16 = 0x06;
const INTEGRITY: u16 = 0x08;
pub const ERROR: u16 = 0x09;
pub const CHANNEL: u16 = 0x0C;
pub const LIFETIME: u16 = 0x0D;
pub const PEER: u16 = 0x12;
pub const BODY: u16 = 0x13;
pub const REALM: u16 = 0x14;
pub const NONCE: u16 = 0x15;
pub const RELAYED: u16 = 0x16;
pub const TRANSPORT: u16 = 0x19;
pub const MAPPED: u16 = 0x20;

pub type Id = [u8; 12];

/// Ключ подписи из логина и пароля. MD5 и SHA-1 здесь требует стандарт: они лишь пускают к
/// посреднику, а содержимое пакетов зашифровано отдельно.
pub fn key(user: &str, realm: &str, password: &str) -> [u8; 16] {
    Md5::digest(format!("{user}:{realm}:{password}")).into()
}

pub struct Writer(Vec<u8>);

impl Writer {
    pub fn new(kind: u16, id: &Id) -> Self {
        Self([&kind.to_be_bytes()[..], &[0, 0], &COOKIE, id].concat())
    }

    pub fn add(mut self, name: u16, value: &[u8]) -> Self {
        self.0.extend(name.to_be_bytes());
        self.0.extend((value.len() as u16).to_be_bytes());
        self.0.extend(value);
        self.0.resize(self.0.len().next_multiple_of(4), 0);
        self.measure(0);
        self
    }

    pub fn address(self, name: u16, address: SocketAddr) -> Self {
        let id: Id = self.0[8..HEAD].try_into().expect("заголовок уже есть");
        let mask = [&COOKIE[..], &id].concat();
        let hide = |ip: &[u8]| ip.iter().zip(&mask).map(|(a, b)| a ^ b).collect::<Vec<u8>>();
        let (family, ip) = match address.ip() {
            IpAddr::V4(ip) => (1, hide(&ip.octets())),
            IpAddr::V6(ip) => (2, hide(&ip.octets())),
        };
        let port = address.port().to_be_bytes();
        let head = [0, family, port[0] ^ COOKIE[0], port[1] ^ COOKIE[1]];
        self.add(name, &[&head[..], &ip].concat())
    }

    /// Длина в заголовке; `more` — сколько ещё допишут.
    fn measure(&mut self, more: usize) {
        let length = (self.0.len() - HEAD + more) as u16;
        self.0[2..4].copy_from_slice(&length.to_be_bytes());
    }

    pub fn done(self) -> Vec<u8> {
        self.0
    }

    pub fn signed(mut self, key: &[u8; 16]) -> Vec<u8> {
        self.measure(4 + TAG);
        let mut mac = Hmac::<Sha1>::new_from_slice(key).expect("годится любая длина");
        mac.update(&self.0);
        let tag = mac.finalize().into_bytes();
        self.add(INTEGRITY, &tag).0
    }
}

/// Разобранное сообщение. Сам разбор ничего не доказывает: подпись проверяет [`Reader::signed`].
pub struct Reader<'a> {
    pub kind: u16,
    pub id: Id,
    whole: &'a [u8],
    /// Имя, где начинается заголовок поля и само значение.
    fields: Vec<(u16, usize, &'a [u8])>,
}

impl<'a> Reader<'a> {
    pub fn new(whole: &'a [u8]) -> Option<Self> {
        let kind = u16::from_be_bytes(*whole.first_chunk()?);
        let length = usize::from(u16::from_be_bytes([*whole.get(2)?, *whole.get(3)?]));
        if kind >= 0x4000 || whole.get(4..8)? != COOKIE || whole.len() != HEAD + length {
            return None;
        }
        let id = whole.get(8..HEAD)?.try_into().ok()?;
        let (mut fields, mut at) = (Vec::new(), HEAD);
        while at < whole.len() {
            let head = whole.get(at..at + 4)?;
            let name = u16::from_be_bytes([head[0], head[1]]);
            let length = usize::from(u16::from_be_bytes([head[2], head[3]]));
            fields.push((name, at, whole.get(at + 4..at + 4 + length)?));
            at += 4 + length.next_multiple_of(4);
        }
        Some(Self { kind, id, whole, fields })
    }

    pub fn method(&self) -> u16 {
        self.kind & !FAIL
    }

    pub fn class(&self) -> u16 {
        self.kind & FAIL
    }

    pub fn get(&self, name: u16) -> Option<&'a [u8]> {
        self.fields.iter().find(|field| field.0 == name).map(|field| field.2)
    }

    /// Где в сообщении лежит значение.
    pub fn place(&self, name: u16) -> Option<std::ops::Range<usize>> {
        let (_, at, value) = self.fields.iter().find(|field| field.0 == name)?;
        Some(at + 4..at + 4 + value.len())
    }

    pub fn number(&self, name: u16) -> Option<u32> {
        self.get(name)?.first_chunk().map(|bytes| u32::from_be_bytes(*bytes))
    }

    pub fn address(&self, name: u16) -> Option<SocketAddr> {
        let value = self.get(name)?;
        let mask = [&COOKIE[..], &self.id].concat();
        let open: Vec<u8> = value.get(4..)?.iter().zip(&mask).map(|(a, b)| a ^ b).collect();
        let port = u16::from_be_bytes([value[2] ^ COOKIE[0], value[3] ^ COOKIE[1]]);
        let ip: IpAddr = match value[1] {
            1 => <[u8; 4]>::try_from(open).ok()?.into(),
            2 => <[u8; 16]>::try_from(open).ok()?.into(),
            _ => return None,
        };
        Some(SocketAddr::new(ip, port))
    }

    pub fn error(&self) -> Option<u16> {
        let value = self.get(ERROR)?;
        Some(u16::from(value.get(2)? & 7) * 100 + u16::from(*value.get(3)?))
    }

    pub fn signed(&self, key: &[u8; 16]) -> bool {
        let Some((_, at, tag)) = self.fields.iter().find(|field| field.0 == INTEGRITY) else {
            return false;
        };
        // Подписано всё, что до подписи, но с длиной, которая её уже считает.
        let mut said = self.whole[..*at].to_vec();
        said[2..4].copy_from_slice(&((at - HEAD + 4 + TAG) as u16).to_be_bytes());
        let mut mac = Hmac::<Sha1>::new_from_slice(key).expect("годится любая длина");
        mac.update(&said);
        mac.verify_slice(tag).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outside_address_is_read_from_the_answer() {
        // Пример из RFC 5769, раздел 2.2: 192.0.2.1:32853.
        let id = [0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6, 0x86, 0xfa, 0x87, 0xdf, 0xae];
        let head = [&[1, 1, 0, 28][..], &COOKIE, &id].concat();
        let software = [&[0x80, 0x22, 0, 11][..], b"test vector", b" "].concat();
        let address = [0, 0x20, 0, 8, 0, 1, 0xa1, 0x47, 0xe1, 0x12, 0xa6, 0x43];
        let answer = [head, software, address.to_vec()].concat();
        let read = Reader::new(&answer).unwrap();
        assert_eq!((read.kind, read.id), (BINDING | DONE, id));
        assert_eq!(read.address(MAPPED), Some("192.0.2.1:32853".parse().unwrap()));
        for length in 0..answer.len() {
            assert!(Reader::new(&answer[..length]).is_none(), "обрезанный ответ");
        }
    }

    #[test]
    fn signature_covers_everything_before_it() {
        let key = key("user", "realm", "password");
        let to: SocketAddr = "[2001:db8::1]:4000".parse().unwrap();
        let text = Writer::new(PERMIT, &[5; 12]).address(PEER, to).add(REALM, b"realm");
        let mut text = text.signed(&key);
        let read = Reader::new(&text).unwrap();
        assert!(read.signed(&key) && read.address(PEER) == Some(to));
        assert_eq!(read.get(REALM), Some(&b"realm"[..]));
        assert!(!read.signed(&[0; 16]), "чужой ключ");
        text[30] ^= 1;
        assert!(!Reader::new(&text).unwrap().signed(&key), "адрес подменили");
        assert!(!Reader::new(&Writer::new(PERMIT, &[5; 12]).done()).unwrap().signed(&key));
    }

    #[test]
    fn spoiled_packets_neither_crash_nor_pass() {
        let key = key("user", "realm", "password");
        let to: SocketAddr = "[2001:db8::1]:4000".parse().unwrap();
        let text = Writer::new(PERMIT, &[5; 12]).address(PEER, to).add(ERROR, &[0, 0, 4, 1]);
        let text = text.signed(&key);
        crate::spoil::spoil(&text, 20_000, |bad| {
            let Some(read) = Reader::new(bad) else { return };
            let _ = (read.error(), read.number(PEER), read.place(PEER), read.address(MAPPED));
            // Дописать что-то после подписи можно, а изменить подписанное нельзя.
            assert!(!read.signed(&key) || read.address(PEER) == Some(to));
        });
    }
}
