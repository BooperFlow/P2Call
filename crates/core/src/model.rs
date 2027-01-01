//! То, что видит интерфейс, и то, что присылает сервер.

use std::collections::BTreeMap;

use p2c_shared::{MicLevel, UpdateState};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::history::Message;
use crate::keys::Guard;
use crate::road::MediaView;
use crate::shelf::FileCard;
use crate::store::Trust;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub username: String,
    pub name: String,
    /// Только для показа. Сервер внешности не знает, и слушать о ней его нельзя.
    #[serde(skip_deserializing, skip_serializing_if = "Look::is_plain")]
    pub look: Look,
}

/// Как человек выглядит. Рассказывает об этом он сам и напрямую.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// Когда человек её выбрал: новая сменяет старую, но не наоборот.
    pub at: i64,
    /// Цвет кружка; пусто — по номеру человека.
    pub tint: Option<u8>,
    pub about: String,
    /// Есть ли аватарка.
    pub face: bool,
}

impl Look {
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub owner: String,
    pub invite: String,
    /// Отпечаток картинки. Старая база о картинках не знает.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<String>,
    /// Номер канала присутствия: сменяется, когда кого-то исключают. Старая база его не знает.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    /// Номер ключа, которым закрыт сервер; ноль — ключа нет.
    #[serde(default)]
    pub epoch: u32,
    /// Пропуска устройств участников.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub passes: BTreeMap<String, String>,
    pub channels: Vec<Channel>,
    pub members: Vec<Profile>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub kind: ChannelKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    Text,
    Voice,
}

/// Человек и ключи его устройств в ответе сервера.
#[derive(Deserialize)]
pub struct Card {
    #[serde(flatten)]
    pub profile: Profile,
    pub devices: Vec<DeviceKey>,
}

#[derive(Deserialize)]
pub struct DeviceKey {
    pub id: String,
    pub key: String,
}

/// Знакомый, каким его помнит сервер.
#[derive(Deserialize)]
pub struct Contact {
    #[serde(flatten)]
    pub profile: Profile,
    pub blocked: bool,
    pub at: i64,
}

/// Запечатанное письмо: внутри него — [`Letter`].
pub struct Envelope {
    pub id: Uuid,
    pub to: String,
    pub from: String,
    pub device: String,
    pub channel: Option<String>,
    pub body: String,
    pub at: i64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Letter {
    Text(Note),
    /// Звонил, но не дозвонился.
    Missed,
    /// Своё сообщение с другого своего устройства.
    Own {
        /// Кому оно написано; пусто — в канал.
        with: Option<String>,
        #[serde(flatten)]
        note: Note,
    },
}

/// Содержание сообщения. Версии до 0.6 читают в нём только `text`, поэтому там объяснено
/// словами и всё остальное.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<FileCard>,
    /// Через сколько секунд после отправки сообщение исчезнет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<u32>,
    /// Новый срок для всего разговора; ноль — хранить всегда.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timer: Option<u32>,
    /// Это не новое сообщение, а правка прежнего.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<Change>,
}

/// Правка своего сообщения.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub id: Uuid,
    /// Новый текст; пусто — сообщение удалено.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// Где файл сейчас и как он движется.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct FileView {
    pub phase: FilePhase,
    pub size: u64,
    pub done: u64,
    /// Байт в секунду.
    pub speed: u64,
    /// Кто-то забирает файл у нас.
    pub giving: Option<Giving>,
    /// Лежит в папке, и его можно там показать.
    pub saved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Giving {
    pub done: u64,
    pub speed: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FilePhase {
    /// Файл у собеседника, и его можно получить.
    #[default]
    Offered,
    /// Ждём, пока до него удастся достучаться.
    Waiting,
    Loading,
    Paused,
    Here,
    /// У отправителя его больше нет.
    Lost,
}

/// Свои устройства в настройках.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnDevice {
    pub id: String,
    pub key: String,
    pub created: i64,
    pub seen: i64,
    #[serde(default)]
    pub current: bool,
}

/// Что показать при сверке ключей.
#[derive(Debug, Clone, Serialize)]
pub struct Safety {
    pub code: String,
    pub devices: usize,
    pub trust: Trust,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Хранилище не открылось: связка ключей закрыта или файл повреждён.
    #[default]
    Locked,
    /// Нужен код подключения.
    Connect,
    /// Базы есть, но ни в одну не выполнен вход.
    Login,
    Main,
}

/// Всё, что рисует интерфейс. Приходит целиком при каждой перемене.
#[derive(Debug, Clone, Default, Serialize)]
pub struct State {
    pub stage: Stage,
    pub problem: Option<String>,
    pub guard: Option<Guard>,
    /// Приложение закрывается паролем: на стадии `Locked` его ждут.
    pub locked: bool,
    /// Окно закрыто паролем, а связь работает: звонки и сообщения приходят.
    pub covered: bool,
    /// Нам звонят, а окно закрыто.
    pub rings: bool,
    pub bases: Vec<BaseView>,
    pub call: Option<CallView>,
    pub incoming: Option<Caller>,
    /// Разговор, который идёт на другом своём устройстве: его можно продолжить здесь.
    pub elsewhere: Option<Elsewhere>,
}

