//! Ход к базе, которая живёт дома у друга, в программе P2Call Media.
//!
//! Ни домена, ни открытого порта у неё нет. Есть дорога, по которой ходят звонки, а по ней идёт QUIC:
//! внутри — обычные HTTP и WebSocket. Остальному приложению достаточно порта на `127.0.0.1`. Чужую
//! базу по пути не подсунуть: отпечаток её сертификата лежит в коде подключения.

use std::fmt;
use std::future::Future;
use std::io::{self, IoSliceMut};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as Cx, Poll, ready};
use std::time::Duration;

use anyhow::{Context, Result};
use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, Endpoint, EndpointConfig, TokioRuntime, UdpPoller};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

/// Так на дороге отмечены пакеты базы.
const MARK: u8 = 0xC6;
const PROTOCOL: &[u8] = b"p2call-base/1";
const PACKET: usize = 1600;

type Asked<T> = Pin<Box<dyn Future<Output = T> + Send>>;
/// Прокладывает дорогу, если её нет, и говорит, где в неё войти.
pub type Door = Box<dyn Fn() -> Asked<Result<SocketAddrV4>> + Send + Sync>;

/// Отказ, который приложение покажет человеку: `code` поймёт [`crate::explain`].
#[derive(Debug)]
pub struct Closed(pub &'static str);

impl fmt::Display for Closed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Closed {}

struct Inner {
    print: [u8; 32],
    door: Door,
    link: Mutex<Option<(SocketAddrV4, quinn::Connection)>>,
}

/// Живёт, пока база кому-нибудь нужна.
pub struct Tunnel {
    port: u16,
    task: JoinHandle<()>,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Tunnel {
    pub fn open(print: [u8; 32], door: Door) -> Result<Self> {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let listener = TcpListener::from_std(listener)?;
        let inner = Arc::new(Inner { print, door, link: Mutex::default() });
        let task = tokio::spawn(async move {
            // Уходит туннель — рвутся и соединения в нём.
            let mut visitors = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    came = listener.accept() => match came {
                        Ok((visitor, _)) => drop(visitors.spawn(inner.clone().carry(visitor))),
                        Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                    },
                    Some(_) = visitors.join_next() => {}
                }
            }
        });
        Ok(Self { port, task })
    }

    /// Адрес базы для остального приложения.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Inner {
    async fn carry(self: Arc<Self>, mut visitor: TcpStream) {
        let _ = visitor.set_nodelay(true);
        let opened = async {
            let link = self.link().await?;
            link.open_bi().await.context("поток не открылся")
        };
        match opened.await {
            Ok((mut out, mut back)) => {
                let (mut read, mut write) = visitor.split();
                let there = async {
                    let _ = tokio::io::copy(&mut read, &mut out).await;
                    let _ = out.finish();
                };
                let here = async {
                    let _ = tokio::io::copy(&mut back, &mut write).await;
                    let _ = write.shutdown().await;
                };
                // Ответ кончился — разговор окончен, даже если просьбу ещё держат открытой.
                tokio::select! {
                    () = here => {}
                    () = async { there.await; std::future::pending::<()>().await } => {}
                }
            }
            Err(error) => {
                tracing::info!("дорога к базе: {error:#}");
                let code = error.downcast_ref::<Closed>().map_or("home_silent", |closed| closed.0);
                refuse(visitor, code).await;
            }
        }
    }

    async fn link(&self) -> Result<quinn::Connection> {
        // Дорогу прокладывает кто-то один, остальные ждут его.
        let mut known = self.link.lock().await;
        let door = (self.door)().await?;
        if let Some((at, link)) = &*known
            && *at == door
            && link.close_reason().is_none()
        {
            return Ok(link.clone());
        }
        let link = connect(door, self.print).await?;
        *known = Some((door, link.clone()));
        Ok(link)
    }
}

