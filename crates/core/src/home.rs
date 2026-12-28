//! Базы, которые живут в P2Call Media: на домашнем компьютере, старом телефоне или VPS.
//!
//! Добираемся до них так же, как до медиасервера: прокладываем дорогу. По ней база доступна из любой
//! сети, а наружу из дома ничего не открыто.

use std::net::SocketAddrV4;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use p2c_cast::{Crossing, Far, Refused, Road};
use p2c_net::{Beacon, Closed, Connection, Home, Knock, Tunnel};
use tokio::time::sleep;

use crate::core::Core;
use crate::road::{MediaServer, PORT, beside, knock};

/// Сколько ждать сервер там, где он назван в коде или был в прошлый раз.
const NEAR: Duration = Duration::from_secs(2);
const CROSS: Duration = Duration::from_secs(20);

/// Дорога к одной базе и порт на этом устройстве, с которого она начинается.
pub(crate) struct Place {
    code: String,
    tunnel: Tunnel,
    way: Arc<Way>,
}

/// Дорога к одному серверу: базе или медиасерверу группы.
pub(crate) struct Way {
    core: Weak<Core>,
    home: Home,
    road: tokio::sync::Mutex<Option<Arc<Road>>>,
}

impl Core {
    /// Соединение, по которому до базы дойдёт обычный клиент.
    pub(crate) fn reach(self: &Arc<Self>, connection: &Connection) -> Result<Connection> {
        let Some(home) = connection.home() else { return Ok(connection.clone()) };
        let mut homes = self.homes.lock();
        let code = connection.code();
        let place = match homes.get(&connection.id()) {
            Some(place) if place.code == code => place.clone(),
            _ => {
                let print = home.print;
                let core = Arc::downgrade(self);
                let way = Arc::new(Way { core, home, road: tokio::sync::Mutex::default() });
                let known = way.clone();
                let door = Box::new(move || -> _ {
                    let way = known.clone();
                    Box::pin(async move { way.door().await }) as _
                });
                let place = Arc::new(Place { code, tunnel: Tunnel::open(print, door)?, way });
                homes.insert(connection.id(), place.clone());
                place
            }
        };
        Ok(Connection { url: place.tunnel.url(), ..connection.clone() })
    }

    /// Прокладывает дорогу заранее: первый раз на это уходит до двадцати секунд.
    pub(crate) async fn approach(&self, connection: &Connection) -> Result<()> {
        let place = self.homes.lock().get(&connection.id()).cloned();
        if let Some(place) = place {
            place.way.clone().door().await.map(drop).map_err(|error| {
                match error.is::<Closed>() {
                    true => error,
                    false => Closed("home_silent").into(),
                }
            })?;
        }
        Ok(())
    }

    pub(crate) fn leave_home(&self, base: &str) {
        self.homes.lock().remove(base);
    }

    /// Сменилась сеть: дороги, может быть, и целы, но это надо проверить.
    pub(crate) fn homes_moved(&self) {
        for place in self.homes.lock().values() {
            let way = place.way.clone();
            tokio::spawn(async move {
                if let Some(road) = &*way.road.lock().await {
                    road.doubt();
                }
            });
        }
    }
}

impl Way {
    /// Дорога к медиасерверу, который владелец дал группе.
    pub(crate) fn to(core: &Arc<Core>, server: &MediaServer) -> Arc<Self> {
        let MediaServer { host, user, password, .. } = server.clone();
        let home = Home { user, password, host, print: [0; 32] };
        Arc::new(Self { core: Arc::downgrade(core), home, road: tokio::sync::Mutex::default() })
    }

    async fn door(self: Arc<Self>) -> Result<SocketAddrV4> {
        Ok(self.road().await?.door())
    }

    pub(crate) async fn road(self: &Arc<Self>) -> Result<Arc<Road>> {
        let mut road = self.road.lock().await;
        if let Some(road) = road.as_ref().filter(|road| road.alive()) {
            return Ok(road.clone());
        }
        let core = self.core.upgrade().context("приложение закрывается")?;
        let made = match self.cross(&core, road.clone()).await {
            Err(error) if error.is::<Refused>() => return Err(Closed("home_refused").into()),
            made => made?,
        };
        *road = Some(made.clone());
        Ok(made)
    }

