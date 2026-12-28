//! Состояние приложения и связь с сервером.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use futures_util::future::BoxFuture;
use p2c_calls::IceServer;
use p2c_crypto::Identity;
use p2c_direct::Scope;
use p2c_net::{Client, News, Realtime};
use parking_lot::{Mutex, RwLock};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;

use crate::history::History;
use crate::keys::{Guard, Locked};
use crate::lock::Watch;
use crate::model::*;
use crate::open::{OPEN, Rendezvous};
use crate::post::Post;
use crate::road::{Media, Visits};
use crate::shelf::{Disk, Folders, Shelf};
use crate::store::{Account, Cues, Nav, Person, Settings, Store, Trust};
use crate::voice::Voice;
use p2c_audio::Cue;

/// Как часто смотреть, не перешёл ли компьютер в другую сеть. Пакетов это не требует.
#[cfg(not(target_os = "android"))]
const LOOK_AROUND: Duration = Duration::from_secs(3);
/// Как часто обращаться к базе, чтобы она не уснула, и когда пробовать снова после неудачи.
const KNOCK: Duration = Duration::from_secs(24 * 3600);
const KNOCK_START: Duration = Duration::from_secs(30);
const KNOCK_RETRY: Duration = Duration::from_secs(1800);

pub struct Options {
    /// Папка с данными приложения.
    pub dir: PathBuf,
    /// Кому доверить ключ хранилища.
    pub guard: Guard,
    /// Публичные узлы, пока человек не выбрал свои.
    pub nodes: Vec<String>,
    /// Где искать соседей.
    pub near: Scope,
    /// Как открывать файлы, которыми делятся.
    pub disk: Arc<dyn Disk>,
    /// Сколько письмо ждёт получателя, прежде чем его отдадут попутчикам.
    pub lend_after: Duration,
}

impl Options {
    pub fn new(dir: PathBuf, guard: Guard) -> Self {
        let nodes = p2c_net::NODES.map(str::to_owned).to_vec();
        let (disk, lend_after) = (Arc::new(Folders), Duration::from_secs(20));
        Self { dir, guard, nodes, near: Scope::Network, disk, lend_after }
    }
}

/// Какой дорогой идут сигналы. Звонкам и почте это безразлично.
pub(crate) enum Way {
    Base {
        client: Arc<Client>,
        realtime: Realtime,
    },
    /// Без аккаунта: через публичные узлы и локальную сеть.
    Open(Arc<Rendezvous>),
}

type Emit = Box<dyn Fn(Event) + Send + Sync>;

pub struct Core {
    pub(crate) options: Options,
    emit: Emit,
    vault: OnceLock<Vault>,
    problem: Mutex<Option<String>>,
    /// Хранилище закрыто паролем, и его ждут от человека.
    asks_password: AtomicBool,
    opening: Mutex<()>,
    /// Базы, в которые выполнен вход.
    sessions: RwLock<BTreeMap<String, Arc<Online>>>,
    /// Дороги к базам, которые живут у кого-то дома.
    pub(crate) homes: Mutex<HashMap<String, Arc<crate::home::Place>>>,
    pub(crate) voice: Arc<Voice>,
    /// Открытый на экране разговор и его база: новое в нём сразу прочитано.
    viewing: Mutex<Option<(String, String)>>,
    pub(crate) guard: Watch,
    dirty: Arc<Notify>,
    /// Появилось сообщение, которое удалится само.
    pub(crate) clock: Arc<Notify>,
    /// Письма в бутылках: общие для всех баз.
    pub(crate) mesh: Mutex<crate::mesh::Mesh>,
    pub(crate) flashes: mpsc::UnboundedSender<crate::mesh::Flash>,
}

pub(crate) struct Vault {
    pub store: Arc<Store>,
    pub history: Mutex<History>,
}

