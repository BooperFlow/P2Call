//! Задача, которая ведёт разговор: кого звать, кому отвечать, что делать при обрыве.
//!
//! Соединение начинает устройство с меньшим номером, второе вступает, только если первое
//! промолчало. Поэтому двойных соединений не бывает, а потерянное восстанавливается само.

use p2c_calls::{ConnectionState, PROCESSOR, Paths, SMALL, Tracks, Video};
use p2c_crypto::{Binding, CallKey, decode};
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use super::gear::{Gear, Turn};
use super::hosting::{Hosting, Seat};
use super::share::Sharing;
use super::*;
use crate::core::{dm, now};
use crate::history::{Body, Message};
use crate::post::{Post, post};

/// Сколько звенеть. Дальше вызов ждёт молча: ответить на него ещё можно.
const RINGING: Duration = Duration::from_secs(45);
/// Сколько ждать того, кто не отвечает, вышел из личного разговора или потерял связь.
const WAITING: Duration = Duration::from_secs(5 * 60);
/// Как часто звать обратно в разговор и сколько верить последнему приглашению.
const INVITE: Duration = Duration::from_secs(10);
const INVITED: Duration = Duration::from_secs(25);
/// Как часто повторять вызов: телефон мог только проснуться.
const REPEAT: Duration = Duration::from_secs(4);
/// Вызов, о котором давно не слышно, считается отменённым.
const SILENT: Duration = Duration::from_secs(13);
const ANSWER: Duration = Duration::from_secs(8);
const OPENING: Duration = Duration::from_secs(20);
const LOST: Duration = Duration::from_secs(10);
/// То же, если сменился адрес: по старой дороге связь уже не вернётся.
const LOST_MOVED: Duration = Duration::from_secs(2);
const MOVED: Duration = Duration::from_secs(20);
/// За сколько должен получиться перенос разговора или возвращение в него.
const GIVE_UP: Duration = Duration::from_secs(45);
/// На сколько уступаем первенство устройству с меньшим номером.
const YIELD: Duration = Duration::from_secs(3);
/// Как часто напоминать своим устройствам о разговоре и сколько верить их последним словам.
const REMIND: Duration = Duration::from_secs(45);
const REMEMBER: Duration = Duration::from_secs(100);
/// Чаще этого смотреть стрим заново не просим.
const RENEWAL: Duration = Duration::from_secs(3);
/// Сколько раз подряд просить полный кадр, прежде чем соединиться заново, и когда счёт забыть.
const ASKED: u8 = 3;
const FORGIVEN: Duration = Duration::from_secs(15);
/// Предложение старше этого — повтор чужой записи.
const STALE: i64 = 15 * 60 * 1000;

pub(super) struct Room {
    pub voice: Weak<Voice>,
    pub calls: Arc<CallEngine>,
    pub talk: Option<Talk>,
    pub incoming: Option<Incoming>,
    /// Разговоры на других своих устройствах: не больше одного на базу.
    elsewhere: Vec<Away>,
    /// Что и когда свои устройства слышали о нашем разговоре.
    told: Option<(Arc<Online>, Beacon, Instant)>,
    pub links: BTreeMap<LinkId, Link>,
    /// Где проложены дороги для звонка.
    roads: Option<Arc<Online>>,
    next: LinkId,
    /// Когда в последний раз сменился адрес.
    moved: Option<Instant>,
    /// Виденные предложения: повторно на них не отвечают.
    seen: VecDeque<String>,
    seen_set: HashSet<String>,
    pub muted: bool,
    pub deafened: bool,
    /// Что из разговора уже озвучено.
    pub heard: super::view::Heard,
    muted_before: bool,
    pub camera: Option<String>,
    pub stream: Option<StreamRequest>,
    /// Чем сжимать видео, если выбрал человек, и что решило приложение, если нет.
    pub encoder: String,
    pub gear: Gear,
    /// В чём сжимать: H264 или H265.
    pub format: super::format::Format,
    pub sharing: Sharing,
    /// Раздаёт ли наш стрим медиасервер.
    pub hosting: Hosting,
    /// Маленькая версия стрима для тех, кому мал канал.
    pub small: super::small::Small,
    /// Канал до него узок, и стрим сжимается сильнее.
    pub lean: bool,
    /// Захват запускается: система ещё может спрашивать разрешение.
    starting: HashMap<Capture, (u64, StreamRequest)>,
    pub attempts: u64,
    #[cfg(target_os = "android")]
    pub phone: watch::Sender<Option<String>>,
}

pub(super) struct Talk {
    /// В какой базе идёт разговор. Сигналы из других баз к нему отношения не имеют.
    pub online: Arc<Online>,
    pub place: Place,
    pub peers: BTreeMap<String, Peer>,
    /// Когда начался разговор, для часов на экране.
    pub since: Option<i64>,
    started: Instant,
    /// Когда в последний раз был слышен хоть кто-то.
    heard: Instant,
    /// Разговор переносится сюда с другого своего устройства, или мы в него возвращаемся.
    taking: bool,
    /// Собеседник вышел из личного разговора, и мы ждём, не вернётся ли он.
    pub gone: bool,
    /// Когда в последний раз звали его обратно.
    invited: Option<Instant>,
}

/// Разговор, который можно продолжить на другом своём устройстве.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "in", rename_all = "snake_case")]
enum Beacon {
    Dm { user: String, call: String, device: String, mine: bool, since: Option<i64> },
    Channel { server: String, channel: String },
}

impl Talk {
    /// Вызов ещё звенит.
    pub fn rings(&self) -> bool {
        self.started.elapsed() <= RINGING
    }
}

struct Away {
    online: Arc<Online>,
    beacon: Beacon,
    /// Какое устройство об этом сказало.
    device: String,
    /// Это не наше устройство, а собеседник: он остался в разговоре и ждёт нас.
    invite: bool,
    heard: Instant,
}

impl Away {
    fn fresh(&self) -> bool {
        self.heard.elapsed() <= if self.invite { INVITED } else { REMEMBER }
    }
}

/// Что оставшийся в разговоре говорит тому, кто вышел. Идёт запечатанным, как и вести своим.
#[derive(Serialize, Deserialize)]
struct Invite {
    at: i64,
    /// Номер разговора, в который можно вернуться; пусто — уже нельзя.
    call: Option<String>,
    /// Звонил ли тот, кого зовут.
    mine: bool,
}

/// Что свои устройства говорят друг другу. Идёт запечатанным: серверу знать об этом незачем.
#[derive(Serialize, Deserialize)]
struct OwnNote {
    at: i64,
    #[serde(flatten)]
    news: OwnNews,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "news", rename_all = "snake_case")]
enum OwnNews {
    /// У меня идёт разговор; пусто — уже нет.
    Talk { talk: Option<Beacon> },
    /// Нет ли у кого разговора?
    Ask,
    /// Теперь я в этом канале, а вы выходите: двоих нас там не нужно.
    Take { channel: String },
}

pub(super) enum Place {
    Dm { user: String, call: String, mine: bool, answered: bool },
    Channel { server: String, channel: String },
}

pub(super) struct Peer {
    pub user: String,
    key: PublicKey,
    pub fails: u32,
    retry: Instant,
    pub live: bool,
    /// Что о стриме говорит список присутствующих: он отстаёт от прямых сигналов.
    told_live: bool,
    pub only_sound: bool,
    /// Хотим ли смотреть стрим.
    pub watch: bool,
    pub watch_retry: Instant,
    /// Через медиасервер его стрим до нас не доходит.
    pub narrow: bool,
    /// Большая версия стрима не проходит: просим маленькую.
    pub small: bool,
    /// Покажет ли его видеокарта H265. Молчит — значит, нет.
    pub h265: bool,
}

pub(super) struct Link {
    /// Имя соединения в сигналах.
    pub name: String,
    pub device: String,
    pub kind: Kind,
    pub stage: Stage,
    since: Instant,
    /// Сколько раз подряд просили полный кадр.
    asked: u8,
    pub muted: bool,
    pub video: bool,
    /// Видео приходит сжатым, и раскрывает его страница.
    pub packed: bool,
    /// Зритель умеет смотреть и через медиасервер.
    pub able: bool,
    /// И даже в H265.
    pub h265: bool,
    /// Стрим идёт через медиасервер, а не прямым соединением.
    pub seat: Option<Seat>,
}