    async fn cross(self: &Arc<Self>, core: &Core, old: Option<Arc<Road>>) -> Result<Arc<Road>> {
        let Home { user, password, host, .. } = &self.home;
        let mut at = old.as_ref().map(|road| road.known()).unwrap_or_default();
        let host = if host.contains(':') { host.clone() } else { format!("{host}:{PORT}") };
        let found = tokio::time::timeout(NEAR, tokio::net::lookup_host(&host)).await;
        for one in found.into_iter().flatten().flatten() {
            if let std::net::SocketAddr::V4(one) = one
                && !at.contains(&one)
            {
                at.push(one);
            }
        }
        let simple = Crossing { mirrors: Vec::new(), tell: Box::new(|_| {}) };
        // База может жить и на этом же устройстве, а до своего внешнего адреса изнутри не достать.
        // Если на том же порту чужой сервер, он откажет, и ищем дальше.
        let port = host.rsplit_once(':').and_then(|(_, port)| port.parse().ok()).unwrap_or(PORT);
        if let Some(own) = beside(port).await {
            let far = Far { at: vec![own], ..Far::default() };
            if let Ok(road) = self.open(&far, &simple, NEAR, old.clone()).await {
                return Ok(road);
            }
        }
        // Дальше там, где его ждут: дома и на VPS этого достаточно.
        let far = Far { at: at.clone(), ..Far::default() };
        let refused = match self.open(&far, &simple, NEAR, old.clone()).await {
            Err(error) if !error.is::<Refused>() => None,
            Err(error) if at.iter().all(|at| !at.ip().is_private()) => return Err(error),
            // Под этим адресом в чужой сети бывает и другой сервер: спросим записку.
            Err(error) => Some(error),
            made => return made,
        };
        let nodes = core.options.nodes.clone();
        let names: Vec<&str> = nodes.iter().map(String::as_str).collect();
        let note = Beacon::new(user, password)?.look(&names).await;
        let Some(note) = note else {
            return Err(refused.unwrap_or_else(|| anyhow!("адрес сервера не нашёлся")));
        };
        let at = note.local.into_iter().chain(note.external).collect();
        let far = Far { at, external: note.external, six: note.six, hard: note.hard };
        let (user, password) = (user.clone(), password.clone());
        let tell = move |call: p2c_cast::Call| {
            let p2c_cast::Call { from, six, hard } = call;
            knock(&nodes, &user, &password, Knock { from, six, hard, road: true });
        };
        let crossing = Crossing { mirrors: core.voice.mirrors(), tell: Box::new(tell) };
        self.open(&far, &crossing, CROSS, old).await
    }

    async fn open(
        self: &Arc<Self>,
        far: &Far,
        crossing: &Crossing,
        patience: Duration,
        old: Option<Arc<Road>>,
    ) -> Result<Arc<Road>> {
        // Прежнюю дорогу чиним, а не заменяем: разговор с базой на ней не прервётся.
        if let Some(road) = old {
            road.cross(far, crossing, patience).await?;
            return Ok(road);
        }
        let way = Arc::downgrade(self);
        let lost = move || {
            if let Some(way) = way.upgrade() {
                tokio::spawn(way.mend());
            }
        };
        let Home { user, password, .. } = &self.home;
        Ok(Arc::new(Road::open(user, password, far, crossing, patience, lost).await?))
    }

    /// Дорога оборвалась. Пока база ждёт нас, её ещё можно починить незаметно.
    fn mend(self: Arc<Self>) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            for pause in [0, 2, 5, 10] {
                sleep(Duration::from_secs(pause)).await;
                match self.clone().door().await {
                    Ok(_) => return,
                    Err(error) => tracing::info!("дорога к базе: {error:#}"),
                }
            }
        })
    }
}