/// Подключённая база: у каждой свой аккаунт, свои знакомые и серверы.
#[derive(Debug, Clone, Default, Serialize)]
pub struct BaseView {
    /// Адрес базы; им же её называют в просьбах.
    pub id: String,
    pub title: Option<String>,
    /// Выполнен ли вход.
    pub signed: bool,
    pub online: bool,
    pub me: Profile,
    /// `Changed` — в аккаунте есть устройство, которое ещё не подтвердили.
    pub trust: Trust,
    /// Код для сверки своих устройств: нужен, только пока есть неподтверждённые.
    pub code: Option<String>,
    /// Код, по которому нас добавят, не веря базе на слово: логин и отпечаток ключа.
    pub friend_code: Option<String>,
    /// Пароль этого аккаунта сервер когда-то получал как есть: его стоит сменить.
    pub old_password: bool,
    pub chats: Vec<ChatView>,
    pub servers: Vec<ServerView>,
    /// Это не база, а жизнь без аккаунта.
    pub open: Option<OpenView>,
    /// Свой медиасервер.
    pub media: Option<MediaView>,
    /// Есть ли посредник, через которого можно соединиться, не показывая своего адреса.
    pub detour: bool,
    /// Пора спросить, соединяться ли с незнакомыми людьми базы, чтобы передавать письма.
    pub asks_strangers: bool,
    /// Прячем ли свой адрес сразу от всех.
    pub hides: bool,
    /// Перенос переписки между своими устройствами.
    pub past: PastView,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct PastView {
    /// Своё устройство, которое просит здешнюю переписку.
    pub asks: Option<String>,
    /// Переписка идёт сюда.
    pub takes: Option<Progress>,
}

/// Сколько разговоров уже здесь.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Progress {
    /// На другом устройстве уже согласились.
    pub started: bool,
    pub done: usize,
    pub total: usize,
}

/// Что вернулось из файла.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Restored {
    pub friends: usize,
    pub messages: usize,
    /// Базы, в которые здесь ещё не вошли: их переписка осталась в файле.
    pub missed: Vec<String>,
}

/// Что показать тому, кто без аккаунта, сверх обычного.
#[derive(Debug, Clone, Default, Serialize)]
pub struct OpenView {
    /// Этот же ключ работает на другом устройстве, а здесь остановлен.
    pub paused: bool,
    pub link: Option<LinkView>,
    /// Знакомства, которые ещё не закончились.
    pub meets: Vec<MeetView>,
    /// Кто рядом; пусто — экран «Рядом» закрыт.
    pub near: Option<Vec<Neighbour>>,
    pub nodes: Vec<NodeView>,
    /// Список узлов обычный, а не свой.
    pub usual_nodes: bool,
    pub backup: Option<i64>,
    /// С последней копии друзья изменились.
    pub unsaved: bool,
}