impl Link {
    /// Стрим смотрят уже достаточно долго, чтобы его трогать.
    fn settled(&self) -> bool {
        self.kind == Kind::Watch && self.up() && self.since.elapsed() > RENEWAL
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Voice,
    /// Показываем свой стрим.
    Show,
    /// Смотрим чужой.
    Watch,
}

pub(super) enum Stage {
    Offered { offer: Box<Offer>, body: Value, sent: Instant },
    Opening,
    Up,
    Lost(Instant),
}

pub(super) struct Incoming {
    pub online: Arc<Online>,
    pub user: String,
    device: String,
    key: PublicKey,
    link: String,
    call: String,
    received: Box<Received>,
    since: Instant,
    heard: Instant,
}

impl Incoming {
    /// Отзвенел и теперь ждёт молча.
    pub fn quiet(&self) -> bool {
        self.since.elapsed() > RINGING
    }
}

/// Запечатанная часть предложения: к какому разговору оно относится.
#[derive(Serialize, Deserialize)]
struct Note {
    at: i64,
    room: String,
    kind: NoteKind,
    /// Собеседник пересел на это устройство, прежнее больше не нужно.
    #[serde(default)]
    take: bool,
    /// Разговор уже шёл, и связь в нём восстанавливается: это не новый звонок.
    #[serde(default)]
    again: bool,
    /// Стрим можно прислать и через медиасервер.
    #[serde(default)]
    cast: bool,
    /// И лучше бы маленькую версию: на большую не хватает канала.
    #[serde(default)]
    small: bool,
    /// Его видеокарта показывает H265.
    #[serde(default)]
    h265: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum NoteKind {
    Voice,
    Watch,
}

/// Почему соединение закрыли.
pub(super) mod why {
    pub const LEAVE: &str = "leave";
    pub const DECLINE: &str = "decline";
    pub const BUSY: &str = "busy";
    pub const ELSEWHERE: &str = "elsewhere";
    pub const RETRY: &str = "retry";
    pub const STOP: &str = "stop";
    /// Разговор продолжается на другом устройстве этого же человека.
    pub const MOVED: &str = "moved";
}

pub(super) async fn run(
    voice: Weak<Voice>,
    calls: Arc<CallEngine>,
    mut orders: mpsc::UnboundedReceiver<Order>,
) {
    let mut room = Room {
        voice,
        calls,
        talk: None,
        incoming: None,
        elsewhere: Vec::new(),
        told: None,
        links: BTreeMap::new(),
        roads: None,
        next: 1,
        moved: None,
        seen: VecDeque::new(),
        seen_set: HashSet::new(),
        muted: false,
        deafened: false,
        muted_before: false,
        heard: Default::default(),
        camera: None,
        stream: None,
        encoder: String::new(),
        gear: Gear::default(),
        format: Default::default(),
        sharing: Sharing::default(),
        hosting: Hosting::default(),
        small: Default::default(),
        lean: false,
        starting: HashMap::new(),
        attempts: 0,
        #[cfg(target_os = "android")]
        phone: mirror_to_phone(),
    };
    while let Some(order) = orders.recv().await {
        let (order, done) = match order {
            Order::Asked(order, done) => (*order, Some(done)),
            order => (order, None),
        };
        let result = room.handle(order).await;
        room.build_roads();
        room.publish();
        match done {
            Some(done) => drop(done.send(result)),
            None => {
                if let Err(error) = result {
                    tracing::warn!("разговор: {error:#}");
                }
            }
        }
        if room.voice.strong_count() == 0 {
            return;
        }
    }
}

#[cfg(target_os = "android")]
fn mirror_to_phone() -> watch::Sender<Option<String>> {
    let (phone, mut states) = watch::channel(None);
    tokio::spawn(async move {
        while states.changed().await.is_ok() {
            let state = states.borrow_and_update().clone();
            if let Err(error) = p2c_calls::platform::set_call_state(state).await {
                tracing::warn!("служба разговора: {error:#}");
            }
        }
    });
    phone
}

impl Peer {
    fn new(user: String, key: PublicKey) -> Self {
        let now = Instant::now();
        Self {
            user,
            key,
            fails: 0,
            retry: now,
            live: false,
            told_live: false,
            only_sound: false,
            watch: false,
            watch_retry: now,
            narrow: false,
            small: false,
            h265: false,
        }
    }

    fn failed(&mut self) {
        self.retry = Instant::now() + Duration::from_secs(1 << self.fails.min(4));
        self.fails += 1;
    }
}

impl Room {
    pub(super) fn core(&self) -> Result<Arc<Core>> {
        let voice = self.voice.upgrade().context("приложение закрывается")?;
        voice.core.upgrade().context("приложение закрывается")
    }

    /// База, в которой идёт разговор.
    pub(super) fn home(&self) -> Result<Arc<Online>> {
        Ok(self.talk.as_ref().context("Разговор уже закончился")?.online.clone())
    }

    fn at_home(&self, online: &Arc<Online>) -> bool {
        self.talk.as_ref().is_some_and(|talk| Arc::ptr_eq(&talk.online, online))
    }

    pub(super) fn post(&self, device: &str, message: Post) {
        if let Ok(online) = self.home() {
            post(&online, device, message);
        }
    }

    fn away_in(&self, online: &Arc<Online>) -> Option<&Away> {
        self.elsewhere.iter().find(|away| Arc::ptr_eq(&away.online, online))
    }

    fn forget_away(&mut self, online: &Arc<Online>) {
        self.elsewhere.retain(|away| !Arc::ptr_eq(&away.online, online));
    }

    fn notice(&self, error: bool, text: &str) {
        if let Some(core) = self.voice.upgrade().and_then(|voice| voice.core.upgrade()) {
            core.notice(error, text);
        }
    }

    async fn handle(&mut self, order: Order) -> Result<()> {
        match order {
            Order::Asked(..) => Ok(()),
            Order::Call { online, user } => self.call(online, user).await,
            Order::Accept => self.accept().await,
            Order::Decline => {
                if let Some(incoming) = self.incoming.take() {
                    bye(&incoming.online, &incoming.device, &incoming.link, why::DECLINE);
                    self.remember_call(&incoming.online, &incoming.user, false, None)?;
                }
                Ok(())
            }
            Order::Join { online, server, channel } => self.join(online, server, channel).await,
            Order::Resume(online) => self.resume(online).await,
            Order::LookElsewhere(online) => {
                self.tell_own(&online, &OwnNews::Ask);
                Ok(())
            }
            Order::Leave => {
                self.leave(None).await;
                Ok(())
            }
            Order::Mute(muted) => {
                if !muted && self.deafened {
                    self.deafen(false)?;
                }
                self.set_muted(muted).await
            }
            Order::Deafen(deafened) => {
                self.deafen(deafened)?;
                let muted = if deafened {
                    self.muted_before = std::mem::replace(&mut self.muted, true);
                    true
                } else {
                    self.muted_before
                };
                self.set_muted(muted).await
            }
            Order::Camera(device) => self.set_camera(device).await,
            Order::Renew(link) => {
                self.refresh(link).await;
                Ok(())
            }
            Order::Slow(link, late) => {
                let seat = self.links.get(&link).and_then(|link| link.seat.as_ref());
                if let Some(Seat::Own(viewer, _)) = seat {
                    viewer.slow(late);
                }
                Ok(())
            }
            Order::Stream(Some(request)) => self.start_stream(request),
            Order::Stream(None) => {
                self.stop_stream().await;
                Ok(())
            }
            Order::Watch { device, on } => self.watch(&device, on).await,
            Order::Captured(capture, attempt, result) => {
                self.captured(capture, attempt, result).await
            }
            Order::Hosted(attempt, host) => {
                self.hosted(attempt, host).await;
                Ok(())
            }
            Order::HostTrouble(attempt, trouble) => {
                self.host_trouble(attempt, trouble).await;
                Ok(())
            }
            Order::Unseated(link, why) => {
                self.unseated(link, why).await;
                Ok(())
            }
            Order::Reach(link, at) => self.ask_reach(link, at),
            Order::HostedSmall(attempt, host) => {
                self.hosted_small(attempt, host);
                Ok(())
            }
            Order::SharedSmall(attempt, result) => {
                self.started_small(attempt, result).await;
                Ok(())
            }
            Order::CardKnowsH265 => {
                self.card_knows_h265();
                Ok(())
            }
            Order::NoH265 => {
                self.retry_in_h264().await;
                Ok(())
            }
            Order::Shared(attempt, result) => {
                self.started_sharing(attempt, result).await;
                Ok(())
            }
            Order::Signal { online, user, device, key, body } => {
                self.on_signal(online, user, device, key, body).await
            }
            Order::Engine(event) => self.on_engine(event).await,
            Order::Places => self.sync_places().await,
            Order::Moved => {
                self.moved = Some(Instant::now());
                Ok(())
            }
            Order::Volumes => {
                let links: Vec<LinkId> = self.links.keys().copied().collect();
                links.into_iter().for_each(|link| self.set_volume(link));
                Ok(())
            }
            Order::Tick => self.tick().await,
            Order::Encoder => {
                self.choose_encoder().await;
                Ok(())
            }
            Order::Reset(online) => {
                self.incoming.take_if(|incoming| Arc::ptr_eq(&incoming.online, &online));
                self.forget_away(&online);
                if self.at_home(&online) {
                    self.leave(None).await;
                }
                self.remind_own();
                Ok(())
            }
        }
    }

    // ---------------------------------------------------------------- начало и конец

    async fn call(&mut self, online: Arc<Online>, user: String) -> Result<()> {
        let core = self.core()?;
        let same =
            |incoming: &Incoming| Arc::ptr_eq(&incoming.online, &online) && incoming.user == user;
        if self.incoming.as_ref().is_some_and(same) {
            return self.accept().await;
        }
        // Тому, кто вышел, можно позвонить и снова.
        if self.at_home(&online)
            && let Some(Talk { place: Place::Dm { user: current, .. }, gone: false, .. }) =
                &self.talk
            && *current == user
        {
            bail!("Вы уже говорите с этим человеком");
        }
        if let Some(Away { beacon: Beacon::Dm { user: known, .. }, .. }) = self.away_in(&online)
            && *known == user
        {
            return self.resume(online).await;
        }
        let keys = core.trusted(&online, &user)?;
        if keys.is_empty() {
            bail!("У этого человека не осталось ни одного устройства");
        }
        if self.person_blocked(&core, &online, &user) {
            bail!("Вы заблокировали этого человека");
        }
        self.leave(None).await;
        let call = Uuid::new_v4().to_string();
        self.begin(online, Place::Dm { user, call, mine: true, answered: false }, None);
        for (device, key) in keys {
            self.offer(&device, &key, Kind::Voice)?;
        }
        Ok(())
    }

    fn person_blocked(&self, core: &Core, online: &Online, user: &str) -> bool {
        core.person(online, user).is_some_and(|person| person.blocked)
    }

    fn begin(&mut self, online: Arc<Online>, place: Place, since: Option<i64>) {
        let now = Instant::now();
        self.talk = Some(Talk {
            online,
            place,
            peers: BTreeMap::new(),
            since,
            started: now,
            heard: now,
            taking: false,
            gone: false,
            invited: None,
        });
    }

    async fn accept(&mut self) -> Result<()> {
        let incoming = self.incoming.take().context("Звонок уже закончился")?;
        self.leave(None).await;
        let Incoming { online, user, device, key, link, call, received, .. } = incoming;
        let place = Place::Dm { user: user.clone(), call, mine: false, answered: true };
        self.begin(online, place, None);
        self.add_peer(&device, Peer::new(user, key));
        self.audio(true);
        self.answer(&device, link, Kind::Voice, false, false, *received).await
    }

