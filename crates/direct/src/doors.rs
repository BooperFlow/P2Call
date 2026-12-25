//! Адреса, по которым до нас можно достучаться.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use anyhow::{Result, bail};
use tokio::net::UdpSocket;
use tokio::time::{Instant, timeout_at};

/// Сколько ждать ответа STUN: свои адреса уже известны, а без внешнего часто можно обойтись.
const STUN: Duration = Duration::from_millis(900);
const REPEAT: Duration = Duration::from_millis(250);
const BUFFER: usize = 4 << 20;
const COOKIE: [u8; 4] = 0x2112_A442_u32.to_be_bytes();

/// Открытые сокеты и адреса, под которыми их видно снаружи.
pub struct Doors {
    pub(crate) sockets: Vec<UdpSocket>,
    pub addresses: Vec<SocketAddr>,
}

impl Doors {
    /// `servers` — серверы STUN: по ответу любого узнаём свой внешний адрес.
    pub async fn open(servers: &[SocketAddr]) -> Result<Self> {
        let mut doors = Self { sockets: Vec::new(), addresses: Vec::new() };
        let any = [IpAddr::V4(Ipv4Addr::UNSPECIFIED), IpAddr::V6(Ipv6Addr::UNSPECIFIED)];
        for any in any {
            // IPv6 есть не везде, и это не беда.
            let Ok(socket) = UdpSocket::bind((any, 0)).await else { continue };
            // Windows держит всего 64 КБ принятого: большой файл не помещался бы. Откажут — не беда.
            let _ = socket2::SockRef::from(&socket).set_recv_buffer_size(BUFFER);
            let port = socket.local_addr()?.port();
            if let Some(ip) = own_address(any).await {
                doors.add(SocketAddr::new(ip, port));
            }
            doors.sockets.push(socket);
        }
        if doors.sockets.is_empty() {
            bail!("система не дала открыть сокет");
        }
        for socket in &doors.sockets {
            let v4 = socket.local_addr()?.is_ipv4();
            let fitting: Vec<_> = servers.iter().filter(|s| s.is_ipv4() == v4).copied().collect();
            if let Some(address) = outside(socket, &fitting).await
                && !doors.addresses.contains(&address)
            {
                doors.addresses.push(address);
            }
        }
        Ok(doors)
    }

    fn add(&mut self, address: SocketAddr) {
        if !self.addresses.contains(&address) {
            self.addresses.push(address);
        }
    }
}

/// С какого адреса система пошла бы в интернет. Пакетов при этом не отправляется.
async fn own_address(any: IpAddr) -> Option<IpAddr> {
    let probe = UdpSocket::bind((any, 0)).await.ok()?;
    let far: IpAddr = match any {
        IpAddr::V4(_) => Ipv4Addr::new(8, 8, 8, 8).into(),
        IpAddr::V6(_) => Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888).into(),
    };
    let found = match probe.connect((far, 53)).await {
        Ok(()) => probe.local_addr().ok()?.ip(),
        // Сети нет: остаются программы на этом же компьютере.
        Err(_) if any.is_ipv4() => Ipv4Addr::LOCALHOST.into(),
        Err(_) => return None,
    };
    (!found.is_unspecified()).then_some(found)
}

async fn outside(socket: &UdpSocket, servers: &[SocketAddr]) -> Option<SocketAddr> {
    if servers.is_empty() {
        return None;
    }
    let id = p2c_crypto::random::<12>().ok()?;
    let request = [&[0, 1, 0, 0][..], &COOKIE, &id].concat();
    let end = Instant::now() + STUN;
    let mut answer = [0; 512];
    loop {
        for server in servers.iter().take(3) {
            let _ = socket.send_to(&request, server).await;
        }
        let again = (Instant::now() + REPEAT).min(end);
        while let Ok(got) = timeout_at(again, socket.recv_from(&mut answer)).await {
            // В Windows ошибка здесь означает лишь, что один из серверов недоступен.
            let Ok((length, from)) = got else { continue };
            if servers.contains(&from)
                && let Some(address) = mapped(&answer[..length], &id)
            {
                return Some(address);
            }
        }
        if Instant::now() >= end {
            return None;
        }
    }
}

/// Внешний адрес из ответа STUN (RFC 8489, XOR-MAPPED-ADDRESS).
fn mapped(answer: &[u8], id: &[u8; 12]) -> Option<SocketAddr> {
    if answer.get(..2)? != [1, 1] || answer.get(4..8)? != COOKIE || answer.get(8..20)? != id {
        return None;
    }
    let mut rest = &answer[20..];
    while let Some((head, body)) = rest.split_first_chunk::<4>() {
        let length = usize::from(u16::from_be_bytes([head[2], head[3]]));
        let value = body.get(..length)?;
        if head[..2] == [0, 0x20] {
            let mask = [&COOKIE[..], id].concat();
            let open: Vec<u8> = value.get(4..)?.iter().zip(&mask).map(|(a, b)| a ^ b).collect();
            let port = u16::from_be_bytes([value[2] ^ COOKIE[0], value[3] ^ COOKIE[1]]);
            let ip: IpAddr = match value[1] {
                1 => <[u8; 4]>::try_from(open).ok()?.into(),
                2 => <[u8; 16]>::try_from(open).ok()?.into(),
                _ => return None,
            };
            return Some(SocketAddr::new(ip, port));
        }
        rest = body.get(length.next_multiple_of(4)..)?;
    }
    None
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
        assert_eq!(mapped(&answer, &id), Some("192.0.2.1:32853".parse().unwrap()));
        assert_eq!(mapped(&answer, &[0; 12]), None, "ответ на чужой вопрос");
        for length in 0..answer.len() {
            assert_eq!(mapped(&answer[..length], &id), None);
        }
    }
}