/// Вход в одну из баз или жизнь без аккаунта: всё, что живёт от входа до выхода.
pub(crate) struct Online {
    /// Какая это база; [`OPEN`] — никакой.
    pub base: String,
    pub way: Way,
    pub user: String,
    /// Под этим именем аккаунт лежит в хранилище.
    pub account: String,
    pub identity: Identity,
    device: RwLock<Option<String>>,
    pub connected: Mutex<bool>,
    /// Когда спрашивали ключи каждого человека.
    pub met: Mutex<HashMap<String, Instant>>,
    /// Кто на связи на каждом сервере.
    pub here: Mutex<BTreeMap<String, Here>>,
    /// Каналы присутствия этих серверов.
    pub topics: Mutex<BTreeMap<String, String>>,
    pub posts: Mutex<HashMap<String, mpsc::UnboundedSender<Post>>>,
    /// Прямые соединения, по которым идут сообщения.
    pub mail: Mutex<crate::mail::Post>,
    /// Чужие письма, которые мы везём, и свои, отданные другим.
    pub carry: Mutex<crate::carry::Carry>,
    /// Незнакомые люди этой базы, через которых ходят бутылки.
    pub helpers: Mutex<crate::helper::Helpers>,
    /// Пора поискать помощников.
    pub relays: Arc<Notify>,
    /// Уже известно, есть ли у базы медиасервер.
    pub ice_known: AtomicBool,
    /// Пора разобрать очередь писем.
    pub mailbox: Arc<Notify>,
    /// Фото и файлы, которые сейчас в пути.
    pub shelf: Mutex<Shelf>,
    /// Пора разобрать файлы.
    pub lorry: Arc<Notify>,
    /// Пора проложить дороги для звонка.
    pub roads: Arc<Notify>,
    /// Свой медиасервер.
    pub media: Mutex<Media>,
    /// Медиасерверы, которые владельцы групп дали участникам.
    pub lent: Mutex<crate::lent::LentAll>,
    /// Дороги к медиасерверам собеседников.
    pub visits: Mutex<Visits>,
    /// Перенос переписки между своими устройствами.
    pub past: Mutex<crate::past::Past>,
    /// STUN- и TURN-серверы владельца базы; пусто — общедоступные.
    pub ice: RwLock<Vec<IceServer>>,
    /// Пора сверить знакомых с сервером.
    pub contacts: Arc<Notify>,
    /// Список серверов мог устареть.
    pub servers: Arc<Notify>,
    /// Список обновляют по одному: опоздавший ответ не должен затереть свежий.
    pub refreshing: tokio::sync::Mutex<()>,
    /// Какие пропуска и ключи серверов уже отправили: сервер, номер ключа и устройство.
    pub passes: Mutex<BTreeSet<(String, u32, String)>>,
    work: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl Online {
    pub fn new(
        base: &str,
        way: Way,
        user: String,
        account: String,
        identity: Identity,
        device: Option<String>,
    ) -> Self {
        Self {
            base: base.to_owned(),
            way,
            user,
            account,
            identity,
            device: RwLock::new(device),
            connected: Mutex::default(),
            met: Mutex::default(),
            here: Mutex::default(),
            topics: Mutex::default(),
            posts: Mutex::default(),
            mail: Mutex::default(),
            carry: Mutex::default(),
            helpers: Mutex::default(),
            relays: Arc::default(),
            ice_known: AtomicBool::default(),
            mailbox: Arc::default(),
            shelf: Mutex::default(),
            lorry: Arc::default(),
            roads: Arc::default(),
            media: Mutex::default(),
            lent: Mutex::default(),
            visits: Mutex::default(),
            past: Mutex::default(),
            ice: RwLock::default(),
            contacts: Arc::default(),
            servers: Arc::default(),
            refreshing: tokio::sync::Mutex::default(),
            passes: Mutex::default(),
            work: Mutex::default(),
        }
    }

    /// Задачи, которые закончатся вместе с этим входом.
    pub fn work(&self, tasks: impl IntoIterator<Item = tokio::task::JoinHandle<()>>) {
        self.work.lock().extend(tasks);
    }

    /// Пусто, пока сервер не узнал это устройство.
    pub fn device(&self) -> Option<String> {
        self.device.read().clone()
    }

    /// Сервер базы; у тех, кто без аккаунта, его нет.
    pub fn client(&self) -> Result<&Arc<Client>> {
        match &self.way {
            Way::Base { client, .. } => Ok(client),
            Way::Open(_) => bail!("Это доступно только в базах"),
        }
    }

    pub fn open(&self) -> Option<&Arc<Rendezvous>> {
        match &self.way {
            Way::Base { .. } => None,
            Way::Open(open) => Some(open),
        }
    }

    /// Передаёт устройству сигнал: напрямую, если соединение уже есть, и тогда сервер о нём не
    /// узнает, а иначе через сервер. Подлинность проверит получатель.
    pub async fn signal(&self, from: &str, to: &str, body: &Value) -> Result<()> {
        let mut body = body.clone();
        // Подтверждение могло потеряться: по метке получатель узнает повтор.
        body["n"] = json!(uuid::Uuid::new_v4());
        let told = self.mail.lock().tell(to, &body);
        if let Some(told) = told
            && matches!(tokio::time::timeout(DIRECT, told).await, Ok(Ok(())))
        {
            return Ok(());
        }
        let body = &body;
        match &self.way {
            Way::Base { client, .. } => {
                let arguments = json!({ "p_from": from, "p_to": to, "p_body": body });
                // Ответ «нет» значит, что устройства больше нет или нас там не ждут. Новый список
                // ключей всё расставит по местам.
                client.call::<bool>("signal", arguments).await.map(drop)
            }
            Way::Open(open) => open.signal(&self.identity, to, body).await,
        }
    }
}

impl Online {
    /// Соединение пропало: проверяет остальные и связь с сервером, не дожидаясь их молчания.
    pub(crate) fn recheck(&self) {
        self.mail.lock().check();
        match &self.way {
            Way::Base { realtime, .. } => realtime.check(),
            Way::Open(open) => open.nodes.check(),
        }
    }
}

impl Drop for Online {
    fn drop(&mut self) {
        self.work.get_mut().iter().for_each(tokio::task::JoinHandle::abort);
    }
}

/// Сколько ждать, что сигнал дойдёт напрямую.
const DIRECT: Duration = Duration::from_millis(1500);

/// Под каким именем аккаунт лежит в хранилище.
pub(crate) fn account_name(host: &str, user: &str) -> String {
    format!("{host}/{user}")
}

pub(crate) fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64
}