    async fn join(&mut self, online: Arc<Online>, server: String, channel: String) -> Result<()> {
        let core = self.core()?;
        let here = self.at_home(&online)
            && matches!(&self.talk, Some(Talk { place: Place::Channel { channel: known, .. }, .. })
            if *known == channel);
        if here {
            return Ok(());
        }
        let exists = core.account(&online, |account| {
            let known = account.servers.iter().find(|known| known.id == server);
            known.is_some_and(|known| {
                known.channels.iter().any(|c| c.id == channel && c.kind == ChannelKind::Voice)
            })
        });
        if !exists {
            bail!("Этого канала больше нет");
        }
        self.leave(None).await;
        // Если мы уже там с другого устройства, оно уступит место этому.
        self.forget_away(&online);
        self.tell_own(&online, &OwnNews::Take { channel: channel.clone() });
        self.begin(online, Place::Channel { server, channel }, Some(now()));
        self.audio(true);
        self.sync_places().await
    }

    // ---------------------------------------------------------------- свои устройства

    /// Переносит сюда разговор с другого своего устройства или возвращает в тот, где нас ждут.
    async fn resume(&mut self, online: Arc<Online>) -> Result<()> {
        let quiet =
            |incoming: &Incoming| incoming.quiet() && Arc::ptr_eq(&incoming.online, &online);
        if self.incoming.as_ref().is_some_and(quiet) {
            return self.accept().await;
        }
        let known = self.elsewhere.iter().position(|away| Arc::ptr_eq(&away.online, &online));
        let away = self.elsewhere.remove(known.context("Этот разговор уже закончился")?);
        let (user, call, device, mine, since) = match away.beacon {
            Beacon::Channel { server, channel } => {
                return self.join(online, server, channel).await;
            }
            Beacon::Dm { user, call, device, mine, since } => (user, call, device, mine, since),
        };
        let core = self.core()?;
        core.learn(&online, std::slice::from_ref(&user), true).await?;
        let mut keys = core.trusted(&online, &user)?;
        let key = keys.remove(&device).context("Устройство собеседника больше не на связи")?;
        self.leave(None).await;
        let place = Place::Dm { user: user.clone(), call, mine, answered: true };
        self.begin(online, place, since);
        if let Some(talk) = &mut self.talk {
            talk.taking = true;
        }
        self.add_peer(&device, Peer::new(user, key.clone()));
        self.audio(true);
        // Прежнее устройство отпустит собеседник, когда услышит новое: так связь не потеряется,
        // если перенести разговор не вышло.
        self.offer(&device, &key, Kind::Voice)
    }

    fn beacon(&self) -> Option<Beacon> {
        // Пока собеседника нет, переносить нечего.
        let talk = self.talk.as_ref().filter(|talk| !talk.gone)?;
        match &talk.place {
            Place::Channel { server, channel } => {
                Some(Beacon::Channel { server: server.clone(), channel: channel.clone() })
            }
            Place::Dm { user, call, mine, answered: true } => Some(Beacon::Dm {
                user: user.clone(),
                call: call.clone(),
                device: talk.peers.keys().next()?.clone(),
                mine: *mine,
                since: Some(talk.since?),
            }),
            Place::Dm { .. } => None,
        }
    }

    /// Рассказывает своим устройствам о разговоре, если они ещё не знают или могли забыть.
    pub(super) fn remind_own(&mut self) {
        let now = self.beacon().zip(self.home().ok());
        if let Some((online, told, at)) = &self.told {
            let same = now.as_ref().is_some_and(|(_, home)| Arc::ptr_eq(home, online));
            if same && now.as_ref().is_some_and(|(b, _)| b == told) && at.elapsed() < REMIND {
                return;
            }
            // Разговор закончился или идёт уже в другой базе.
            if !same {
                self.tell_own(online, &OwnNews::Talk { talk: None });
            }
        }
        self.told = now.map(|(beacon, online)| {
            self.tell_own(&online, &OwnNews::Talk { talk: Some(beacon.clone()) });
            (online, beacon, Instant::now())
        });
    }

    fn tell_own(&self, online: &Arc<Online>, news: &OwnNews) {
        let Ok(core) = self.core() else { return };
        for (device, key) in core.own_others(online) {
            if let Err(error) = tell(online, &device, &key, news) {
                tracing::warn!("свои устройства: {error:#}");
            }
        }
    }

    async fn on_own(
        &mut self,
        online: Arc<Online>,
        user: &str,
        device: String,
        key: &PublicKey,
        id: &str,
        sealed: &str,
    ) -> Result<()> {
        if user != online.user || Uuid::parse_str(id).is_err() || !self.first_time(id) {
            return Ok(());
        }
        let own = online.device().context("нет устройства")?;
        let binding = Binding { id, place: "own", from_device: &device, to_device: &own };
        let note: OwnNote = serde_json::from_slice(&online.identity.open(key, binding, sealed)?)?;
        if (now() - note.at).abs() > STALE {
            bail!("весть от своего устройства просрочена или часы сбиты");
        }
        match note.news {
            OwnNews::Talk { talk: Some(beacon) } => {
                self.forget_away(&online);
                let heard = Instant::now();
                self.elsewhere.push(Away { online, beacon, device, invite: false, heard });
            }
            OwnNews::Talk { talk: None } => {
                if self.away_in(&online).is_some_and(|away| away.device == device) {
                    self.forget_away(&online);
                }
            }
            OwnNews::Ask => {
                if let Some(talk) = self.beacon().filter(|_| self.at_home(&online)) {
                    let news = OwnNews::Talk { talk: Some(talk) };
                    tell(&online, &device, key, &news)?;
                }
            }
            OwnNews::Take { channel } => {
                let here = self.at_home(&online)
                    && matches!(&self.talk, Some(Talk { place: Place::Channel { channel: known, .. }, .. })
                    if *known == channel);
                if here {
                    self.leave(Some("Разговор продолжается на другом вашем устройстве")).await;
                }
            }
        }
        Ok(())
    }

    /// Зовёт обратно того, кто пропал из личного разговора, а когда звать незачем — говорит и это.
    fn invite(&mut self) {
        let heard = !self.up(Kind::Voice).is_empty();
        let Some(talk) = &mut self.talk else { return };
        let Place::Dm { user, call, mine, answered: true } = &talk.place else { return };
        let lonely = !heard && !talk.taking && (talk.gone || talk.heard.elapsed() > INVITE);
        let call = match talk.invited {
            None if !lonely => return,
            Some(at) if lonely && at.elapsed() < INVITE => return,
            _ => lonely.then(|| call.clone()),
        };
        talk.invited = lonely.then(Instant::now);
        let (online, user, mine) = (talk.online.clone(), user.clone(), !*mine);
        self.send_invite(&online, &user, call, mine);
    }

    fn send_invite(&self, online: &Arc<Online>, user: &str, call: Option<String>, mine: bool) {
        let Ok(core) = self.core() else { return };
        let invite = Invite { at: now(), call, mine };
        for (device, key) in core.trusted(online, user).unwrap_or_default() {
            if let Err(error) = whisper(online, &device, &key, "invite", &invite) {
                tracing::warn!("приглашение вернуться: {error:#}");
            }
        }
    }

    /// Собеседник остался в разговоре и ждёт нас или больше не ждёт.
    fn on_invite(
        &mut self,
        online: Arc<Online>,
        user: String,
        device: String,
        key: &PublicKey,
        id: &str,
        sealed: &str,
    ) -> Result<()> {
        if user == online.user || Uuid::parse_str(id).is_err() || !self.first_time(id) {
            return Ok(());
        }
        let own = online.device().context("нет устройства")?;
        let binding = Binding { id, place: "invite", from_device: &device, to_device: &own };
        let note: Invite = serde_json::from_slice(&online.identity.open(key, binding, sealed)?)?;
        if (now() - note.at).abs() > STALE {
            bail!("приглашение вернуться просрочено или часы сбиты");
        }
        let Some(call) = note.call else {
            self.elsewhere.retain(|away| {
                !(away.invite && away.device == device && Arc::ptr_eq(&away.online, &online))
            });
            return Ok(());
        };
        // Связь только восстанавливается: мы и так в этом разговоре.
        if self.at_home(&online) && self.name() == Some(format!("dm:{call}")) {
            return Ok(());
        }
        let core = self.core()?;
        if !core.may_ring(&online, &user) || !core.can_meet(&online, &user) {
            return Ok(());
        }
        // Своё устройство важнее, а из двух зовущих остаётся первый.
        if self.away_in(&online).is_some_and(|away| !away.invite || away.device != device) {
            return Ok(());
        }
        self.forget_away(&online);
        let beacon =
            Beacon::Dm { user, call, device: device.clone(), mine: note.mine, since: None };
        self.elsewhere.push(Away { online, beacon, device, invite: true, heard: Instant::now() });
        Ok(())
    }

    /// Собеседник вышел, а мы остаёмся: он может вернуться.
    async fn stay(&mut self, device: &str) {
        let links = self.links.iter().filter(|(_, link)| link.device == device);
        for id in links.map(|(id, _)| *id).collect::<Vec<_>>() {
            self.close(id, None).await;
        }
        let Some(talk) = &mut self.talk else { return };
        (talk.gone, talk.heard) = (true, Instant::now());
        if let Some(peer) = talk.peers.get_mut(device) {
            (peer.live, peer.watch) = (false, false);
        }
        self.invite();
        self.notice(false, "Собеседник вышел. Он может вернуться в течение пяти минут");
    }

    /// Разговор, в который можно войти отсюда: на другом своём устройстве или там, где нас ждут.
    pub(super) fn away(&self, core: &Core) -> Option<Elsewhere> {
        if self.talk.is_some() {
            return None;
        }
        if let Some(Incoming { online, user, .. }) = self.incoming.as_ref().filter(|i| i.quiet()) {
            return Some(Elsewhere {
                base: online.base.clone(),
                user: Some(user.clone()),
                server: None,
                channel: None,
                title: core.profile(online, user).name,
                invite: true,
            });
        }
        let away = self.elsewhere.last()?;
        let (base, invite) = (away.online.base.clone(), away.invite);
        Some(match &away.beacon {
            Beacon::Dm { user, .. } => Elsewhere {
                base,
                invite,
                user: Some(user.clone()),
                server: None,
                channel: None,
                title: core.profile(&away.online, user).name,
            },
            Beacon::Channel { server, channel } => Elsewhere {
                base,
                invite,
                user: None,
                server: Some(server.clone()),
                channel: Some(channel.clone()),
                title: core.channel_name(&away.online, channel)?,
            },
        })
    }

