//! Знакомство с сервером: где он сейчас и пускает ли.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::net::UdpSocket;
use tokio::time::{Instant, timeout_at};

use crate::line::{Line, mirrored};
use crate::wire::*;

const REPEAT: Duration = Duration::from_millis(250);
/// Как часто повторять просьбу пойти навстречу.
pub(crate) const AGAIN: Duration = Duration::from_secs(4);
/// Ответили оба адреса — лучше домашний: до него ближе. Столько его ждём.
const NEARER: Duration = Duration::from_millis(120);

/// Свой медиасервер и чем ему представиться.
#[derive(Clone, PartialEq, Eq)]
pub struct Place {
    /// Где его искать, начиная с лучшего.
    pub at: Vec<SocketAddrV4>,
    /// Идём к нему по дороге: `at` — вход в неё, и другим он ничего не скажет.
    pub road: bool,
    pub user: String,
    pub password: String,
}

/// Сервер отказал: пробовать ещё раз незачем.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    Login,
    /// Такого стрима нет.
    Gone,
    Full,
    /// Вышел месячный лимит трафика.
    Limit,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Login => "медиасервер не принял логин или пароль",
            Self::Gone => "этого стрима на медиасервере нет",
            Self::Full => "на медиасервере не осталось места",
            Self::Limit => "на медиасервере вышел лимит трафика",
        })
    }
}

impl std::error::Error for Refused {}

/// Сервер ответил.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    /// По какому адресу мы с ним говорим.
    pub at: SocketAddrV4,
    /// Под каким его видно из интернета.
    pub external: Option<SocketAddrV4>,
    /// И какой у него в домашней сети.
    pub local: Option<SocketAddrV4>,
    pub(crate) session: Session,
}

impl Found {
    /// Соединены ли мы внутри домашней сети: тогда адрес сервера — это и наш адрес.
    pub fn at_home(&self) -> bool {
        self.local == Some(self.at) && self.external != Some(self.at)
    }
}

/// Кем представиться.
pub(crate) enum Who<'a> {
    Host { place: &'a Place, group: &'a [u8; 16] },
    Viewer { group: &'a [u8; 16], pass: &'a [u8; 32] },
}

/// Как узнать свой внешний адрес, если к серверу за роутером надо пробиваться: его передают серверу,
/// и он идёт навстречу.
pub struct Reach {
    /// Серверы STUN.
    pub mirrors: Vec<SocketAddr>,
    /// Кому сказать адрес. Зовут, только если сервер не ответил сразу.
    pub tell: Box<dyn Fn(SocketAddrV4) + Send + Sync>,
}

/// Спрашивает сервер, под какими адресами его видно. Эфир при этом не начинается.
pub async fn ask(place: &Place, reach: Option<&Reach>, patience: Duration) -> Result<Found> {
    let line = Line::new()?;
    enter(&line, &place.at, &Who::Host { place, group: &[0; 16] }, reach, patience).await
}

/// Стоит ли по этому адресу медиасервер. Для адреса своего же устройства ответ приходит сразу: если
/// порт никто не слушает, система так и говорит.
pub async fn answers(at: SocketAddrV4, patience: Duration) -> bool {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await;
    let (Ok(socket), Ok(nonce)) = (socket, p2c_crypto::random::<8>()) else { return false };
    if socket.connect(at).await.is_err() {
        return false;
    }
    let (end, mut buffer) = (Instant::now() + patience, [0; 2048]);
    while Instant::now() < end {
        if socket.send(&hello(&nonce)).await.is_err() {
            return false;
        }
        match timeout_at((Instant::now() + REPEAT).min(end), socket.recv(&mut buffer)).await {
            Ok(Ok(size)) if welcomed(&buffer[..size], &nonce).is_some() => return true,
            Ok(Err(_)) => return false,
            _ => {}
        }
    }
    false
}

