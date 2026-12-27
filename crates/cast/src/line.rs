//! Сокет, через который идут пакеты. В тестах он ещё и теряет их.

use std::io::Result;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

use tokio::net::UdpSocket;

const BUFFER: usize = 4 << 20;

pub struct Line(UdpSocket);

impl Line {
    pub fn new() -> Result<Self> {
        let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        // Полный кадр приходит разом. Откажут в месте — не беда: потерянное попросим снова.
        let place = socket2::SockRef::from(&socket);
        let _ = place.set_recv_buffer_size(BUFFER);
        let _ = place.set_send_buffer_size(BUFFER);
        socket.set_nonblocking(true)?;
        Ok(Self(UdpSocket::from_std(socket)?))
    }

    /// Отправляет сразу или никогда: сеть и так имеет право терять пакеты.
    pub async fn send(&self, data: &[u8], to: SocketAddrV4) {
        #[cfg(test)]
        if crate::tests::lost() {
            return;
        }
        let _ = self.0.send_to(data, to).await;
    }

    /// То же без ожидания: когда ждать уже некому.
    pub fn send_now(&self, data: &[u8], to: SocketAddrV4) {
        let _ = self.0.try_send_to(data, to.into());
    }

    pub async fn recv<'a>(&self, buffer: &'a mut [u8]) -> (&'a [u8], SocketAddrV4) {
        loop {
            // Ошибка тут — это отказ того, кому писали раньше: ждём дальше.
            match self.0.recv_from(buffer).await {
                Ok((size, SocketAddr::V4(from))) => return (&buffer[..size], from),
                Ok(_) => {}
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(5)).await,
            }
        }
    }

    /// Под каким адресом нас видит сервер STUN (RFC 8489).
    pub async fn ask_mirrors(&self, mirrors: &[SocketAddr], id: &[u8; 12]) {
        for mirror in mirrors {
            if let SocketAddr::V4(mirror) = mirror {
                let head = [0, 1, 0, 0, 0x21, 0x12, 0xA4, 0x42];
                self.send(&[&head[..], id].concat(), *mirror).await;
            }
        }
    }
}

/// Наш адрес из ответа STUN.
pub fn mirrored(data: &[u8], id: &[u8; 12]) -> Option<SocketAddrV4> {
    if data.get(..2)? != [1, 1] || data.get(8..20)? != id {
        return None;
    }
    let mut rest = data.get(20..)?;
    loop {
        let (head, tail) = rest.split_first_chunk::<4>()?;
        let size = usize::from(u16::from_be_bytes([head[2], head[3]]));
        let value = tail.get(..size)?;
        if head[..2] == [0, 0x20] && size == 8 && value[1] == 1 {
            let port = u16::from_be_bytes([value[2] ^ 0x21, value[3] ^ 0x12]);
            let ip = [value[4] ^ 0x21, value[5] ^ 0x12, value[6] ^ 0xA4, value[7] ^ 0x42];
            return Some(SocketAddrV4::new(ip.into(), port));
        }
        rest = tail.get(size.next_multiple_of(4)..)?;
    }
}