    /// `false` — такой номер уже встречался, и это повтор.
    fn first_time(&mut self, id: &str) -> bool {
        if !self.seen_set.insert(id.to_owned()) {
            return false;
        }
        self.seen.push_back(id.to_owned());
        if self.seen.len() > 1000
            && let Some(old) = self.seen.pop_front()
        {
            self.seen_set.remove(&old);
        }
        true
    }

    /// Заканчивает разговор. `text` — что сказать человеку, если закончил его не он сам.
    async fn leave(&mut self, text: Option<&str>) {
        self.stop_stream().await;
        let _ = self.set_camera(None).await;
        let alone = self.up(Kind::Voice).is_empty();
        for id in self.links.keys().copied().collect::<Vec<_>>() {
            self.close(id, Some(why::LEAVE)).await;
        }
        let Some(talk) = self.talk.take() else { return };
        self.audio(false);
        if let Some(voice) = self.voice.upgrade() {
            voice.video.clear();
        }
        if let Place::Dm { user, mine, answered, .. } = talk.place {
            if talk.invited.is_some() {
                self.send_invite(&talk.online, &user, None, !mine);
            }
            // Ожидание в одиночестве — не разговор.
            let idle = if alone { talk.heard.elapsed().as_millis() as i64 } else { 0 };
            let seconds = talk.since.map(|since| ((now() - since - idle) / 1000).max(0) as u32);
            // Вернуться не вышло — значит, и записывать нечего.
            if !talk.taking
                && let Err(error) = self.remember_call(&talk.online, &user, mine, seconds)
            {
                tracing::warn!("звонок не записан: {error:#}");
            }
            if mine && !answered {
                self.tell_missed(talk.online, user);
            }
        }
        if let Some(text) = text {
            self.notice(false, text);
        }
    }

    fn remember_call(
        &self,
        online: &Online,
        user: &str,
        mine: bool,
        seconds: Option<u32>,
    ) -> Result<()> {
        let core = self.core()?;
        let from = if mine { online.user.clone() } else { user.to_owned() };
        let body = Body::Call { mine, seconds };
        core.record(online, &dm(user), Message::new(Uuid::new_v4(), from, now(), body), false)?;
        Ok(())
    }

    /// Не дозвонились: человек узнает об этом, когда появится на связи.
    fn tell_missed(&self, online: Arc<Online>, user: String) {
        let Ok(core) = self.core() else { return };
        tokio::spawn(async move {
            let sent = core.mail(&online, &dm(&user), Uuid::new_v4(), Letter::Missed).await;
            if let Err(error) = sent {
                tracing::info!("пропущенный звонок: {}", p2c_net::explain(&error));
            }
        });
    }

    fn audio(&self, active: bool) {
        if let Some(voice) = self.voice.upgrade() {
            voice.audio.set_in_call(active);
        }
    }

    fn add_peer(&mut self, device: &str, peer: Peer) {
        if let Some(talk) = &mut self.talk {
            talk.peers.insert(device.to_owned(), peer);
        }
    }

    // ---------------------------------------------------------------- соединения

    /// Прокладывает дороги ко всем, с кем говорим, и к тем, кому звоним.
    fn build_roads(&mut self) {
        let Ok(core) = self.core() else { return };
        let mut wanted = BTreeMap::new();
        if let Some(talk) = &self.talk {
            if let Place::Dm { user, .. } = &talk.place {
                let ringing = self.links.values().map(|link| (link.device.clone(), user.clone()));
                wanted.extend(ringing);
            }
            let peers = talk.peers.iter();
            wanted.extend(peers.map(|(device, peer)| (device.clone(), peer.user.clone())));
        }
        let home = self.talk.as_ref().map(|talk| talk.online.clone());
        if let Some(last) = self.roads.take()
            && home.as_ref().is_none_or(|home| !Arc::ptr_eq(home, &last))
        {
            core.set_roads(&last, &BTreeMap::new());
        }
        if let Some(home) = home {
            core.set_roads(&home, &wanted);
            self.roads = Some(home);
        }
    }

    /// Имя разговора: по нему стороны понимают, что говорят об одном и том же.
    fn name(&self) -> Option<String> {
        Some(match &self.talk.as_ref()?.place {
            Place::Dm { call, .. } => format!("dm:{call}"),
            Place::Channel { channel, .. } => format!("ch:{channel}"),
        })
    }

    fn find(&self, device: &str, kind: Kind) -> Option<LinkId> {
        let mut links = self.links.iter();
        links.find(|(_, link)| link.kind == kind && link.device == device).map(|(id, _)| *id)
    }

    fn named(&self, device: &str, name: &str) -> Option<LinkId> {
        let mut links = self.links.iter();
        links.find(|(_, link)| link.name == name && link.device == device).map(|(id, _)| *id)
    }

    fn add_link(&mut self, name: String, device: &str, kind: Kind, stage: Stage) -> LinkId {
        let id = self.next;
        self.next += 1;
        let device = device.to_owned();
        let link = Link {
            name,
            device,
            kind,
            stage,
            since: Instant::now(),
            asked: 0,
            muted: false,
            video: false,
            packed: false,
            able: false,
            h265: false,
            seat: None,
        };
        self.links.insert(id, link);
        id
    }

    /// Предлагает соединиться.
    fn offer(&mut self, device: &str, key: &PublicKey, kind: Kind) -> Result<()> {
        let online = self.home()?;
        let own = online.device().context("Нет связи с сервером")?;
        let name = Uuid::new_v4().to_string();
        let room = self.name().context("разговор уже закончился")?;
        let kind_note = if kind == Kind::Voice { NoteKind::Voice } else { NoteKind::Watch };
        let take = self.talk.as_ref().is_some_and(|talk| talk.taking);
        let again =
            matches!(&self.talk, Some(Talk { place: Place::Dm { answered: true, .. }, .. }));
        let cast = kind == Kind::Watch && self.can_sit(device);
        let small = cast && self.wants_small(device);
        let h265 = cast && self.shows_h265();
        let note = Note { at: now(), room, kind: kind_note, take, again, cast, small, h265 };
        let note = serde_json::to_vec(&note)?;
        let binding = Binding { id: &name, place: "", from_device: &own, to_device: device };
        let sealed = self.core()?.seal_offer(&online, device, key, binding, &note)?;
        let body = json!({ "t": "offer", "link": name, "hs": sealed.text, "seal": sealed.seal });
        post(&online, device, Post::Other(body.clone()));
        let stage = Stage::Offered { offer: Box::new(sealed.offer), body, sent: Instant::now() };
        self.add_link(name, device, kind, stage);
        Ok(())
    }

    /// Соглашается на предложенное соединение.
    async fn answer(
        &mut self,
        device: &str,
        name: String,
        kind: Kind,
        able: bool,
        small: bool,
        received: Received,
    ) -> Result<()> {
        let (key, sealed) = received.accept()?;
        if able && let Some((seat, ticket)) = self.seat(device, &name, &key, small) {
            let id = self.add_link(name.clone(), device, kind, Stage::Up);
            if let Some(link) = self.links.get_mut(&id) {
                (link.able, link.seat) = (true, Some(seat));
            }
            let mut body = json!({ "t": "answer", "link": name, "hs": sealed, "cast": ticket });
            if small {
                body["small"] = true.into();
            }
            self.post(device, Post::Other(body));
            return Ok(());
        }
        let id = self.add_link(name.clone(), device, kind, Stage::Opening);
        if let Some(link) = self.links.get_mut(&id) {
            link.able = able;
        }
        if let Err(error) = self.open(id, &key, false).await {
            self.fail(id).await;
            return Err(error);
        }
        // Ответ уходит, когда движок уже готов принимать сигналы.
        self.post(device, Post::Other(json!({ "t": "answer", "link": name, "hs": sealed })));
        Ok(())
    }

    fn tracks(&self, kind: Kind) -> Tracks {
        let video = match kind {
            Kind::Voice => self.camera.as_ref().map(|_| Video::Frames(CAMERA)),
            Kind::Show => self.show_video(),
            Kind::Watch => None,
        };
        Tracks { stereo: kind == Kind::Show, video }
    }

    pub(super) fn own_video(&self) -> Option<Video> {
        let input = screen_input(self.stream.as_ref()?)?;
        Some(if SCREEN_FRAMES { Video::Frames(input.size) } else { Video::Screen(input) })
    }

    pub(super) fn only_sound(&self) -> bool {
        self.stream.as_ref().is_some_and(|request| request.device.is_none())
    }

    /// Смотрим стрим, в котором картинки нет.
    fn listens(&self, link: &Link) -> bool {
        let peers = self.talk.as_ref().map(|talk| &talk.peers);
        link.kind == Kind::Watch
            && peers.and_then(|peers| peers.get(&link.device)).is_some_and(|peer| peer.only_sound)
    }

    async fn open(&mut self, id: LinkId, key: &CallKey, outgoing: bool) -> Result<()> {
        // Мост нужен движку с самого начала: позже он новых путей не ищет.
        self.build_roads();
        let voice = self.voice.upgrade().context("приложение закрывается")?;
        let link = self.links.get(&id).context("соединение уже закрыто")?;
        let home = self.home()?;
        let core = self.core()?;
        let packed =
            voice.wants_packed().filter(|_| link.kind == Kind::Watch && !self.listens(link));
        let (mut servers, direct) = core.detours_for(&home, &link.device);
        if direct {
            let own = home.ice.read();
            let open = if own.is_empty() { &voice.servers.read() } else { &*own };
            servers
                .extend(open.iter().filter(|server| server.login.is_none() || server.tcp).cloned());
        }
        let paths = Paths { servers: &servers, direct };
        let tracks = self.tracks(link.kind);
        if let Some(delay) = packed {
            voice.audio.mixer().set_delay(id, delay);
        }
        if let Some(link) = self.links.get_mut(&id) {
            link.packed = packed.is_some();
        }
        self.calls.open(id, key, outgoing, paths, tracks, packed.is_some()).await
    }