/// Стучится во все адреса и входит через лучший из ответивших.
pub(crate) async fn enter(
    line: &Line,
    places: &[SocketAddrV4],
    who: &Who<'_>,
    reach: Option<&Reach>,
    patience: Duration,
) -> Result<Found> {
    let (end, id) = (Instant::now() + patience, p2c_crypto::random()?);
    let mut told: Option<(SocketAddrV4, Instant)> = None;
    let nonce: Nonce = p2c_crypto::random()?;
    let mut buffer = [0; 2048];
    let mut open: Vec<(SocketAddrV4, [u8; 16])> = Vec::new();
    // Сначала узнаём, какие адреса живы.
    while open.is_empty() {
        if Instant::now() >= end {
            bail!("медиасервер не отвечает");
        }
        for at in places {
            line.send(&hello(&nonce), *at).await;
        }
        match (reach, told) {
            (Some(reach), None) => line.ask_mirrors(&reach.mirrors, &id).await,
            // Просьба могла и потеряться.
            (Some(reach), Some((own, when))) if when.elapsed() > AGAIN => {
                told = Some((own, Instant::now()));
                (reach.tell)(own);
            }
            _ => {}
        }
        let mut wait = (Instant::now() + REPEAT).min(end);
        while let Ok((data, from)) = timeout_at(wait, line.recv(&mut buffer)).await {
            if told.is_none()
                && let Some(reach) = reach
                && let Some(own) = mirrored(data, &id)
            {
                told = Some((own, Instant::now()));
                (reach.tell)(own);
            }
            let Some(cookie) = welcomed(data, &nonce) else { continue };
            if !places.contains(&from) || open.iter().any(|(at, _)| *at == from) {
                continue;
            }
            open.push((from, cookie));
            if places.first() == Some(&from) || open.len() == places.len() {
                break;
            }
            wait = wait.min(Instant::now() + NEARER);
        }
    }
    let rank = |at: &SocketAddrV4| places.iter().position(|place| place == at);
    open.sort_by_key(|(at, _)| rank(at));
    let mut last = None;
    for (at, cookie) in open {
        match present(line, at, cookie, who, end).await {
            Ok(found) => return Ok(found),
            Err(error) => last = Some(error),
        }
    }
    Err(last.context("медиасервер не отвечает")?)
}

pub(crate) fn welcomed(data: &[u8], nonce: &Nonce) -> Option<[u8; 16]> {
    let body = data.strip_prefix(&[MARK, WELCOME])?.strip_prefix(nonce)?;
    let (cookie, version) = body.split_first_chunk::<16>()?;
    (version.first() == Some(&VERSION)).then_some(*cookie)
}

async fn present(
    line: &Line,
    at: SocketAddrV4,
    mut cookie: [u8; 16],
    who: &Who<'_>,
    end: Instant,
) -> Result<Found> {
    let mut buffer = [0; 2048];
    // Каждому адресу — своя часть срока: первый мог и обмануть.
    let end = end.min(Instant::now() + Duration::from_secs(2));
    while Instant::now() < end {
        let nonce: Nonce = p2c_crypto::random()?;
        let (key, request, answer) = match who {
            Who::Host { place, group } => {
                let user = place.user.as_bytes();
                let length = u8::try_from(user.len()).context("логин слишком длинный")?;
                let parts = [&cookie[..], &nonce, &group[..], &[length], user];
                (place.password.as_bytes(), packet(OPEN, &parts), OPENED)
            }
            Who::Viewer { group, pass } => {
                (&pass[..], packet(JOIN, &[&cookie, &nonce, &group[..]]), JOINED)
            }
        };
        line.send(&sign(key, request), at).await;
        let wait = (Instant::now() + REPEAT).min(end);
        while let Ok((data, from)) = timeout_at(wait, line.recv(&mut buffer)).await {
            if from != at {
                continue;
            }
            if let Some(why) =
                data.strip_prefix(&[MARK, REFUSED]).and_then(|b| b.strip_prefix(&nonce))
            {
                match why.first() {
                    Some(1) => {
                        // Адрес сменился или прошла минута: представляемся заново.
                        line.send(&hello(&nonce), at).await;
                        continue;
                    }
                    Some(2) => return Err(Refused::Login.into()),
                    Some(3) => return Err(Refused::Gone.into()),
                    Some(4) => return Err(Refused::Full.into()),
                    _ => return Err(Refused::Limit.into()),
                }
            }
            if let Some(fresh) = welcomed(data, &nonce) {
                cookie = fresh;
                break;
            }
            let body = signed(key, data).and_then(|data| data.strip_prefix(&[MARK, answer]));
            let Some(body) = body.and_then(|body| body.strip_prefix(&nonce)) else { continue };
            let Some((session, rest)) = body.split_first_chunk::<8>() else { continue };
            return Ok(Found {
                at,
                session: *session,
                external: address(rest),
                local: rest.get(6..).and_then(address),
            });
        }
    }
    bail!("медиасервер не отвечает")
}