impl Core {
    /// Звать из рантайма tokio.
    pub fn new(options: Options, emit: Emit) -> Result<Arc<Self>> {
        let (flashes, thrown) = mpsc::unbounded_channel();
        let core = Arc::new_cyclic(|weak| Self {
            options,
            emit,
            vault: OnceLock::new(),
            problem: Mutex::default(),
            asks_password: AtomicBool::default(),
            opening: Mutex::default(),
            sessions: RwLock::default(),
            homes: Mutex::default(),
            voice: Voice::new(weak.clone()),
            viewing: Mutex::default(),
            guard: Watch::default(),
            dirty: Arc::default(),
            clock: Arc::default(),
            mesh: Mutex::default(),
            flashes,
        });
        core.voice.start()?;
        core.unlock();

        let (weak, dirty) = (Arc::downgrade(&core), core.dirty.clone());
        tokio::spawn(async move {
            loop {
                dirty.notified().await;
                // Перемены часто идут пачками, а рисовать их хватит и раз.
                tokio::time::sleep(Duration::from_millis(30)).await;
                let Some(core) = weak.upgrade() else { return };
                core.emit(Event::State(Box::new(core.state())));
            }
        });
        core.keep_time();
        core.keep_mesh(thrown);
        core.watch_idle();
        let weak = Arc::downgrade(&core);
        tokio::spawn(async move {
            let mut woken = HashMap::new();
            loop {
                tokio::time::sleep(KNOCK_START).await;
                let Some(core) = weak.upgrade() else { return };
                core.keep_awake(&mut woken).await;
                drop(core);
                tokio::time::sleep(KNOCK_RETRY).await;
            }
        });
        // Android о смене сети говорит сам, а компьютеры приходится спрашивать.
        #[cfg(not(target_os = "android"))]
        core.watch_network();
        Ok(core)
    }

