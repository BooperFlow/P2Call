//! Сокет, через который идут пакеты. В тестах между ним и сетью стоит придуманный роутер.

use std::io::Result;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use tokio::net::UdpSocket;

const BUFFER: usize = 4 << 20;

#[derive(Debug)]
pub struct Wire {
    socket: UdpSocket,
    #[cfg(test)]
    pub gate: Option<SocketAddr>,
}

impl Wire {
    pub fn new(v4: bool) -> Result<Self> {
        let any: IpAddr =
            if v4 { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
        Self::at(SocketAddr::new(any, 0))
    }

    pub fn at(address: SocketAddr) -> Result<Self> {
        let socket = std::net::UdpSocket::bind(address)?;
        // Windows держит всего 64 КБ принятого: большой файл не помещался бы. Откажут — не беда.
        let _ = socket2::SockRef::from(&socket).set_recv_buffer_size(BUFFER);
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket: UdpSocket::from_std(socket)?,
            #[cfg(test)]
            gate: None,
        })
    }

    /// Ещё один такой же.
    pub fn another(&self) -> Result<Self> {
        let wire = Self::new(self.is_v4())?;
        #[cfg(test)]
        let wire = Self { gate: self.gate, ..wire };
        Ok(wire)
    }

    pub fn local(&self) -> Result<SocketAddr> {
        self.socket.local_addr()
    }

    pub fn is_v4(&self) -> bool {
        self.local().is_ok_and(|address| address.is_ipv4())
    }

    pub async fn send_to(&self, data: &[u8], to: SocketAddr) -> Result<()> {
        #[cfg(test)]
        if let Some(gate) = self.gate {
            let head = to.to_string();
            let wrapped = [&[head.len() as u8][..], head.as_bytes(), data].concat();
            return self.socket.send_to(&wrapped, gate).await.map(drop);
        }
        self.socket.send_to(data, to).await.map(drop)
    }

    pub fn try_send_to(&self, data: &[u8], to: SocketAddr) -> Result<()> {
        self.socket.try_send_to(data, to).map(drop)
    }

    pub async fn recv_from(&self, buffer: &mut [u8]) -> Result<(usize, SocketAddr)> {
        let (length, from) = self.socket.recv_from(buffer).await?;
        #[cfg(test)]
        if self.gate == Some(from) {
            let head = usize::from(buffer[0]);
            let from = std::str::from_utf8(&buffer[1..=head]).unwrap().parse().unwrap();
            buffer.copy_within(1 + head..length, 0);
            return Ok((length - 1 - head, from));
        }
        Ok((length, from))
    }
}
