//! Пакеты: из чего они состоят и как подписаны.

use std::net::{Ipv4Addr, SocketAddrV4};

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

pub const MARK: u8 = 0xC5;
pub const VERSION: u8 = 1;

pub const HELLO: u8 = 1;
pub const WELCOME: u8 = 2;
pub const OPEN: u8 = 3;
pub const OPENED: u8 = 4;
pub const JOIN: u8 = 5;
pub const JOINED: u8 = 6;
pub const REFUSED: u8 = 7;
pub const DATA: u8 = 8;
pub const CAST: u8 = 9;
pub const KEEP: u8 = 10;
pub const WANT: u8 = 11;
pub const MISS: u8 = 12;
pub const REPORT: u8 = 13;
pub const KEYASK: u8 = 14;
pub const END: u8 = 15;
pub const CALL: u8 = 16;
pub const PUNCH: u8 = 17;
pub const ROAD: u8 = 18;
pub const ROADED: u8 = 19;
pub const PASS: u8 = 20;

/// Больше в один пакет не кладём: так он пройдёт и через VPN.
pub const PIECE: usize = 1150;
/// Номер, кадр, часть, частей, метки, время.
pub const HEAD: usize = 17;
/// Столько номеров помещается в одну просьбу.
pub const ASK: usize = 64;

pub const KEY: u8 = 1;
pub const SOUND: u8 = 2;
/// Внутри новый ключ кадров, запечатанный для каждого зрителя.
pub const LOCK: u8 = 4;

pub type Nonce = [u8; 8];
pub type Session = [u8; 8];

pub fn packet(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + parts.iter().map(|part| part.len()).sum::<usize>());
    out.extend_from_slice(&[MARK, kind]);
    parts.iter().for_each(|part| out.extend_from_slice(part));
    out
}

/// Просьба представиться длиннее ответа: через сервер нельзя засыпать кого-то чужого.
pub fn hello(nonce: &Nonce) -> Vec<u8> {
    let mut out = packet(HELLO, &[nonce]);
    out.resize(64, 0);
    out
}

pub fn sign(key: &[u8], mut data: Vec<u8>) -> Vec<u8> {
    let mark = mac(key, &[&data]);
    data.extend_from_slice(&mark);
    data
}

/// Подписанное без подписи, если она верна.
pub fn signed<'a>(key: &[u8], data: &'a [u8]) -> Option<&'a [u8]> {
    let (body, mark) = data.split_at_checked(data.len().checked_sub(32)?)?;
    let mut mac = hasher(key);
    mac.update(body);
    mac.verify_slice(mark).ok()?;
    Some(body)
}

fn hasher(key: &[u8]) -> Hmac<Sha256> {
    Hmac::<Sha256>::new_from_slice(key).expect("годится ключ любой длины")
}

pub fn mac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = hasher(key);
    parts.iter().for_each(|part| mac.update(part));
    mac.finalize().into_bytes().into()
}

/// Ключ, по которому сервер пускает зрителей этого стрима.
pub fn viewer_key(password: &str, group: &[u8; 16]) -> [u8; 32] {
    mac(password.as_bytes(), &[b"p2call viewer", group])
}

/// Временный пропуск по чужой ссылке: логин и пароль на день `day`. Саму ссылку по ним не узнать.
/// Сервер принимает вчерашний, сегодняшний и завтрашний.
pub fn guest_login(user: &str, password: &str, day: u64) -> (String, String) {
    let user = format!("{user}~{day}");
    let mark = mac(password.as_bytes(), &[b"p2call guest", user.as_bytes()]);
    let password = mark[..16].iter().map(|byte| format!("{byte:02x}")).collect();
    (user, password)
}

pub fn address(data: &[u8]) -> Option<SocketAddrV4> {
    let ip = Ipv4Addr::from(*data.first_chunk::<4>()?);
    let port = u16::from_be_bytes(*data.get(4..)?.first_chunk()?);
    (!ip.is_unspecified() && port != 0).then(|| SocketAddrV4::new(ip, port))
}

pub fn addresses(list: &[SocketAddrV4]) -> Vec<u8> {
    let each = |at: &SocketAddrV4| [&at.ip().octets()[..], &at.port().to_be_bytes()].concat();
    list.iter().take(8).flat_map(each).collect()
}

pub fn number(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*data.get(at..)?.first_chunk()?))
}

pub fn numbers(data: &[u8]) -> impl Iterator<Item = u32> {
    data.as_chunks::<4>().0.iter().map(|four| u32::from_be_bytes(*four))
}

pub fn list(kind: u8, session: &Session, wanted: &[u32]) -> Vec<u8> {
    let list: Vec<u8> = wanted.iter().flat_map(|number| number.to_be_bytes()).collect();
    packet(kind, &[session, &list])
}

/// Кусочек кадра вместе с тем, что о нём знает сервер.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece<'a> {
    pub number: u32,
    /// Номер кадра; у картинки и звука счёт свой.
    pub frame: u32,
    pub part: u16,
    pub parts: u16,
    pub flags: u8,
    pub time: u32,
    pub data: &'a [u8],
}

impl<'a> Piece<'a> {
    pub fn write(&self, session: &Session) -> Vec<u8> {
        packet(
            DATA,
            &[
                session,
                &self.number.to_be_bytes(),
                &self.frame.to_be_bytes(),
                &self.part.to_be_bytes(),
                &self.parts.to_be_bytes(),
                &[self.flags],
                &self.time.to_be_bytes(),
                self.data,
            ],
        )
    }

    pub fn read(body: &'a [u8]) -> Option<Self> {
        let (head, data) = body.split_first_chunk::<HEAD>()?;
        let short = |at: usize| u16::from_be_bytes([head[at], head[at + 1]]);
        let piece = Self {
            number: number(head, 0)?,
            frame: number(head, 4)?,
            part: short(8),
            parts: short(10),
            flags: head[12],
            time: number(head, 13)?,
            data,
        };
        (piece.part < piece.parts && !data.is_empty()).then_some(piece)
    }
}

/// Насколько `one` впереди `two`: счёт пакетов идёт по кругу.
pub fn ahead(one: u32, two: u32) -> i32 {
    one.wrapping_sub(two) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// То же число проверяет и сервер: pass_test.go.
    #[test]
    fn pass_is_the_same_on_the_server() {
        let (user, password) = guest_login("p2call", "test-password", 20000);
        assert_eq!(
            (user.as_str(), password.as_str()),
            ("p2call~20000", "40f68c11394f95674d0262ee1db1081c")
        );
    }
}