    #[cfg(not(target_os = "android"))]
    fn watch_network(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut last = p2c_direct::home();
            let mut before = last;
            loop {
                tokio::time::sleep(LOOK_AROUND).await;
                let now = p2c_direct::home();
                // Верим, только увидев одно и то же дважды: система могла ошибиться на миг. А если
                // сети нет совсем, подождём, какой она вернётся.
                let steady = std::mem::replace(&mut before, now) == now;
                if now == last || now == (None, None) || !steady {
                    continue;
                }
                let moved =
                    last.0.is_some() && last.0 != now.0 || last.1.is_some() && last.1 != now.1;
                last = now;
                let Some(core) = weak.upgrade() else { return };
                if moved {
                    tracing::info!("сеть сменилась");
                    core.network_changed();
                }
            }
        });
    }

    /// Обращается к каждой базе хотя бы раз в сутки, даже если в неё не вошли: бесплатный проект
    /// Supabase засыпает после недели тишины, а открытое соединение тишину не нарушает.
    async fn keep_awake(self: &Arc<Self>, woken: &mut HashMap<String, SystemTime>) {
        let Ok(vault) = self.vault() else { return };
        for base in vault.store.read(|saved| saved.bases.clone()) {
            // Часы настоящие, а не от запуска: спящий компьютер время от запуска не считает.
            let fresh = |at: &SystemTime| at.elapsed().is_ok_and(|passed| passed < KNOCK);
            if woken.get(&base.id).is_some_and(fresh) {
                continue;
            }
            let knock = async {
                match self.online(&base.id) {
                    Ok(online) => online.client()?.call::<Value>("me", json!({})).await?,
                    Err(_) => {
                        let server = p2c_net::Connection::parse(&base.code)?;
                        if server.home().is_some() {
                            return Ok(()); // такая не засыпает
                        }
                        json!(Client::new(server, None, Box::new(|_| {}))?.version().await?)
                    }
                };
                anyhow::Ok(())
            };
            match knock.await {
                Ok(()) => drop(woken.insert(base.id, SystemTime::now())),
                Err(error) => tracing::info!("проверка базы: {}", p2c_net::explain(&error)),
            }
        }
    }

    /// Открывает хранилище и продолжает с того места, где остановились.
    pub fn unlock(self: &Arc<Self>) {
        let opened = self.open_vault(None);
        // Пароля ещё не спросили: это не беда, о которой надо говорить.
        let asks = opened.as_ref().is_err_and(|error| error.is::<Locked>());
        self.asks_password.store(asks, Ordering::Relaxed);
        *self.problem.lock() = opened.err().filter(|_| !asks).map(|error| format!("{error:#}"));
        self.go_on();
    }

    pub(crate) fn open_vault(&self, password: Option<&str>) -> Result<()> {
        let _turn = self.opening.lock();
        if self.vault.get().is_some() {
            return Ok(());
        }
        let store = Store::open(&self.options.dir, self.options.guard, password)?;
        let history = History::new(self.options.dir.join("history"), store.sealer())?;
        self.voice.audio.apply(&store.read(|saved| saved.settings.audio.clone()));
        self.guard.awake();
        let _ = self.vault.set(Vault { store: Arc::new(store), history: Mutex::new(history) });
        self.load_mesh();
        Ok(())
    }

    pub(crate) fn go_on(self: &Arc<Self>) {
        self.finish_reseal();
        let bases = match self.vault.get() {
            Some(vault) => vault.store.read(|saved| saved.bases.clone()),
            None => Vec::new(),
        };
        for base in bases {
            if self.online(&base.id).is_err()
                && let Err(error) = self.resume(&base.id)
            {
                // Беда с одной базой не должна мешать остальным.
                self.notice(true, format!("{}: {}", base.id, p2c_net::explain(&error)));
            }
        }
        if self.online(OPEN).is_err()
            && let Err(error) = self.resume_open()
        {
            self.notice(true, p2c_net::explain(&error));
        }
        self.touch();
    }

    pub(crate) fn vault(&self) -> Result<&Vault> {
        self.vault.get().context("Хранилище ещё не открыто")
    }

    pub(crate) fn online(&self, base: &str) -> Result<Arc<Online>> {
        self.sessions.read().get(base).cloned().context("Вы не вошли в аккаунт")
    }

    pub(crate) fn everywhere(&self) -> Vec<Arc<Online>> {
        self.sessions.read().values().cloned().collect()
    }

    pub(crate) fn emit(&self, event: Event) {
        (self.emit)(event);
    }

    pub(crate) fn notice(&self, error: bool, text: impl Into<String>) {
        self.emit(Event::Notice { error, text: text.into() });
    }

    /// Состояние изменилось: интерфейс узнает об этом чуть позже, вместе с другими переменами.
    pub(crate) fn touch(&self) {
        self.dirty.notify_one();
    }

    pub(crate) fn account<T>(&self, online: &Online, look: impl FnOnce(&Account) -> T) -> T {
        let empty = Account::default();
        match self.vault.get() {
            Some(vault) => vault
                .store
                .read(|saved| look(saved.accounts.get(&online.account).unwrap_or(&empty))),
            None => look(&empty),
        }
    }

    pub(crate) fn change_account<T>(
        &self,
        online: &Online,
        edit: impl FnOnce(&mut Account) -> T,
    ) -> Result<T> {
        let result = self
            .vault()?
            .store
            .change(|saved| edit(saved.accounts.entry(online.account.clone()).or_default()));
        self.touch();
        Ok(result)
    }

    // ---------------------------------------------------------------- связь

    /// Заводит сеанс: дальше он сам держит связь и разбирает новости.
    pub(crate) fn go_online(
        self: &Arc<Self>,
        base: &str,
        client: Arc<Client>,
        user: String,
    ) -> Result<()> {
        let account = account_name(base, &user);
        let (identity, device) = self.vault()?.store.change(|saved| {
            let account = saved.accounts.entry(account.clone()).or_default();
            account.identity().map(|identity| (identity, account.device.clone()))
        })?;
        let (to_news, news) = mpsc::unbounded_channel();
        let way = Way::Base { realtime: Realtime::start(client.clone(), to_news), client };
        let online = self.begin(Online::new(base, way, user, account, identity, device));
        let (core, session) = (Arc::downgrade(self), Arc::downgrade(&online));
        let work = tokio::spawn(async move {
            let mut news = news;
            {
                let mut pause = Duration::from_secs(1);
                loop {
                    let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) else {
                        return;
                    };
                    match core.introduce(&online).await {
                        Ok(()) => break,
                        Err(error) => tracing::info!("устройство: {}", p2c_net::explain(&error)),
                    }
                    drop((core, online));
                    tokio::time::sleep(pause).await;
                    pause = (pause * 2).min(Duration::from_secs(30));
                }
            }
            while let Some(news) = news.recv().await {
                let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) else {
                    return;
                };
                core.on_news(&online, news).await;
            }
        });
        online.work([
            work,
            self.keep_servers(&online),
            self.keep_contacts(&online),
            self.keep_mail(&online),
            self.keep_files(&online),
            self.keep_roads(&online),
            self.keep_helpers(&online),
        ]);
        self.touch();
        Ok(())
    }

    /// Новый вход занимает место прежнего.
    pub(crate) fn begin(&self, online: Online) -> Arc<Online> {
        let online = Arc::new(online);
        self.load_carry(&online);
        let before = self.sessions.write().insert(online.base.clone(), online.clone());
        if let Some(before) = before {
            self.voice.reset(before);
        }
        online
    }

    /// Работа, которую просят сделать, когда до неё дойдут руки. Просьбы подряд сливаются в одну.
    fn keep<W>(
        self: &Arc<Self>,
        online: &Arc<Online>,
        bell: fn(&Online) -> &Arc<Notify>,
        work: W,
    ) -> tokio::task::JoinHandle<()>
    where
        W: for<'a> Fn(&'a Arc<Self>, &'a Arc<Online>) -> BoxFuture<'a, ()> + Send + 'static,
    {
        let (core, session) = (Arc::downgrade(self), Arc::downgrade(online));
        let bell = bell(online).clone();
        tokio::spawn(async move {
            loop {
                bell.notified().await;
                tokio::time::sleep(Duration::from_millis(200)).await;
                let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) else {
                    return;
                };
                work(&core, &online).await;
            }
        })
    }

    fn keep_servers(self: &Arc<Self>, online: &Arc<Online>) -> tokio::task::JoinHandle<()> {
        self.keep(
            online,
            |online| &online.servers,
            |core, online| Box::pin(core.refresh_servers(online)),
        )
    }

    fn keep_contacts(self: &Arc<Self>, online: &Arc<Online>) -> tokio::task::JoinHandle<()> {
        self.keep(
            online,
            |online| &online.contacts,
            |core, online| {
                Box::pin(async move {
                    // Неудача не страшна: при следующей связи всё сверится снова.
                    if let Err(error) = core.sync_contacts(online).await {
                        tracing::info!("знакомые: {}", p2c_net::explain(&error));
                    }
                })
            },
        )
    }

    pub(crate) fn go_offline(&self, online: &Arc<Online>) {
        self.voice.reset(online.clone());
        online.mail.lock().hang_up(None);
        *online.helpers.lock() = Default::default();
        {
            let mut sessions = self.sessions.write();
            // В эту же базу могли успеть войти заново.
            if sessions.get(&online.base).is_some_and(|known| Arc::ptr_eq(known, online)) {
                sessions.remove(&online.base);
            }
        }
        self.viewing.lock().take_if(|(base, _)| *base == online.base);
        self.touch();
    }

    /// Сообщает серверу ключ этого устройства.
    async fn introduce(&self, online: &Online) -> Result<()> {
        let key = online.identity.public.to_text();
        let device = match online.client()?.call("register_device", json!({ "p_key": key })).await {
            Ok(device) => device,
            // Перезапусков было слишком много, но устройство сервер уже знает.
            Err(_) if online.device().is_some() => String::new(),
            Err(error) => return Err(error),
        };
        if !device.is_empty() {
            // Если устройство отвязывали, номер у него теперь новый.
            *online.device.write() = Some(device.clone());
            self.change_account(online, |account| account.device = Some(device))?;
        }
        if let Way::Base { realtime, .. } = &online.way {
            realtime.join(format!("user:{}", online.user), None);
        }
        Ok(())
    }

    async fn on_news(self: &Arc<Self>, online: &Arc<Online>, news: News) {
        match news {
            News::Ready { topic } if topic.starts_with("user:") => {
                *online.connected.lock() = true;
                self.back_online(online);
                self.touch();
                self.catch_up(online).await;
            }
            News::Ready { topic } => {
                if let Some(server) = self.server_of(online, &topic) {
                    self.tell_place(online, &server);
                    // Пока мы подписывались, туда мог кто-то войти, и этой новости мы не слышали.
                    online.servers.notify_one();
                }
            }
            News::Lost => {
                *online.connected.lock() = false;
                online.mail.lock().check();
                self.touch();
            }
            News::Event { topic, event, payload } => match event.as_str() {
                "signal" if topic.starts_with("user:") => self.on_signal(online, payload).await,
                "relay" if topic.starts_with("user:") => {
                    if let Err(error) = self.on_relay(online, payload).await {
                        tracing::info!("помощник: {}", p2c_net::explain(&error));
                    }
                }
                "servers" | "changed" => self.refresh_servers(online).await,
                "contacts" if topic.starts_with("user:") => online.contacts.notify_one(),
                _ => {}
            },
            News::Presence { topic, people } => {
                let Some(server) = self.server_of(online, &topic) else { return };
                let here = people.into_iter().map(|(device, state)| {
                    (device, serde_json::from_value(state).unwrap_or_default())
                });
                let here: Here = here.collect();
                self.get_acquainted(online, &server, &here).await;
                self.adopt_presence(online, server, here);
            }
        }
    }

    /// Кто теперь на связи на этом сервере.
    pub(crate) fn adopt_presence(&self, online: &Online, server: String, here: Here) {
        {
            {
                let present: BTreeSet<String> = here.keys().cloned().collect();
                let before = online.here.lock().insert(server, here).unwrap_or_default();
                let fresh: BTreeSet<String> =
                    present.into_iter().filter(|device| !before.contains_key(device)).collect();
                if !fresh.is_empty() {
                    online.mail.lock().wake(&fresh);
                    online.mailbox.notify_one();
                    online.lorry.notify_one();
                }
                self.voice.places_changed();
                self.touch();
            }
        }
    }

    /// Связь вернулась, а адрес за это время мог стать другим.
    pub(crate) fn back_online(&self, online: &Online) {
        {
            let mut mail = online.mail.lock();
            mail.check();
            mail.retry();
        }
        online.lorry.notify_one();
        online.roads.notify_one();
        self.voice.address_changed();
    }

    /// Забирает всё, что случилось без нас.
    async fn catch_up(self: &Arc<Self>, online: &Arc<Online>) {
        online.passes.lock().clear();
        self.refresh_servers(online).await;
        self.renew_stale(online).await;
        online.contacts.notify_one();
        online.mailbox.notify_one();
        let own = self.learn(online, std::slice::from_ref(&online.user), true).await;
        self.greet(online, None);
        // Вдруг на другом своём устройстве идёт разговор, который можно продолжить здесь.
        match own {
            Ok(()) => self.voice.look_elsewhere(online.clone()),
            Err(error) => tracing::info!("свои устройства: {}", p2c_net::explain(&error)),
        }
        let Ok(client) = online.client() else { return };
        match client.call::<Vec<Value>>("ice_servers", json!({})).await {
            Ok(servers) => crate::voice::set_servers(self, online, servers),
            Err(error) => tracing::info!("STUN-серверы: {}", p2c_net::explain(&error)),
        }
    }

    /// Сменилась сеть: восстановить связь сразу.
    pub fn network_changed(&self) {
        self.homes_moved();
        for online in self.everywhere() {
            online.media_moved();
            online.lent_moved();
            online.mail.lock().hang_up(None);
            match &online.way {
                Way::Base { realtime, .. } => realtime.reconnect(),
                Way::Open(open) => open.network_changed(),
            }
        }
        self.voice.address_changed();
    }

    // ---------------------------------------------------------------- что видит интерфейс

    pub fn state(&self) -> State {
        let Some(vault) = self.vault.get() else {
            let locked = self.asks_password.load(Ordering::Relaxed);
            return State { problem: self.problem.lock().clone(), locked, ..State::default() };
        };
        if self.is_covered() {
            // Соединение живёт, но страница не узнаёт ничего, кроме того, что нужен пароль.
            let rings = self.voice.view().1.is_some();
            return State { locked: true, covered: true, rings, ..State::default() };
        }
        let bases = vault.store.read(|saved| saved.bases.clone());
        let mut bases: Vec<BaseView> =
            bases.into_iter().map(|base| self.base_view(base.id, base.title)).collect();
        if let Ok(online) = self.online(OPEN) {
            let open = online.open().map(|open| open.view(&online.identity, &online.user));
            bases.push(BaseView { open, ..self.base_view(OPEN.to_owned(), None) });
        }
        let (call, incoming, elsewhere) = self.voice.view();
        State {
            stage: match &bases[..] {
                [] => Stage::Connect,
                bases if bases.iter().any(|base| base.signed) => Stage::Main,
                _ => Stage::Login,
            },
            covered: false,
            rings: false,
            problem: None,
            guard: Some(vault.store.guard),
            locked: vault.store.locked.load(Ordering::Relaxed),
            bases,
            call,
            incoming,
            elsewhere,
        }
    }

    fn base_view(&self, id: String, title: Option<String>) -> BaseView {
        let view = BaseView { id, title, ..BaseView::default() };
        let Ok(online) = self.online(&view.id) else { return view };
        let here = online.here.lock().clone();
        let lost = |user: &str| online.mail.lock().is_lost(user);
        let media = Self::media_view(&online);
        let (me, trust, code, friend_code, old_password, chats, servers) =
            self.account(&online, |account| {
                let mut chats: Vec<ChatView> = account
                    .people
                    .iter()
                    .filter(|(_, person)| person.contact || (person.asks && !person.blocked))
                    .map(|(id, person)| {
                        let chat = account.chats.get(&dm(id)).cloned().unwrap_or_default();
                        ChatView {
                            person: Profile {
                                id: id.clone(),
                                username: person.username.clone(),
                                name: person.name.clone(),
                                look: person.worn.look.clone(),
                            },
                            blocked: person.blocked,
                            asks: person.asks && !person.contact,
                            unreachable: lost(id),
                            hidden: person.hidden,
                            trust: person.standing(),
                            unread: chat.unread,
                            last: chat.last,
                            timer: chat.timer,
                        }
                    })
                    .collect();
                chats.sort_by_key(|chat| (std::cmp::Reverse(chat.last), chat.person.name.clone()));
                let servers = account
                    .servers
                    .iter()
                    .map(|server| self.server_view(&online, account, server, here.get(&server.id)));
                let trust =
                    account.people.get(&online.user).map(Person::standing).unwrap_or_default();
                let me = account.me.clone().unwrap_or_default();
                let me = Profile { look: account.worn.look.clone(), ..me };
                let doubt = trust == Trust::Changed;
                let code = doubt.then(|| Self::code_with(&online, account, &online.user));
                let old_password = online.open().is_none() && !account.hidden_password;
                let friend_code = (online.open().is_none() && !me.username.is_empty())
                    .then(|| p2c_crypto::friend_code(&me.username, &online.identity.public));
                (me, trust, code, friend_code, old_password, chats, servers.collect())
            });
        let connected = *online.connected.lock();
        let detour = online.has_relay();
        let asks_strangers = self.asks_about_strangers(&online);
        let past = self.past_view(&online);
        let (signed, online) = (true, connected);
        BaseView {
            signed,
            online,
            me,
            trust,
            code,
            friend_code,
            old_password,
            chats,
            servers,
            media,
            detour,
            asks_strangers,
            hides: self.hides_address(),
            past,
            ..view
        }
    }

    pub fn settings(&self) -> Settings {
        self.vault.get().map(|v| v.store.read(|s| s.settings.clone())).unwrap_or_default()
    }

    pub fn set_settings(self: &Arc<Self>, settings: Settings) -> Result<()> {
        self.voice.audio.apply(&settings.audio);
        let hid = self.settings().hide_address;
        let turned = hid != settings.hide_address;
        let carried = self.settings().carry != settings.carry;
        let meshed = carried || turned || self.settings().strangers != settings.strangers;
        self.vault()?.store.change(|saved| {
            // Список и оформление меняют отдельно: пока окошко настроек открыто, они могли смениться.
            let nav = std::mem::take(&mut saved.settings.nav);
            let design = std::mem::take(&mut saved.settings.design);
            saved.settings = Settings { nav, design, ..settings };
        });
        self.voice.settings_changed();
        if carried {
            self.carry_rule_changed();
        }
        if meshed {
            self.mesh_rule_changed();
        }
        if turned {
            self.address_rule_changed();
        }
        if meshed {
            // Вопрос о незнакомых помощниках должен исчезнуть сразу.
            self.touch();
        }
        Ok(())
    }

    pub fn set_nav(&self, mut nav: Nav) -> Result<()> {
        /// Больше человек не разложит, а лишнее осталось бы в хранилище навсегда.
        const MOST: usize = 500;
        nav.pinned.truncate(MOST);
        for list in [&mut nav.folded, &mut nav.quiet] {
            while list.len() > MOST {
                list.pop_first();
            }
        }
        self.vault()?.store.change(|saved| saved.settings.nav = nav);
        Ok(())
    }

    /// Озвучивает действие, если человек этого хочет.
    pub fn play(&self, cue: Cue) {
        let Cues { volume, message, people, own, stream } = self.settings().cues;
        let wanted = match cue {
            Cue::Message => message,
            Cue::Join | Cue::Leave | Cue::Come | Cue::Go => people,
            Cue::Mute | Cue::Unmute | Cue::Deafen | Cue::Undeafen => own,
            Cue::StreamOn | Cue::StreamOff => stream,
        };
        if wanted {
            self.voice.audio.play(cue, volume);
        }
    }

    /// Какую камеру включать в следующий раз.
    pub(crate) fn remember_camera(&self, device: &str) {
        let known = self.settings().camera;
        if let Some(vault) = self.vault.get().filter(|_| known.as_deref() != Some(device)) {
            vault.store.change(|saved| saved.settings.camera = Some(device.to_owned()));
        }
    }

    /// Громкость одного человека: его голоса или его стрима.
    pub fn set_volume(&self, user: &str, stream: bool, volume: f32) -> Result<()> {
        // Настройки из другого окна целиком затёрли бы то, что поменяли здесь.
        self.vault()?.store.change(|saved| {
            let settings = &mut saved.settings;
            let known = if stream { &mut settings.stream_volumes } else { &mut settings.volumes };
            known.insert(user.to_owned(), volume.clamp(0.0, 2.0));
        });
        self.voice.volumes_changed();
        Ok(())
    }

    /// Какой разговор сейчас перед глазами; `None` — окно свёрнуто или закрыто.
    pub fn view(&self, place: Option<(String, String)>) -> Result<()> {
        *self.viewing.lock() = place.clone();
        if let Some((base, chat)) = place
            && let Ok(online) = self.online(&base)
            && self.account(&online, |a| a.chats.get(&chat).is_some_and(|chat| chat.unread > 0))
        {
            self.change_account(&online, |a| a.chats.entry(chat).or_default().unread = 0)?;
        }
        Ok(())
    }

    pub(crate) fn is_viewing(&self, online: &Online, chat: &str) -> bool {
        self.viewing.lock().as_ref().is_some_and(|(b, c)| *b == online.base && c == chat)
    }

    pub fn voice(&self) -> &Arc<Voice> {
        &self.voice
    }
}

/// Имя личного разговора.
pub(crate) fn dm(user: &str) -> String {
    format!("dm:{user}")
}

/// Имя разговора в текстовом канале.
pub(crate) fn channel(id: &str) -> String {
    format!("ch:{id}")
}