    /// Закрывает соединение; `why` — что сказать другой стороне.
    pub(super) async fn close(&mut self, id: LinkId, why: Option<&str>) {
        let Some(link) = self.links.remove(&id) else { return };
        if let (Some(why), Ok(online)) = (why, self.home()) {
            bye(&online, &link.device, &link.name, why);
        }
        if let Some(seat) = &link.seat {
            self.dismiss(seat);
        } else if !matches!(link.stage, Stage::Offered { .. }) {
            self.calls.close(id).await;
        }
        if let Some(voice) = self.voice.upgrade() {
            voice.audio.mixer().remove(id);
            voice.video.forget(FrameSource::Remote(id));
            voice.packets.forget(id);
        }
    }

    /// Странице не хватает кадров. Обычно довольно попросить полный, а не помогло — начинаем заново.
    async fn refresh(&mut self, id: LinkId) {
        let Some(link) = self.links.get_mut(&id) else { return };
        if !link.settled() {
            return;
        }
        let asked = if link.since.elapsed() > FORGIVEN { 1 } else { link.asked + 1 };
        (link.since, link.asked) = (Instant::now(), asked);
        if let Some(Seat::Own(viewer, _)) = &link.seat {
            viewer.refresh();
            if asked >= ASKED {
                self.unseated(id, "картинка не держится").await;
            }
            return;
        }
        if asked >= ASKED || self.calls.refresh(id, link.packed).await.is_err() {
            self.renew(id).await;
        }
    }

    /// Начинает смотреть стрим заново: первый кадр нового соединения всегда полный.
    async fn renew(&mut self, id: LinkId) {
        let Some(link) = self.links.get(&id) else { return };
        let device = link.device.clone();
        tracing::info!("стрим: смотрим заново");
        self.close(id, Some(why::RETRY)).await;
        if let Some(peer) = self.talk.as_mut().and_then(|talk| talk.peers.get_mut(&device)) {
            peer.watch_retry = Instant::now();
        }
        self.start_watching();
    }

    /// Плеер страницы отказал, или человек передумал: стримы переходят на другой способ.
    async fn match_players(&mut self) {
        let Some(voice) = self.voice.upgrade() else { return };
        let wanted = voice.wants_packed().is_some();
        let other = |link: &Link| link.settled() && link.packed != wanted && !self.listens(link);
        let ids: Vec<_> = self.links.iter().filter(|(_, l)| other(l)).map(|(id, _)| *id).collect();
        for id in ids {
            self.renew(id).await;
        }
    }

    /// Соединение не сложилось: закрыть и попробовать ещё раз чуть позже.
    async fn fail(&mut self, id: LinkId) {
        let Some(link) = self.links.get(&id) else { return };
        let (device, kind) = (link.device.clone(), link.kind);
        self.close(id, Some(why::RETRY)).await;
        let Some(peer) = self.talk.as_mut().and_then(|talk| talk.peers.get_mut(&device)) else {
            return;
        };
        match kind {
            Kind::Voice => peer.failed(),
            Kind::Watch => peer.watch_retry = Instant::now() + Duration::from_secs(3),
            Kind::Show => {}
        }
    }

    fn set_volume(&self, id: LinkId) {
        let (Some(voice), Ok(core)) = (self.voice.upgrade(), self.core()) else { return };
        let Some(link) = self.links.get(&id) else { return };
        let peer = self.talk.as_ref().and_then(|talk| talk.peers.get(&link.device));
        let Some(peer) = peer else { return };
        let settings = core.settings();
        let known = match link.kind {
            Kind::Voice => settings.volumes.get(&peer.user),
            _ => settings.stream_volumes.get(&peer.user),
        };
        voice.audio.mixer().set_volume(id, known.copied().unwrap_or(1.0));
    }

    // ---------------------------------------------------------------- сигналы