/// Одноразовая ссылка, по которой ещё никто не пришёл.
#[derive(Debug, Clone, Serialize)]
pub struct LinkView {
    pub text: String,
    /// QR-код построчно: «1» — тёмная клетка.
    pub qr: Vec<String>,
    pub until: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MeetView {
    pub id: String,
    /// Имя, которым назвался человек; пусто — он ещё не ответил.
    pub name: Option<String>,
    /// Код безопасности: у обоих он должен быть один и тот же.
    pub code: Option<String>,
    pub near: bool,
    /// Мы пришли по чужой ссылке, а не к нам по нашей.
    pub came: bool,
    /// Ждёт решения здесь; иначе ждём другую сторону.
    pub asks: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Neighbour {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NodeView {
    pub address: String,
    pub ready: bool,
}

/// Кто звонит и в какой базе.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Caller {
    pub base: String,
    #[serde(flatten)]
    pub person: Profile,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Elsewhere {
    pub base: String,
    pub user: Option<String>,
    pub server: Option<String>,
    pub channel: Option<String>,
    pub title: String,
    /// Это не наше устройство, а собеседник: он ждёт нас в разговоре.
    pub invite: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatView {
    #[serde(flatten)]
    pub person: Profile,
    pub blocked: bool,
    /// Незнакомый человек, который просит разрешения написать.
    pub asks: bool,
    /// Человек на связи, но напрямую до него не достучаться.
    pub unreachable: bool,
    /// Прячем ли от него свой сетевой адрес.
    pub hidden: bool,
    pub trust: Trust,
    pub unread: u32,
    pub last: i64,
    /// Через сколько секунд удаляются сообщения; ноль — никогда.
    pub timer: u32,
}

/// Закрыт ли сервер от владельца базы.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HallView {
    /// Ключа у сервера ещё нет: названия и состав решает база.
    #[default]
    Open,
    Sealed,
    /// Ключ есть, но не на этом устройстве.
    Lost,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServerView {
    pub id: String,
    pub name: String,
    pub mine: bool,
    pub owner: String,
    pub invite: String,
    /// Отпечаток картинки, если она уже здесь.
    pub face: Option<String>,
    pub channels: Vec<ChannelView>,
    pub members: Vec<Profile>,
    /// Кто сейчас на связи.
    pub here: Vec<String>,
    /// Видят ли участники, с которыми мы не знакомы, наш сетевой адрес; пусто — ещё не решено.
    pub shown: Option<bool>,
    pub guard: HallView,
    /// Участники, чьи устройства ещё не показали пропуска: им ничего не уходит.
    pub outside: Vec<String>,
    /// Группа без базы отдаёт новичкам то, что написали до них.
    pub past: bool,
    /// Её медиасервер, если владелец его дал.
    pub lent: Option<crate::lent::LentView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChannelView {
    #[serde(flatten)]
    pub channel: Channel,
    pub unread: u32,
    pub timer: u32,
    pub people: Vec<Speaker>,
}

/// Кто сидит в голосовом канале.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Speaker {
    pub device: String,
    pub user: String,
    pub live: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct CallView {
    pub base: String,
    /// Собеседник; пусто — это канал сервера.
    pub user: Option<Profile>,
    pub server: Option<String>,
    pub channel: Option<String>,
    pub title: String,
    pub phase: Phase,
    /// Когда начался разговор, в миллисекундах.
    pub since: Option<i64>,
    pub muted: bool,
    pub deafened: bool,
    /// Какая своя камера включена.
    pub camera: Option<String>,
    pub stream: bool,
    /// Свой стрим — только звук, без картинки.
    pub only_sound: bool,
    pub viewers: usize,
    /// Каким стрим уходит на деле: выбранное качество компьютеру может быть не по силам.
    pub sending: Option<Sending>,
    pub people: Vec<CallPerson>,
}

impl CallView {
    /// Нам ещё не ответили.
    pub fn unanswered(&self) -> bool {
        self.since.is_none() && matches!(self.phase, Phase::Calling | Phase::Waiting)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Sending {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Сжимает видеокарта, а не процессор.
    pub hardware: bool,
    /// Один раз на всех зрителей.
    pub shared: bool,
    /// Зрителям его раздаёт медиасервер.
    pub hosted: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Ждём, пока ответят.
    Calling,
    /// Ждём молча: вызов отзвенел, или собеседник вышел и может вернуться.
    Waiting,
    #[default]
    Connecting,
    Connected,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct CallPerson {
    pub device: String,
    pub person: Profile,
    pub linked: bool,
    /// Напрямую соединиться не выходит.
    pub failed: bool,
    pub muted: bool,
    /// Ключ кадров камеры для команды `video_frame`.
    pub camera: Option<String>,
    pub live: bool,
    /// В его стриме только звук.
    pub only_sound: bool,
    /// Ключ кадров стрима, если его смотрят.
    pub stream: Option<String>,
    pub watching: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum Event {
    State(Box<State>),
    Message {
        base: String,
        chat: String,
        /// Своё сообщение, которого ещё никто не получил.
        waiting: bool,
        /// Встало не в конец разговора, а выше.
        between: bool,
        message: Message,
    },
    /// Сообщение, которое ждало своего часа, получено.
    Delivered {
        base: String,
        chat: String,
        id: Uuid,
    },
    /// Сообщение исправили.
    Changed {
        base: String,
        chat: String,
        message: Message,
    },
    /// В разговор влили переписку с другого устройства: его надо перечитать.
    Refilled {
        base: String,
        chat: String,
    },
    /// Сообщения удалили, или у них вышел срок.
    Gone {
        base: String,
        chat: String,
        ids: Vec<Uuid>,
    },
    /// Файл движется или изменилось его положение.
    File {
        base: String,
        id: Uuid,
        file: FileView,
    },
    /// Устройства тех, кто сейчас говорит.
    Speaking(Vec<String>),
    Level(MicLevel),
    Notice {
        error: bool,
        text: String,
    },
    DevicesChanged,
    Update(UpdateState),
    /// Стоит показать уведомление.
    Alert(Alert),
    /// Начался или закончился входящий вызов.
    Ringing(Option<Caller>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Alert {
    pub base: String,
    pub chat: String,
    pub title: String,
    pub text: String,
    /// `text` — слова собеседника, а не наши.
    pub quote: bool,
}

/// Кто где сидит: устройство → что оно сообщило.
pub type Here = BTreeMap<String, Whereabouts>;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Whereabouts {
    /// Голосовой канал.
    pub channel: Option<String>,
    pub live: bool,
}