/// Отвечает вместо базы, чтобы приложение поняло, что случилось.
async fn refuse(mut visitor: TcpStream, code: &str) {
    let answer = async {
        let mut asked = [0; 4096];
        let _ = visitor.read(&mut asked).await?;
        let body = format!(r#"{{"code":"{code}","message":"{code}"}}"#);
        let head = format!(
            "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        visitor.write_all(format!("{head}{body}").as_bytes()).await?;
        visitor.shutdown().await?;
        while visitor.read(&mut asked).await? > 0 {}
        io::Result::Ok(())
    };
    let _ = tokio::time::timeout(Duration::from_secs(5), answer).await;
}

async fn connect(door: SocketAddrV4, print: [u8; 32]) -> Result<quinn::Connection> {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned { print, provider }))
        .with_no_client_auth();
    tls.alpn_protocols = vec![PROTOCOL.to_vec()];
    let tls = quinn::crypto::rustls::QuicClientConfig::try_from(tls)?;
    let mut config = quinn::ClientConfig::new(Arc::new(tls));
    let mut transport = quinn::TransportConfig::default();
    transport
        .max_idle_timeout(Some(Duration::from_secs(60).try_into()?))
        .keep_alive_interval(Some(Duration::from_secs(15)))
        // Пакет едет внутри дороги, и лишнего места в нём нет.
        .initial_mtu(1200)
        .mtu_discovery_config(None);
    config.transport_config(Arc::new(transport));

    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let socket = Arc::new(Marked(socket));
    let runtime = Arc::new(TokioRuntime);
    let endpoint =
        Endpoint::new_with_abstract_socket(EndpointConfig::default(), None, socket, runtime)?;
    let connecting = endpoint.connect_with(config, door.into(), "p2call.invalid")?;
    // Дорога уже есть, поэтому долгое молчание значит, что базу выключили.
    let link = tokio::time::timeout(Duration::from_secs(6), connecting).await;
    link.context("база молчит")?.context("база не впустила")
}

/// Верим не удостоверяющим центрам, а отпечатку из кода подключения.
#[derive(Debug)]
struct Pinned {
    print: [u8; 32],
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if Sha256::digest(cert.as_ref())[..] == self.print {
            return Ok(ServerCertVerified::assertion());
        }
        Err(CertificateError::ApplicationVerificationFailure.into())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("нужен TLS 1.3".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let known = &self.provider.signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, cert, signed, known)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// Обычный порт, который ставит на каждый пакет отметку базы.
#[derive(Debug)]
struct Marked(UdpSocket);

#[derive(Debug)]
struct Ready(Arc<Marked>);

impl UdpPoller for Ready {
    fn poll_writable(self: Pin<&mut Self>, cx: &mut Cx<'_>) -> Poll<io::Result<()>> {
        self.0.0.poll_send_ready(cx)
    }
}

impl AsyncUdpSocket for Marked {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(Ready(self))
    }

    fn try_send(&self, packet: &Transmit<'_>) -> io::Result<()> {
        let marked = [&[MARK], packet.contents].concat();
        self.0.try_send_to(&marked, packet.destination).map(drop)
    }

    fn poll_recv(
        &self,
        cx: &mut Cx<'_>,
        buffers: &mut [IoSliceMut<'_>],
        about: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        loop {
            let mut data = [0; PACKET];
            let mut buffer = ReadBuf::new(&mut data);
            let from = match ready!(self.0.poll_recv_from(cx, &mut buffer)) {
                Ok(from) => from,
                // Дорогу перекладывают: Windows так сообщает о пакете, который не дошёл.
                Err(error) if error.kind() == io::ErrorKind::ConnectionReset => continue,
                Err(error) => return Poll::Ready(Err(error)),
            };
            let Some(packet) = buffer.filled().strip_prefix(&[MARK]) else { continue };
            if packet.is_empty() || packet.len() > buffers[0].len() {
                continue;
            }
            buffers[0][..packet.len()].copy_from_slice(packet);
            let (len, stride) = (packet.len(), packet.len());
            about[0] = RecvMeta { addr: from, len, stride, ecn: None, dst_ip: None };
            return Poll::Ready(Ok(1));
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.local_addr()
    }
}