    async fn on_signal(
        &mut self,
        online: Arc<Online>,
        user: String,
        device: String,
        key: PublicKey,
        body: Value,
    ) -> Result<()> {
        let text = |name: &str| body[name].as_str().unwrap_or_default();
        let link = text("link");
        match text("t") {
            "offer" => self.on_offer(online, user, device, key, link.to_owned(), &body).await,
            "reseal" => self.core()?.on_reseal(&online, &device, &key, &body),
            "own" => self.on_own(online, &user, device, &key, text("id"), text("box")).await,
            "invite" => self.on_invite(online, user, device, &key, text("id"), text("box")),
            "bye" => self.on_bye(&online, &device, link, text("why")).await,
            // Остальное касается только идущего разговора, а он — в своей базе.
            _ if !self.at_home(&online) => Ok(()),
            "answer" => {
                let small = body["small"] == true;
                self.on_answer(&device, link, text("hs"), text("cast"), small).await
            }
            "able" => {
                if self.named(&device, link).is_some() {
                    self.on_able(&device, link, &body);
                }
                Ok(())
            }
            "reach" => match self.named(&device, link) {
                Some(id) => self.on_reach(id, text("box")),
                None => Ok(()),
            },
            "sig" => {
                let Some(id) = self.named(&device, link) else { return Ok(()) };
                for data in body["d"].as_array().into_iter().flatten().take(100) {
                    let data = decode(data.as_str().unwrap_or_default())?;
                    if let Err(error) = self.calls.signal(id, &data).await {
                        tracing::debug!("сигнал не принят: {error:#}");
                    }
                }
                Ok(())
            }
            "live" => {
                if self.named(&device, link).is_some() {
                    self.on_live(&device, body["on"] == true, body["sound"] == true).await;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn on_offer(
        &mut self,
        online: Arc<Online>,
        user: String,
        device: String,
        key: PublicKey,
        name: String,
        body: &Value,
    ) -> Result<()> {
        if let Some(incoming) = &mut self.incoming
            && incoming.link == name
            && Arc::ptr_eq(&incoming.online, &online)
        {
            incoming.heard = Instant::now();
        }
        if Uuid::parse_str(&name).is_err() || !self.first_time(&name) {
            return Ok(());
        }

        let core = self.core()?;
        let own = online.device().context("нет устройства")?;
        let binding = Binding { id: &name, place: "", from_device: &device, to_device: &own };
        let sealed = body["hs"].as_str().unwrap_or_default();
        let opened = core.open_offer(&online, &device, &key, binding, sealed, &body["seal"])?;
        let Some((received, note)) = opened else { return Ok(()) };
        let note: Note = serde_json::from_slice(&note)?;
        if (now() - note.at).abs() > STALE {
            bail!("предложение разговора просрочено или часы сбиты");
        }

        let ours = self.at_home(&online) && self.name().as_ref() == Some(&note.room);
        if note.kind == NoteKind::Watch {
            return self
                .on_viewer(
                    &online,
                    &device,
                    name,
                    ours,
                    [note.cast, note.small, note.h265],
                    received,
                )
                .await;
        }
        if ours {
            if !self.lets_in(&core, &online, &user, &device, &key, &name, note.take).await {
                return Ok(());
            }
            return self.on_same_room(&online, device, name, received).await;
        }
        let Some(call) = note.room.strip_prefix("dm:").map(str::to_owned) else {
            // Мы уже вышли из этого канала, а собеседник ещё не знает.
            bye(&online, &device, &name, why::LEAVE);
            return Ok(());
        };
        if note.take {
            // Разговор закончился раньше, чем его успели перенести: это не новый звонок.
            bye(&online, &device, &name, why::LEAVE);
            return Ok(());
        }
        if note.again {
            // Приложение перезапустили посреди разговора. Звенеть незачем: вернуться в него
            // предложит приглашение.
            return Ok(());
        }
        if !core.may_ring(&online, &user) {
            tracing::info!("звонок от незнакомого человека пропущен");
            return Ok(());
        }
        if !core.can_meet(&online, &user) {
            // Ответив, мы раскрыли бы свой адрес: пусть человек сначала это разрешит.
            return core.ask_permission(&online, &user);
        }
        // Вышел и звонит снова, а мы всё ещё ждём его в разговоре: он просто возвращается.
        if self.at_home(&online)
            && let Some(talk) = self.talk.as_mut().filter(|talk| talk.gone)
            && let Place::Dm { user: known, call: old, .. } = &mut talk.place
            && *known == user
        {
            *old = call;
            (talk.gone, talk.heard) = (false, Instant::now());
            talk.peers.clear();
            self.add_peer(&device, Peer::new(user, key));
            return self.answer(&device, name, Kind::Voice, false, false, received).await;
        }
        // Позвонили друг другу одновременно: остаётся вызов устройства с меньшим номером.
        if self.at_home(&online)
            && let Some(Talk { place: Place::Dm { user: known, answered: false, .. }, .. }) =
                &self.talk
            && *known == user
        {
            if own < device {
                return Ok(());
            }
            for id in self.links.keys().copied().collect::<Vec<_>>() {
                self.close(id, None).await;
            }
            let place = Place::Dm { user: user.clone(), call, mine: false, answered: true };
            self.begin(online, place, None);
            self.add_peer(&device, Peer::new(user, key));
            self.audio(true);
            return self.answer(&device, name, Kind::Voice, false, false, received).await;
        }
        // Тот, кто сидит в разговоре один, и тот, у кого вызов отзвенел, не заняты.
        let busy = self.talk.as_ref().is_some_and(|talk| !talk.gone)
            || self.incoming.as_ref().is_some_and(|incoming| !incoming.quiet());
        if busy {
            bye(&online, &device, &name, why::BUSY);
            return Ok(());
        }
        let (since, heard) = (Instant::now(), Instant::now());
        let received = Box::new(received);
        self.incoming =
            Some(Incoming { online, user, device, key, link: name, call, received, since, heard });
        Ok(())
    }

    /// Наш ли это собеседник, раз он называет наш разговор.
    #[allow(clippy::too_many_arguments)]
    async fn lets_in(
        &mut self,
        core: &Arc<Core>,
        online: &Arc<Online>,
        user: &str,
        device: &str,
        key: &PublicKey,
        name: &str,
        take: bool,
    ) -> bool {
        if let Some(Talk { place: Place::Channel { server, .. }, .. }) = &self.talk
            && !core.is_member(online, server, user)
        {
            // Возможно, это участник, о котором мы ещё не знаем.
            let refresh = core.refresh_servers(online);
            let _ = tokio::time::timeout(Duration::from_secs(3), refresh).await;
        }
        let Some(talk) = &mut self.talk else { return false };
        if let Place::Channel { server, .. } = &talk.place {
            // Со своим вторым устройством говорить не о чем: одно из них сейчас выйдет.
            if user == online.user {
                return false;
            }
            if !core.is_member(online, server, user) {
                tracing::warn!("в канал стучится посторонний");
                return false;
            }
            let peer = || Peer::new(user.to_owned(), key.clone());
            talk.peers.entry(device.to_owned()).or_insert_with(peer);
            return true;
        }
        if talk.peers.contains_key(device) {
            if std::mem::take(&mut talk.gone) {
                talk.heard = Instant::now();
            }
            return true;
        }
        let Place::Dm { user: known, answered: true, .. } = &talk.place else { return false };
        if known != user {
            return false;
        }
        if !take {
            // Это прежнее устройство: оно ещё не знает, что собеседник пересел на другое.
            bye(online, device, name, why::MOVED);
            return false;
        }
        // Номер разговора знают только его участники: сервер видит лишь запечатанное. А новому
        // устройству верим не больше, чем при обычном звонке.
        let keys = core.trusted(online, user).unwrap_or_default();
        if keys.get(device) != Some(key) {
            bye(online, device, name, why::LEAVE);
            self.notice(
                true,
                "Собеседник пересел на новое устройство: сверьте его ключ и созвонитесь снова",
            );
            return false;
        }
        talk.peers.clear();
        talk.heard = Instant::now();
        talk.gone = false;
        self.add_peer(device, Peer::new(user.to_owned(), key.clone()));
        for id in self.links.keys().copied().collect::<Vec<_>>() {
            self.close(id, Some(why::MOVED)).await;
        }
        self.notice(false, "Собеседник продолжил разговор с другого устройства");
        true
    }

    /// Соединиться хочет участник нашего же разговора.
    async fn on_same_room(
        &mut self,
        online: &Online,
        device: String,
        name: String,
        received: Received,
    ) -> Result<()> {
        if let Some(id) = self.find(&device, Kind::Voice) {
            let offered = matches!(self.links[&id].stage, Stage::Offered { .. });
            if offered && online.device().is_some_and(|own| own < device) {
                // Предложили одновременно: наше главнее, и ответ на него уже в пути.
                return Ok(());
            }
            self.close(id, None).await;
        }
        self.answer(&device, name, Kind::Voice, false, false, received).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn on_viewer(
        &mut self,
        online: &Arc<Online>,
        device: &str,
        name: String,
        ours: bool,
        [able, small, h265]: [bool; 3],
        received: Received,
    ) -> Result<()> {
        let viewers = self.links.values().filter(|l| l.kind == Kind::Show && !l.is_guest()).count();
        let guest = self.find(device, Kind::Voice).is_none_or(|id| !self.links[&id].up());
        if !ours || guest || self.stream.is_none() || viewers >= MAX_VIEWERS {
            bye(online, device, &name, why::STOP);
            return Ok(());
        }
        if let Some(old) = self.find(device, Kind::Show) {
            self.close(old, None).await;
        }
        self.answer(device, name.clone(), Kind::Show, able, small, received).await?;
        if let Some(link) = self.named(device, &name).and_then(|id| self.links.get_mut(&id)) {
            link.h265 = h265;
        }
        self.check_format().await;
        self.match_viewers().await;
        self.match_small().await;
        Ok(())
    }

    async fn on_answer(
        &mut self,
        device: &str,
        name: &str,
        sealed: &str,
        ticket: &str,
        small: bool,
    ) -> Result<()> {
        let Some(id) = self.named(device, name) else { return Ok(()) };
        let link = self.links.get_mut(&id).context("соединение исчезло")?;
        if !matches!(link.stage, Stage::Offered { .. }) {
            return Ok(());
        }
        let stage = std::mem::replace(&mut link.stage, Stage::Opening);
        link.since = Instant::now();
        let Stage::Offered { offer, .. } = stage else { return Ok(()) };
        let key = match offer.finish(sealed) {
            Ok(key) => key,
            Err(error) => {
                self.fail(id).await;
                return Err(error);
            }
        };
        if !ticket.is_empty() && self.links[&id].kind == Kind::Watch {
            if !small && self.wants_small(device) {
                // Старая версия маленького стрима не умеет, а большой к нам не проходит.
                self.unseated(id, "маленькой версии нет").await;
                return Ok(());
            }
            if let Err(error) = self.sit(id, &key, ticket) {
                self.unseated(id, "билет не подошёл").await;
                return Err(error);
            }
            return Ok(());
        }
        self.answered(device).await;
        if let Err(error) = self.open(id, &key, true).await {
            self.fail(id).await;
            return Err(error);
        }
        Ok(())
    }

    /// На личный звонок ответили: остальные устройства собеседника пусть замолчат.
    async fn answered(&mut self, device: &str) {
        let user = match &mut self.talk {
            Some(Talk { place: Place::Dm { user, answered, .. }, .. }) if !*answered => {
                *answered = true;
                user.clone()
            }
            _ => return,
        };
        let others = self.links.iter().filter(|(_, link)| link.device != device);
        for id in others.map(|(id, _)| *id).collect::<Vec<_>>() {
            self.close(id, Some(why::ELSEWHERE)).await;
        }
        let (Ok(core), Ok(online)) = (self.core(), self.home()) else { return };
        let keys = core.trusted(&online, &user).unwrap_or_default();
        if let Some(key) = keys.get(device) {
            self.add_peer(device, Peer::new(user, key.clone()));
        }
        if let Some(talk) = &mut self.talk {
            talk.heard = Instant::now();
        }
        self.audio(true);
    }

    async fn on_bye(
        &mut self,
        online: &Arc<Online>,
        device: &str,
        name: &str,
        reason: &str,
    ) -> Result<()> {
        let this = |incoming: &mut Incoming| {
            incoming.link == name
                && incoming.device == device
                && Arc::ptr_eq(&incoming.online, online)
        };
        if self.incoming.take_if(this).is_some() || !self.at_home(online) {
            return Ok(());
        }
        let Some(id) = self.named(device, name) else { return Ok(()) };
        let kind = self.links[&id].kind;
        self.close(id, None).await;
        match kind {
            Kind::Show => return Ok(()),
            Kind::Watch => {
                if let Some(peer) = self.talk.as_mut().and_then(|talk| talk.peers.get_mut(device)) {
                    peer.watch_retry = Instant::now() + Duration::from_secs(1);
                    if reason != why::RETRY {
                        peer.watch = false;
                        peer.live = false;
                    }
                }
                return Ok(());
            }
            Kind::Voice => {}
        }
        let Some(talk) = &mut self.talk else { return Ok(()) };
        match &talk.place {
            Place::Dm { answered: false, .. } => {
                let text = match reason {
                    why::DECLINE => "Звонок отклонён",
                    why::BUSY => "Собеседник занят другим разговором",
                    // Остальные устройства ещё звонят.
                    _ if !self.links.is_empty() => return Ok(()),
                    _ => "Дозвониться не вышло",
                };
                if reason == why::DECLINE
                    && let Place::Dm { answered, .. } = &mut talk.place
                {
                    // Человек видел звонок сам: сообщать о пропущенном незачем.
                    *answered = true;
                }
                self.leave(Some(text)).await;
            }
            Place::Dm { .. } if reason == why::LEAVE && talk.taking => {
                self.leave(Some("Собеседник вышел")).await;
            }
            Place::Dm { .. } if matches!(reason, why::LEAVE | why::DECLINE) => {
                self.stay(device).await;
            }
            Place::Dm { .. } if reason == why::MOVED => {
                self.leave(Some("Разговор продолжается на другом вашем устройстве")).await;
            }
            _ => {
                if let Some(peer) = talk.peers.get_mut(device) {
                    // Ушёл из канала — список присутствующих скоро это подтвердит.
                    let pause = if reason == why::LEAVE { 5 } else { 0 };
                    peer.retry = Instant::now() + Duration::from_secs(pause);
                    peer.live = false;
                }
            }
        }
        self.sync_places().await
    }

    async fn on_live(&mut self, device: &str, on: bool, only_sound: bool) {
        let Some(talk) = &mut self.talk else { return };
        let private = matches!(talk.place, Place::Dm { .. });
        let Some(peer) = talk.peers.get_mut(device) else { return };
        (peer.live, peer.only_sound) = (on, only_sound);
        // Новый стрим — новая попытка.
        peer.narrow &= on;
        peer.small &= on;
        // В личном звонке стрим показывают именно вам.
        peer.watch = on && (private || peer.watch);
        peer.watch_retry = Instant::now();
        if !on && let Some(id) = self.find(device, Kind::Watch) {
            self.close(id, None).await;
        }
        self.start_watching();
    }

    // ---------------------------------------------------------------- события движка

    async fn on_engine(&mut self, event: EngineEvent) -> Result<()> {
        match event {
            EngineEvent::Connection { link, state } => {
                let Some(known) = self.links.get_mut(&link) else { return Ok(()) };
                match state {
                    ConnectionState::Connected => {
                        known.stage = Stage::Up;
                        self.on_up(link).await;
                    }
                    ConnectionState::Connecting => {
                        if known.up() {
                            known.stage = Stage::Lost(Instant::now());
                            if let Ok(home) = self.home() {
                                home.recheck();
                            }
                        }
                    }
                    ConnectionState::Failed | ConnectionState::Closed => self.fail(link).await,
                }
            }
            EngineEvent::Signal { link, data } => {
                if let Some(link) = self.links.get(&link) {
                    self.post(&link.device, Post::Signal { link: link.name.clone(), data });
                }
            }
            EngineEvent::RemoteMuted { link, muted } => {
                if let Some(link) = self.links.get_mut(&link) {
                    link.muted = muted;
                }
            }
            EngineEvent::RemoteVideo { link, active } => {
                if let Some(known) = self.links.get_mut(&link) {
                    known.video = active;
                }
                if !active && let Some(voice) = self.voice.upgrade() {
                    voice.video.forget(FrameSource::Remote(link));
                    voice.packets.forget(link);
                }
            }
            EngineEvent::CaptureEnded(Capture::Camera) => {
                if self.camera.is_some() {
                    self.set_camera(None).await?;
                    self.notice(true, "Камера отключилась");
                }
            }
            EngineEvent::CaptureEnded(Capture::Screen) => {
                if self.stream.is_some() {
                    self.stop_stream().await;
                    self.notice(false, "Стрим остановлен");
                }
            }
            EngineEvent::SharingFailed(SMALL) => self.end_small().await,
            EngineEvent::SharingFailed(_) => {
                if self.refuse_h265() {
                    // Видеокарта не справилась с H265, а с H264, может, и справится.
                    self.start_sharing();
                } else if self.shared() {
                    self.separate(Sharing::Broken).await;
                }
            }
            EngineEvent::Control(CallControl::ToggleMute) => {
                let muted = !self.muted;
                Box::pin(self.handle(Order::Mute(muted))).await?;
            }
            EngineEvent::Control(CallControl::Leave) => self.leave(None).await,
            EngineEvent::Audio(_) | EngineEvent::Video(_) | EngineEvent::Packet(_) => {}
        }
        Ok(())
    }

    async fn on_up(&mut self, id: LinkId) {
        self.set_volume(id);
        let Some(link) = self.links.get(&id) else { return };
        if link.kind != Kind::Voice {
            return;
        }
        let (device, name) = (link.device.clone(), link.name.clone());
        if let Some(talk) = &mut self.talk {
            talk.since.get_or_insert_with(now);
            talk.heard = Instant::now();
            (talk.taking, talk.gone) = (false, false);
            if let Some(peer) = talk.peers.get_mut(&device) {
                peer.fails = 0;
            }
        }
        self.invite();
        if self.muted {
            let _ = self.calls.set_muted(id, true).await;
        }
        if self.stream.is_some() {
            self.post(&device, self.live_note(&name, true));
            self.ask_format(id);
        }
    }

    // ---------------------------------------------------------------- микрофон, камера, стрим

    fn deafen(&mut self, deafened: bool) -> Result<()> {
        self.deafened = deafened;
        self.voice.upgrade().context("приложение закрывается")?.audio.set_deafened(deafened);
        Ok(())
    }

    async fn set_muted(&mut self, muted: bool) -> Result<()> {
        self.muted = muted;
        self.voice.upgrade().context("приложение закрывается")?.audio.set_muted(muted);
        for id in self.up(Kind::Voice) {
            let _ = self.calls.set_muted(id, muted).await;
        }
        Ok(())
    }

    pub(super) fn up(&self, kind: Kind) -> Vec<LinkId> {
        let links = self.links.iter().filter(|(_, link)| link.kind == kind && link.up());
        links.map(|(id, _)| *id).collect()
    }

    /// Захват начинается в стороне: система может долго ждать ответа человека.
    fn capture(&mut self, capture: Capture, request: StreamRequest, input: VideoInput) {
        self.attempts += 1;
        let attempt = self.attempts;
        self.starting.insert(capture, (attempt, request));
        let (voice, calls) = (self.voice.clone(), self.calls.clone());
        tokio::spawn(async move {
            let started = calls.start_capture(capture, &input).await;
            if let Some(voice) = voice.upgrade() {
                voice.tell(Order::Captured(capture, attempt, started));
            }
        });
    }

    async fn captured(&mut self, capture: Capture, attempt: u64, result: Result<()>) -> Result<()> {
        if self.starting.get(&capture).is_some_and(|(latest, _)| *latest != attempt) {
            // Уже запускается следующий захват, этот он остановит сам.
            return Ok(());
        }
        let request = self.starting.remove(&capture).map(|(_, request)| request);
        let Some(request) = request.filter(|_| self.talk.is_some()) else {
            // Пока система спрашивала, человек передумал.
            self.calls.stop_capture(capture).await;
            return Ok(());
        };
        if let Err(error) = result {
            let what =
                if capture == Capture::Camera { "Камера" } else { "Показ экрана" };
            self.notice(true, &format!("{what}: {error:#}"));
            // Прежнюю камеру уже выключили ради новой: возвращаем её.
            if capture == Capture::Camera
                && let Some(before) = self.camera.clone()
            {
                self.set_camera(None).await?;
                if Some(&before) != request.device.as_ref() {
                    self.set_camera(Some(before)).await?;
                }
            }
            return Ok(());
        }
        match capture {
            Capture::Camera => {
                let core = self.voice.upgrade().and_then(|voice| voice.core.upgrade());
                if let (Some(core), Some(device)) = (core, &request.device) {
                    core.remember_camera(device);
                }
                self.camera = request.device;
                self.update_tracks(Kind::Voice).await;
            }
            Capture::Screen => {
                self.gear = Gear::default();
                self.choose_encoder().await;
                self.stream = Some(request);
                self.streaming();
            }
        }
        Ok(())
    }

    pub(super) async fn update_tracks(&self, kind: Kind) {
        if kind == Kind::Show {
            self.update_shared().await;
        }
        for id in self.links.iter().filter(|(_, l)| l.kind == kind).map(|(id, _)| *id) {
            if !Self::takes_tracks(&self.links[&id]) {
                continue;
            }
            if let Err(error) = self.calls.set_tracks(id, self.tracks(kind)).await {
                tracing::warn!("видео: {error:#}");
            }
        }
    }

    /// Выполняет выбор человека, а если он его не делал, начинает с видеокарты.
    async fn choose_encoder(&mut self) {
        let settings =
            self.voice.upgrade().and_then(|voice| Some(voice.core.upgrade()?.settings()));
        let encoder = settings.map(|settings| settings.encoder).unwrap_or_default();
        let changed = self.encoder != encoder;
        if changed {
            self.gear = Gear::default();
        }
        if changed || matches!(self.gear, Gear::Card) {
            self.encoder.clone_from(&encoder);
            self.calls.set_encoder((!encoder.is_empty()).then_some(encoder));
        }
        if changed {
            self.check_format().await;
            self.update_tracks(Kind::Show).await;
        }
    }

    /// Успевает ли тот, кто сжимает стрим.
    async fn watch_encoder(&mut self) {
        let Some(input) = self.stream.as_ref().and_then(screen_input) else { return };
        if !self.encoder.is_empty() || self.up(Kind::Show).is_empty() {
            return;
        }
        let limit = f32::from(input.size.fps);
        let wanted = self.calls.screen_fps().unwrap_or(limit).min(limit);
        let sending = self.calls.sending();
        let Some(turn) = self.gear.look(std::time::Instant::now(), sending.as_ref(), wanted) else {
            return;
        };
        tracing::info!("стрим: {sending:?}, а нужно {wanted:.0} к/с, теперь сжимает {turn:?}");
        self.calls.set_encoder((turn == Turn::Processor).then(|| PROCESSOR.to_owned()));
        self.check_format().await;
        self.update_tracks(Kind::Show).await;
    }

    async fn set_camera(&mut self, device: Option<String>) -> Result<()> {
        let Some(device) = device else {
            self.starting.remove(&Capture::Camera);
            if self.camera.take().is_some() {
                self.update_tracks(Kind::Voice).await;
                self.calls.stop_capture(Capture::Camera).await;
                if let Some(voice) = self.voice.upgrade() {
                    voice.video.forget(FrameSource::Own(Capture::Camera));
                }
            }
            return Ok(());
        };
        if self.talk.is_none() {
            bail!("Камеру можно включить во время разговора");
        }
        if self.starting.contains_key(&Capture::Camera) || self.camera.as_ref() == Some(&device) {
            return Ok(());
        }
        let input = VideoInput { device: device.clone(), size: CAMERA };
        let request = StreamRequest { device: Some(device), ..Default::default() };
        self.capture(Capture::Camera, request, input);
        Ok(())
    }

    fn start_stream(&mut self, request: StreamRequest) -> Result<()> {
        if self.talk.is_none() {
            bail!("Стрим можно начать во время разговора");
        }
        if self.stream.is_some() || self.starting.contains_key(&Capture::Screen) {
            bail!("Стрим уже идёт");
        }
        if request.device.is_none() && request.sound.is_none() {
            bail!("Выберите, что показывать");
        }
        match screen_input(&request) {
            Some(input) => {
                self.prepare_format();
                self.capture(Capture::Screen, request, input);
            }
            // Снимать нечего, а звук откроется сам.
            None => self.stream = Some(request),
        }
        if self.stream.is_some() {
            self.streaming();
        }
        Ok(())
    }

    /// Стрим начался: включает его звук и рассказывает о нём остальным.
    fn streaming(&mut self) {
        if let (Some(voice), Some(request)) = (self.voice.upgrade(), &self.stream) {
            voice.audio.set_system_capture(request.sound.clone());
        }
        self.try_hosting();
        self.tell_live(true);
    }

    async fn stop_stream(&mut self) {
        self.starting.remove(&Capture::Screen);
        if self.stream.take().is_none() {
            return;
        }
        self.tell_live(false);
        let viewers = self.links.iter().filter(|(_, link)| link.kind == Kind::Show);
        for id in viewers.map(|(id, _)| *id).collect::<Vec<_>>() {
            self.close(id, Some(why::STOP)).await;
        }
        self.end_hosting(Hosting::Off).await;
        self.separate(Sharing::Off).await;
        self.calls.stop_capture(Capture::Screen).await;
        if let Some(voice) = self.voice.upgrade() {
            voice.audio.set_system_capture(None);
            voice.video.forget(FrameSource::Own(Capture::Screen));
        }
    }

    fn tell_live(&self, on: bool) {
        for id in self.up(Kind::Voice) {
            let link = &self.links[&id];
            self.post(&link.device, self.live_note(&link.name, on));
        }
    }

    fn live_note(&self, link: &str, on: bool) -> Post {
        let mut body = json!({ "t": "live", "link": link, "on": on });
        if on && self.only_sound() {
            body["sound"] = true.into();
        }
        Post::Other(body)
    }

    async fn watch(&mut self, device: &str, on: bool) -> Result<()> {
        let talk = self.talk.as_mut().context("Разговор уже закончился")?;
        let peer = talk.peers.get_mut(device).context("Этот человек уже вышел")?;
        peer.watch = on;
        // Включили стрим заново: вдруг канал уже хорош и для большой версии.
        peer.small = false;
        peer.watch_retry = Instant::now();
        if !on && let Some(id) = self.find(device, Kind::Watch) {
            self.close(id, Some(why::STOP)).await;
        }
        self.start_watching();
        Ok(())
    }

    /// Просит стрим у тех, кого хочется смотреть.
    pub(super) fn start_watching(&mut self) {
        let Some(talk) = &self.talk else { return };
        let now = Instant::now();
        let wanted = talk.peers.iter().filter(|(device, peer)| {
            let line = self.find(device, Kind::Voice).is_some_and(|id| self.links[&id].up());
            let watching = self.find(device, Kind::Watch).is_some();
            peer.watch && peer.live && peer.watch_retry <= now && line && !watching
        });
        let wanted: Vec<_> = wanted.map(|(d, peer)| (d.clone(), peer.key.clone())).collect();
        for (device, key) in wanted {
            if let Err(error) = self.offer(&device, &key, Kind::Watch) {
                tracing::warn!("стрим: {error:#}");
            }
        }
    }

    // ---------------------------------------------------------------- порядок

    /// Сверяет собеседников со списком присутствующих в канале.
    async fn sync_places(&mut self) -> Result<()> {
        let Some(Talk { place: Place::Channel { server, channel }, .. }) = &self.talk else {
            return Ok(());
        };
        let (server, channel) = (server.clone(), channel.clone());
        let (core, online) = (self.core()?, self.home()?);
        let own = online.device();
        // Кому принадлежит устройство, решают известные ключи, а не слова самого устройства.
        let (exists, owners) = core.account(&online, |account| {
            let known = account.servers.iter().find(|known| known.id == server);
            let exists = known.is_some_and(|s| s.channels.iter().any(|c| c.id == channel));
            let members = known.into_iter().flat_map(|server| &server.members);
            let owners: HashMap<String, (String, PublicKey)> = members
                .filter(|member| member.id != online.user)
                .filter_map(|member| Some((member.id.clone(), account.people.get(&member.id)?)))
                .filter(|(_, person)| !person.blocked)
                .flat_map(|(user, person)| {
                    let devices = person.devices.iter();
                    let ours = devices.filter({
                        let user = user.clone();
                        move |(_, key)| known.is_some_and(|s| account.admits(s, &user, key))
                    });
                    ours.filter_map(move |(device, key)| {
                        Some((device.clone(), (user.clone(), PublicKey::parse(key).ok()?)))
                    })
                })
                .collect();
            (exists, owners)
        });
        if !exists {
            self.leave(Some("Этого канала больше нет")).await;
            return Ok(());
        }
        let present: HashMap<String, bool> = {
            let here = online.here.lock();
            let here = here.get(&server).into_iter().flatten();
            here.filter(|(device, place)| {
                place.channel.as_ref() == Some(&channel) && Some(*device) != own.as_ref()
            })
            .map(|(device, place)| (device.clone(), place.live))
            .collect()
        };
        let mut gone = Vec::new();
        if let Some(talk) = &mut self.talk {
            for (device, live) in &present {
                let Some((user, key)) = owners.get(device) else { continue };
                let peer = talk
                    .peers
                    .entry(device.clone())
                    .or_insert_with(|| Peer::new(user.clone(), key.clone()));
                if peer.told_live != *live {
                    (peer.told_live, peer.live) = (*live, *live);
                }
            }
            let expelled = |device: &String| !owners.contains_key(device);
            let missing = |device: &String| !present.contains_key(device);
            let linked: HashSet<&String> = self
                .links
                .values()
                .filter(|link| {
                    link.kind == Kind::Voice && !matches!(link.stage, Stage::Offered { .. })
                })
                .map(|link| &link.device)
                .collect();
            let leaving = talk.peers.keys().filter(|device| {
                // Связь с сервером у человека могла моргнуть, а разговор продолжается.
                expelled(device) || (missing(device) && !linked.contains(device))
            });
            gone = leaving.cloned().collect();
            gone.iter().for_each(|device| drop(talk.peers.remove(device)));
        }
        let extra = self.links.iter().filter(|(_, link)| gone.contains(&link.device));
        for id in extra.map(|(id, _)| *id).collect::<Vec<_>>() {
            self.close(id, Some(why::LEAVE)).await;
        }
        self.connect_peers()
    }

    /// Предлагает соединиться тем, с кем пора.
    fn connect_peers(&mut self) -> Result<()> {
        let Some(talk) = &self.talk else { return Ok(()) };
        if talk.gone || matches!(talk.place, Place::Dm { answered: false, .. }) {
            return Ok(());
        }
        let Some(own) = talk.online.device() else { return Ok(()) };
        let now = Instant::now();
        let waiting = talk.peers.iter().filter(|(device, peer)| {
            let turn = if own < **device { Duration::ZERO } else { YIELD };
            now >= peer.retry + turn && self.find(device, Kind::Voice).is_none()
        });
        let waiting: Vec<_> = waiting.map(|(d, peer)| (d.clone(), peer.key.clone())).collect();
        for (device, key) in waiting {
            self.offer(&device, &key, Kind::Voice)?;
        }
        Ok(())
    }

    async fn tick(&mut self) -> Result<()> {
        if self.incoming.as_ref().is_some_and(|incoming| incoming.heard.elapsed() > SILENT) {
            self.incoming = None;
        }
        self.elsewhere.retain(Away::fresh);
        self.watch_encoder().await;
        self.try_hosting();
        self.check_guests().await;
        self.check_format().await;
        self.match_viewers().await;
        self.match_small().await;
        let Some(talk) = &self.talk else { return Ok(()) };
        let ringing = matches!(talk.place, Place::Dm { answered: false, .. });
        if ringing && talk.started.elapsed() > WAITING {
            self.leave(Some("Никто не ответил")).await;
            return Ok(());
        }
        let private = matches!(talk.place, Place::Dm { .. });

        let moved = self.moved.is_some_and(|when| when.elapsed() < MOVED);
        let patience = if moved { LOST_MOVED } else { LOST };
        let mut late = Vec::new();
        for (id, link) in &mut self.links {
            match &mut link.stage {
                Stage::Offered { body, sent, .. } if ringing => {
                    if sent.elapsed() >= REPEAT {
                        *sent = Instant::now();
                        post(&talk.online, &link.device, Post::Other(body.clone()));
                    }
                }
                Stage::Offered { sent, .. } if sent.elapsed() > ANSWER => late.push(*id),
                Stage::Opening if link.since.elapsed() > OPENING => late.push(*id),
                Stage::Lost(since) if since.elapsed() > patience => late.push(*id),
                _ => {}
            }
        }
        for id in late {
            self.fail(id).await;
        }
        let heard = !self.up(Kind::Voice).is_empty();
        if let Some(talk) = &mut self.talk {
            let patience = if talk.taking { GIVE_UP } else { WAITING };
            if heard || ringing {
                talk.heard = Instant::now();
            } else if private && talk.heard.elapsed() > patience {
                let text = if talk.gone {
                    "Собеседник не вернулся"
                } else {
                    "Связь потеряна"
                };
                self.leave(Some(text)).await;
                return Ok(());
            }
        }
        self.invite();
        self.match_players().await;
        self.start_watching();
        self.connect_peers()
    }

    /// Каким стрим уходит зрителям.
    pub(super) fn sending(&self) -> Option<Sending> {
        if self.own_video().is_none() || self.up(Kind::Show).is_empty() {
            return None;
        }
        let p2c_calls::Sending { width, height, fps, hardware } = self.calls.sending()?;
        let fps = fps.round() as u32;
        let hosted = self.guests() > 0;
        Some(Sending { width, height, fps, hardware, shared: self.shared(), hosted })
    }
}

fn bye(online: &Arc<Online>, device: &str, link: &str, why: &str) {
    post(online, device, Post::Other(json!({ "t": "bye", "link": link, "why": why })));
}

/// Говорит своему устройству то, чего серверу знать незачем.
fn tell(online: &Arc<Online>, device: &str, key: &PublicKey, news: &OwnNews) -> Result<()> {
    whisper(online, device, key, "own", &OwnNote { at: now(), news: news.clone() })
}

/// Запечатывает записку для одного устройства; `kind` — что это за записка.
fn whisper(
    online: &Arc<Online>,
    device: &str,
    key: &PublicKey,
    kind: &str,
    note: &impl Serialize,
) -> Result<()> {
    let own = online.device().context("нет устройства")?;
    let id = Uuid::new_v4().to_string();
    let binding = Binding { id: &id, place: kind, from_device: &own, to_device: device };
    let sealed = online.identity.seal(key, binding, &serde_json::to_vec(note)?)?;
    post(online, device, Post::Other(json!({ "t": kind, "id": id, "box": sealed })));
    Ok(())
}

fn screen_input(request: &StreamRequest) -> Option<VideoInput> {
    let (width, height, fps) = request.quality.dimensions();
    Some(VideoInput { device: request.device.clone()?, size: VideoSize { width, height, fps } })
}
