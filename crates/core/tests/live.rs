//! Два приложения разговаривают через настоящий Supabase.
//!
//! Нужен запущенный сервер (`supabase start`) и переменные `P2CALL_TEST_URL` и
//! `P2CALL_TEST_KEY`; без них проверка пропускается.
#![cfg(not(target_os = "android"))]

mod relay;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use p2c_core::*;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep};

const PASSWORD: &str = "correct horse battery";

struct App {
    core: Arc<Core>,
    events: mpsc::UnboundedReceiver<Event>,
    dir: PathBuf,
    login: String,
    base: String,
}

/// Приложение глазами одной базы.
#[derive(Debug, Default)]
struct View {
    stage: Stage,
    signed: bool,
    online: bool,
    me: Profile,
    trust: Trust,
    chats: Vec<ChatView>,
    servers: Vec<ServerView>,
    call: Option<CallView>,
    incoming: Option<Caller>,
    elsewhere: Option<Elsewhere>,
}

fn code() -> Option<String> {
    // База в P2Call Media: у неё код подключения уже готовый.
    if let Ok(code) = std::env::var("P2CALL_TEST_CODE") {
        return Some(code);
    }
    let (url, key) =
        (std::env::var("P2CALL_TEST_URL").ok()?, std::env::var("P2CALL_TEST_KEY").ok()?);
    Some(connection_code(&url, &key).expect("адрес или ключ проверочного сервера не подходят"))
}

fn key() -> String {
    if at_home() {
        return p2c_net::Connection::parse(&code().unwrap()).unwrap().key;
    }
    std::env::var("P2CALL_TEST_KEY").unwrap()
}

/// База дома у друга: вместе с ней есть и медиасервер.
fn at_home() -> bool {
    std::env::var("P2CALL_TEST_CODE").is_ok()
}

/// Тот же сервер под другим именем: для приложения это вторая, отдельная база.
fn second_code() -> String {
    let url = std::env::var("P2CALL_TEST_URL").unwrap().replace("127.0.0.1", "localhost");
    connection_code(&url, &std::env::var("P2CALL_TEST_KEY").unwrap()).unwrap()
}

impl App {
    fn open(dir: PathBuf, login: &str) -> Self {
        let mut options = Options::new(dir.clone(), Guard::File);
        if let Ok(node) = std::env::var("P2CALL_NODES") {
            options.nodes = vec![node];
        }
        Self::with(dir, login, options)
    }

    fn with(dir: PathBuf, login: &str, options: Options) -> Self {
        let (sender, events) = mpsc::unbounded_channel();
        let core = Core::new(options, Box::new(move |event| drop(sender.send(event)))).unwrap();
        Self { core, events, dir, login: login.to_owned(), base: String::new() }
    }

    async fn new(name: &str) -> Self {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let dir = std::env::temp_dir().join(format!("p2call-live-{id}"));
        let app = Self::open(dir, &format!("{name}_{}", &id[..8]));
        app.enter().await
    }

    /// Согласен помогать незнакомым и отдаёт письма другим без долгих раздумий.
    async fn helper(name: &str) -> Self {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let dir = std::env::temp_dir().join(format!("p2call-live-{id}"));
        let lend_after = Duration::from_secs(2);
        let mut options = Options { lend_after, ..Options::new(dir.clone(), Guard::File) };
        if let Ok(node) = std::env::var("P2CALL_NODES") {
            options.nodes = vec![node];
        }
        let app = Self::with(dir, &format!("{name}_{}", &id[..8]), options);
        app.core.let_strangers(true).unwrap();
        app.enter().await
    }

    async fn enter(self) -> Self {
        let mut app = self;
        app.base = app.core.add_base(&code().unwrap()).await.unwrap();
        app.core.sign_up(&app.base, &app.login, PASSWORD).await.unwrap();
        app.until("связь с сервером", |state| state.online).await;
        app
    }

    fn id(&self) -> String {
        self.state().me.id
    }

    fn state(&self) -> View {
        self.look(&self.base)
    }

    fn look(&self, base: &str) -> View {
        let State { stage, bases, call, incoming, elsewhere, .. } = self.core.state();
        let base = bases.into_iter().find(|known| known.id == base).unwrap_or_default();
        let BaseView { signed, online, me, trust, chats, servers, .. } = base;
        View { stage, signed, online, me, trust, chats, servers, call, incoming, elsewhere }
    }

    async fn until(&self, what: &str, check: impl Fn(&View) -> bool) -> View {
        self.until_in(&self.base, what, check).await
    }

    async fn until_in(&self, base: &str, what: &str, check: impl Fn(&View) -> bool) -> View {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let state = self.look(base);
            if check(&state) {
                return state;
            }
            assert!(Instant::now() < end, "{}: не дождались: {what}\n{state:#?}", self.login);
            sleep(Duration::from_millis(50)).await;
        }
    }

    async fn message(&mut self, chat: &str, check: impl Fn(&Body) -> bool) {
        let wait = async {
            loop {
                match self.events.recv().await.unwrap() {
                    Event::Message { chat: place, message, .. }
                        if place == chat && check(&message.body) =>
                    {
                        return;
                    }
                    _ => {}
                }
            }
        };
        let got = tokio::time::timeout(Duration::from_secs(40), wait).await;
        assert!(got.is_ok(), "{}: сообщение в {chat} не пришло", self.login);
    }

    /// Телефон здоровается сам, и только тогда этот компьютер узнаёт, что в аккаунт вошли ещё где-то.
    async fn warned_of_new_device(&mut self) {
        let wait = async {
            loop {
                if let Event::Alert(alert) = self.events.recv().await.unwrap()
                    && alert.title.contains("нового устройства")
                {
                    return;
                }
            }
        };
        let got = tokio::time::timeout(Duration::from_secs(20), wait).await;
        assert!(got.is_ok(), "{}: о новом устройстве не предупредили", self.login);
    }

    /// Сколько сообщений этого разговора ещё никто не получил.
    fn waiting(&self, chat: &str) -> usize {
        self.core.history(&self.base, chat, None).unwrap().waiting.len()
    }

    async fn until_received(&self, chat: &str) {
        self.until("всё получено", |_| self.waiting(chat) == 0).await;
    }

    /// То же приложение того же человека на другом устройстве.
    async fn second(&self) -> Self {
        let mut phone = Self::open(self.dir.join("phone"), &self.login);
        phone.base = phone.core.add_base(&code().unwrap()).await.unwrap();
        phone.core.sign_in(&phone.base, &phone.login, PASSWORD, false).await.unwrap();
        phone.until("второе устройство", |state| state.online).await;
        phone
    }

    /// Человек сверил код на обоих своих устройствах и нажал «Это я».
    async fn admit(&self, other: &Self) {
        let me = self.id();
        for app in [self, other] {
            app.until("незнакомое своё", |state| state.trust == Trust::Changed).await;
        }
        let code = self.core.safety(&self.base, &me).await.unwrap().code;
        assert_eq!(code, other.core.safety(&other.base, &me).await.unwrap().code);
        for app in [self, other] {
            assert!(app.core.trust(&app.base, &me, true, Some("чужой код")).is_err());
            app.core.trust(&app.base, &me, true, Some(&code)).unwrap();
            assert_eq!(app.state().trust, Trust::Unchecked);
        }
    }

    /// Ключи собеседника подтверждены: им самим или его прежним устройством.
    async fn until_known(&self, user: &str, devices: usize) {
        let end = Instant::now() + Duration::from_secs(40);
        loop {
            let safety = self.core.safety(&self.base, user).await.unwrap();
            if safety.devices == devices && safety.trust != Trust::Changed {
                return;
            }
            assert!(Instant::now() < end, "{}: за устройство не поручились", self.login);
            sleep(Duration::from_secs(1)).await;
        }
    }

    async fn close(self) {
        self.core.delete_account(&self.base).await.unwrap();
        drop(self.core);
        // Начатые дела ещё дописывают своё.
        let end = Instant::now() + Duration::from_secs(5);
        while let Err(error) = std::fs::remove_dir_all(&self.dir) {
            assert!(Instant::now() < end, "папка не удаляется: {error}");
            sleep(Duration::from_millis(100)).await;
        }
    }
}

fn is(text: &'static str) -> impl Fn(&Body) -> bool {
    move |body| matches!(body, Body::Text { text: known } if known == text)
}

fn talking(state: &View) -> bool {
    state.call.as_ref().is_some_and(|call| {
        call.phase == Phase::Connected
            && !call.people.is_empty()
            && call.people.iter().all(|p| p.linked)
    })
}

/// Собеседник вышел, и мы ждём его в разговоре.
fn waits(state: &View) -> bool {
    state.call.as_ref().is_some_and(|call| call.phase == Phase::Waiting && call.people.is_empty())
}

macro_rules! need_server {
    () => {
        if code().is_none() {
            eprintln!("пропущено: нет проверочного сервера");
            return;
        }
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_test_writer()
            .try_init();
    };
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_reach_people_online_and_offline() {
    need_server!();
    let (mut a, mut b) = tokio::join!(App::new("alice"), App::new("bob"));
    let (a_id, b_id) = (a.id(), b.id());
    let (to_a, to_b) = (format!("dm:{a_id}"), format!("dm:{b_id}"));

    assert!(a.core.add_contact(&a.base, "nobody_here").await.is_err());
    assert_eq!(a.core.add_contact(&a.base, &b.login.to_uppercase()).await.unwrap(), b_id);
    a.core.send(&a.base, &to_b, "привет").await.unwrap();
    // Незнакомый человек сначала спрашивает: соединение напрямую раскрыло бы ему адрес.
    let asks = |s: &View| s.chats.iter().any(|c| c.person.id == a_id && c.asks);
    b.until("просьба написать", asks).await;
    assert_eq!(a.waiting(&to_b), 1);
    assert!(b.core.history(&b.base, &to_a, None).unwrap().messages.is_empty());
    b.core.open_chat(&b.base, &a_id).await.unwrap();
    b.message(&to_a, is("привет")).await;
    a.until_received(&to_b).await;
    let state = b.until("непрочитанное", |s| s.chats.iter().any(|c| c.unread == 1)).await;
    assert_eq!(state.chats[0].person.username, a.login);
    b.core.view(Some((b.base.clone(), to_a.clone()))).unwrap();
    assert_eq!(b.state().chats[0].unread, 0);
    b.core.send(&b.base, &to_a, "и тебе").await.unwrap();
    a.message(&to_b, is("и тебе")).await;

    let (ours, theirs) = tokio::join!(a.core.safety(&a.base, &b_id), b.core.safety(&b.base, &a_id));
    let (ours, theirs) = (ours.unwrap(), theirs.unwrap());
    assert_eq!(ours.code, theirs.code);
    assert_eq!(ours.devices, 1);

    // Пока человека нет, письма ждут его у отправителя.
    b.core.sign_out(&b.base).await.unwrap();
    b.until("выход", |state| state.stage == Stage::Login).await;
    a.core.send(&a.base, &to_b, "пока тебя не было").await.unwrap();
    // Попытки уже редкие: следующая ещё через полминуты, и письмо не должно её ждать.
    sleep(Duration::from_secs(72)).await;
    assert_eq!(a.waiting(&to_b), 1);
    assert!(b.core.sign_in(&b.base, &b.login, "wrong password", false).await.is_err());
    b.core.sign_in(&b.base, &b.login, PASSWORD, false).await.unwrap();
    let back = Instant::now();
    b.message(&to_a, is("пока тебя не было")).await;
    assert!(back.elapsed() < Duration::from_secs(10), "письмо ждало {:?}", back.elapsed());
    let page = b.core.history(&b.base, &to_a, None).unwrap();
    assert_eq!(page.messages.len(), 3, "{page:?}");
    a.until_received(&to_b).await;

    // Второе устройство: проверенному собеседнику оно видно сразу.
    a.core.trust(&a.base, &b_id, true, None).unwrap();
    let mut phone = b.second().await;
    // Знакомые уже там, хотя переписка осталась на первом.
    let known = |state: &View| state.chats.iter().any(|chat| chat.person.id == a_id);
    phone.until("знакомый на втором устройстве", known).await;
    assert!(phone.core.history(&phone.base, &to_a, None).unwrap().messages.is_empty());
    phone.core.remove_contact(&phone.base, &a_id).unwrap();
    b.until("знакомый убран", |state| !known(state)).await;
    b.core.open_chat(&b.base, &a_id).await.unwrap();
    phone.until("знакомый вернулся", known).await;
    let safety = a.core.safety(&a.base, &b_id).await.unwrap();
    assert_eq!((safety.devices, safety.trust), (2, Trust::Changed));
    assert_ne!(safety.code, ours.code);
    // Прежнему устройству пишут дальше, а новому — только когда за него поручится хозяин.
    a.core.send(&a.base, &to_b, "секрет").await.unwrap();
    b.message(&to_a, is("секрет")).await;
    sleep(Duration::from_secs(2)).await;
    assert!(phone.core.history(&phone.base, &to_a, None).unwrap().messages.is_empty());
    b.admit(&phone).await;
    a.until_known(&b_id, 2).await;
    let state = a.state();
    let friend = state.chats.iter().find(|chat| chat.person.id == b_id).unwrap();
    assert_eq!(
        friend.trust,
        Trust::Verified,
        "код уже сверяли, и новое устройство подтверждено им"
    );
    a.core.send(&a.base, &to_b, "теперь можно").await.unwrap();
    tokio::join!(b.message(&to_a, is("теперь можно")), phone.message(&to_a, is("теперь можно")));
    assert_eq!(b.core.own_devices(&b.base).await.unwrap().len(), 2);
    phone.core.sign_out(&phone.base).await.unwrap();

    // Заблокированного не слышно.
    b.core.set_blocked(&b.base, &a_id, true).await.unwrap();
    a.core.send(&a.base, &to_b, "ау").await.unwrap();
    sleep(Duration::from_secs(3)).await;
    assert_eq!(a.waiting(&to_b), 1);
    let page = b.core.history(&b.base, &to_a, None).unwrap();
    assert!(!page.messages.iter().any(|message| is("ау")(&message.body)));
    b.core.set_blocked(&b.base, &a_id, false).await.unwrap();

    tokio::join!(a.close(), b.close());
}

/// Написанное с одного устройства появляется на всех остальных как своё.
/// Новое устройство забирает прежнюю переписку, когда на старом согласились.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_own_device_brings_the_history_over() {
    need_server!();
    let (a, mut b) = tokio::join!(App::new("rita"), App::new("stas"));
    let (a_id, b_id) = (a.id(), b.id());
    let (to_a, to_b) = (format!("dm:{a_id}"), format!("dm:{b_id}"));
    a.core.add_contact(&a.base, &b.login).await.unwrap();
    b.core.add_contact(&b.base, &a.login).await.unwrap();
    // Больше, чем помещается в одно слово.
    let long = "длинное сообщение ".repeat(150);
    for number in 0..45 {
        a.core.send(&a.base, &to_b, &format!("{number} {long}")).await.unwrap();
    }
    b.core.send(&b.base, &to_a, "ответ").await.unwrap();
    b.message(&to_a, |body| matches!(body, Body::Text { text } if text.starts_with("44 "))).await;
    a.until_received(&to_b).await;
    let seen = |app: &App| {
        let mut all = Vec::new();
        let mut before = None;
        loop {
            let page = app.core.history(&app.base, &to_b, before).unwrap();
            all.splice(0..0, page.messages);
            if page.start == 0 {
                return all;
            }
            before = Some(page.start);
        }
    };
    let end = Instant::now() + Duration::from_secs(30);
    while !seen(&a).iter().any(|message| is("ответ")(&message.body)) {
        assert!(Instant::now() < end, "ответа нет");
        sleep(Duration::from_millis(100)).await;
    }

    let phone = a.second().await;
    assert!(phone.core.take_history(&phone.base).is_err(), "сначала устройство подтверждают");
    a.admit(&phone).await;
    let past = |app: &App| {
        let all = app.core.state().bases;
        all.into_iter().find(|base| base.id == app.base).unwrap().past
    };
    let wait = async |what: &str, check: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs(40);
        while !check() {
            assert!(Instant::now() < end, "не дождались: {what}");
            sleep(Duration::from_millis(50)).await;
        }
    };
    // Отказались — ничего не ушло.
    phone.core.take_history(&phone.base).unwrap();
    wait("просьба", &|| past(&a).asks.is_some()).await;
    let device = past(&a).asks.unwrap();
    a.core.give_history(&a.base, &device, false).unwrap();
    wait("отказ", &|| past(&phone).takes.is_none()).await;
    assert!(phone.core.history(&phone.base, &to_b, None).unwrap().messages.is_empty());
    assert!(a.core.give_history(&a.base, &device, true).is_err(), "уже не просит");
    a.core.forget_refusals(&a.base).unwrap();

    phone.core.take_history(&phone.base).unwrap();
    wait("вторая просьба", &|| past(&a).asks.is_some()).await;
    a.core.give_history(&a.base, &device, true).unwrap();
    wait("переписка", &|| past(&phone).takes.is_none()).await;
    assert_eq!(seen(&phone), seen(&a));
    assert_eq!(phone.state().chats.iter().find(|c| c.person.id == b_id).unwrap().unread, 0);
    [a.dir, b.dir].into_iter().for_each(|dir| drop(std::fs::remove_dir_all(dir)));
}

#[tokio::test(flavor = "multi_thread")]
async fn own_messages_reach_all_own_devices() {
    need_server!();
    let (mut a, mut b) = tokio::join!(App::new("nina"), App::new("oleg"));
    let (a_id, b_id) = (a.id(), b.id());
    let (to_a, to_b) = (format!("dm:{a_id}"), format!("dm:{b_id}"));
    a.core.add_contact(&a.base, &b.login).await.unwrap();
    b.core.add_contact(&b.base, &a.login).await.unwrap();
    let mut phone = a.second().await;
    a.warned_of_new_device().await;
    a.admit(&phone).await;
    let known = |state: &View| state.chats.iter().any(|chat| chat.person.id == b_id);
    phone.until("знакомый на телефоне", known).await;
    // Телефон здоровается и с ним: без этого ответ в первые секунды прошёл бы мимо телефона.
    sleep(Duration::from_secs(2)).await;
    assert_eq!(a.core.own_devices(&a.base).await.unwrap().len(), 2);

    a.core.send(&a.base, &to_b, "с компьютера").await.unwrap();
    tokio::join!(b.message(&to_a, is("с компьютера")), phone.message(&to_b, is("с компьютера")));
    a.until_received(&to_b).await;
    let own = phone.core.history(&phone.base, &to_b, None).unwrap();
    assert_eq!(own.messages.len(), 1, "{own:?}");
    assert_eq!(own.messages[0].from, a_id);
    let chat = |state: &View| state.chats.iter().find(|c| c.person.id == b_id).unwrap().unread;
    assert_eq!(chat(&phone.state()), 0, "своё не бывает непрочитанным");

    // Собеседник отвечает — видно на обоих; ответили с телефона — на компьютере прочитано.
    b.core.send(&b.base, &to_a, "вижу").await.unwrap();
    a.until("ответ", |state| chat(state) == 1).await;
    phone.message(&to_b, is("вижу")).await;
    phone.core.send(&phone.base, &to_b, "с телефона").await.unwrap();
    b.message(&to_a, is("с телефона")).await;
    a.until("ответили с телефона", |state| chat(state) == 0).await;
    // Собеседник сейчас уйдёт, и подтвердить полученное потом будет некому.
    phone.until_received(&to_b).await;

    // Собеседника нет: своё устройство получило, но доставленным это сообщение не считается.
    b.core.sign_out(&b.base).await.unwrap();
    b.until("выход", |state| state.stage == Stage::Login).await;
    a.core.send(&a.base, &to_b, "пока тебя нет").await.unwrap();
    phone.message(&to_b, is("пока тебя нет")).await;
    sleep(Duration::from_secs(1)).await;
    assert_eq!(a.waiting(&to_b), 1);
    assert_eq!(phone.waiting(&to_b), 0);

    // Телефон выключен: догонит, когда вернётся. В каналах так же.
    let server = a.core.create_server(&a.base, "Дом").await.unwrap();
    phone.until("сервер на телефоне", |state| !state.servers.is_empty()).await;
    let state = a.until("сервер", |state| !state.servers.is_empty()).await;
    assert_eq!(state.servers[0].id, server);
    let mut channels = state.servers[0].channels.iter().map(|view| &view.channel);
    let text = channels.find(|channel| channel.kind == ChannelKind::Text).unwrap();
    let place = format!("ch:{}", text.id);
    let dir = a.dir.join("phone");
    drop(phone);
    a.core.send(&a.base, &place, "заметка себе").await.unwrap();
    a.core.send(&a.base, &to_b, "ещё одно").await.unwrap();
    sleep(Duration::from_secs(2)).await;
    let mut phone = App { base: a.base.clone(), ..App::open(dir, &a.login) };
    // Смотрим историю, а не события: письмо могла принять и прошлая копия, пока закрывалась.
    let got = |chat: &str| phone.core.history(&phone.base, chat, None).unwrap().messages;
    let has = |chat: &str, text: &'static str| got(chat).iter().any(|m| is(text)(&m.body));
    phone.until("ещё одно", |_| has(&to_b, "ещё одно")).await;
    phone.until("заметка", |_| has(&place, "заметка себе")).await;
    assert_eq!(got(&to_b).len(), 5);
    b.core.sign_in(&b.base, &b.login, PASSWORD, false).await.unwrap();
    b.message(&to_a, is("ещё одно")).await;
    a.until_received(&to_b).await;

    // Каждое новое своё устройство сначала должен признать человек.
    let mut third = App::open(a.dir.join("third"), &a.login);
    third.base = third.core.add_base(&code().unwrap()).await.unwrap();
    third.core.sign_in(&third.base, &third.login, PASSWORD, false).await.unwrap();
    third.until("третье устройство", |state| state.online).await;
    a.until("незнакомое устройство", |state| state.trust == Trust::Changed).await;
    a.core.send(&a.base, &to_b, "только признанным").await.unwrap();
    tokio::join!(
        b.message(&to_a, is("только признанным")),
        phone.message(&to_b, is("только признанным"))
    );
    sleep(Duration::from_secs(2)).await;
    assert!(third.core.history(&third.base, &to_b, None).unwrap().messages.is_empty());
    a.admit(&third).await;
    third.message(&to_b, is("только признанным")).await;

    third.core.sign_out(&third.base).await.unwrap();
    phone.core.sign_out(&phone.base).await.unwrap();
    drop((phone, third));
    tokio::join!(a.close(), b.close());
}

#[tokio::test(flavor = "multi_thread")]
async fn private_call_with_a_stream() {
    need_server!();
    let (mut a, b, stranger) = tokio::join!(App::new("anna"), App::new("boris"), App::new("eve"));
    let (a_id, b_id) = (a.id(), b.id());
    a.core.add_contact(&a.base, &b.login).await.unwrap();
    b.core.add_contact(&b.base, &a.login).await.unwrap();

    // Незнакомый человек до нас не дозвонится.
    stranger.core.add_contact(&stranger.base, &b.login).await.unwrap();
    stranger.core.voice().call(&stranger.base, &b_id).await.unwrap();
    sleep(Duration::from_secs(3)).await;
    assert!(b.state().incoming.is_none(), "звонит незнакомец");
    stranger.core.voice().hang_up().await;

    a.core.voice().call(&a.base, &b_id).await.unwrap();
    let state = a.until("вызов", |state| state.call.is_some()).await;
    assert_eq!(state.call.unwrap().phase, Phase::Calling);
    let ringing = b.until("звонок", |state| state.incoming.is_some()).await;
    assert_eq!(ringing.incoming.unwrap().person.id, a_id);
    let started = Instant::now();
    b.core.voice().accept().await.unwrap();
    tokio::join!(a.until("разговор", talking), b.until("разговор", talking));
    println!("соединились за {:?}", started.elapsed());

    b.core.voice().mute(true).await.unwrap();
    a.until("микрофон выключен", |s| {
        s.call.as_ref().is_some_and(|c| c.people[0].muted)
    })
    .await;

    // Вместо экрана — кадры из файла: настоящего на машинах проверок нет. В Windows он есть, и
    // снимаем мы его там сами, без библиотеки звонков.
    let device = if cfg!(windows) {
        a.core.voice().screens().await.unwrap().remove(0).id
    } else {
        let file = a.dir.join("frames.yuv");
        let mut picture = vec![180u8; 1280 * 720];
        picture.resize(picture.len() * 3 / 2, 128);
        std::fs::write(&file, picture.repeat(120)).unwrap();
        format!("file:{}", file.display())
    };
    let request = StreamRequest { device: Some(device), ..Default::default() };
    a.core.voice().stream(Some(request)).await.unwrap();
    let watching = |state: &View| {
        state.call.as_ref().is_some_and(|c| c.people.iter().any(|p| p.stream.is_some()))
    };
    let state = b.until("стрим", watching).await;
    let key = state.call.unwrap().people[0].stream.clone().unwrap();
    let end = Instant::now() + Duration::from_secs(15);
    while b.core.voice().frame(&key, "зритель", 4000).await.is_empty() {
        assert!(Instant::now() < end, "кадров стрима нет");
        sleep(Duration::from_millis(50)).await;
    }
    a.until("зритель", |s| s.call.as_ref().is_some_and(|c| c.viewers == 1)).await;

    // Страница научилась распаковывать стримы сама: смотрим тот же стрим сжатым, а откажется —
    // снова обычным. Зритель при этом остаётся один.
    let kind = |state: &View, kind: char| {
        let call = state.call.as_ref();
        call.and_then(|c| c.people[0].stream.clone()).filter(|key| key.starts_with(kind))
    };
    b.core.voice().light(true, 100, false);
    let state = b.until("сжатый стрим", |state| kind(state, 'p').is_some()).await;
    let key = kind(&state, 'p').unwrap();
    let end = Instant::now() + Duration::from_secs(15);
    let packets = loop {
        let packets = b.core.voice().packets(&key, "зритель").await;
        if packets.len() > 1 {
            break packets;
        }
        assert!(Instant::now() < end, "сжатых кадров нет");
    };
    // Первым идёт полный кадр: длина, признак, а за ними размеры, время и само видео.
    assert_eq!((packets[4], &packets[32..37]), (1, &[0, 0, 0, 1, 0x67][..]));
    b.core.voice().light(false, 0, false);
    b.until("обычный стрим", |state| kind(state, 'v').is_some()).await;
    a.until("зритель один", |s| s.call.as_ref().is_some_and(|c| c.viewers == 1)).await;
    a.core.voice().stream(None).await.unwrap();
    b.until("конец стрима", |s| {
        s.call.as_ref().is_some_and(|c| c.people[0].stream.is_none())
    })
    .await;

    // Стрим без картинки: слушатель о ней и не спрашивает.
    let nothing = a.core.voice().stream(Some(StreamRequest::default())).await;
    assert!(nothing.is_err(), "стрим ни о чём");
    b.core.voice().light(true, 100, false);
    let sound = Some("app:никто".to_owned());
    a.core.voice().stream(Some(StreamRequest { sound, ..Default::default() })).await.unwrap();
    let listening = |s: &View| {
        let one = s.call.as_ref().map(|call| &call.people[0]);
        one.is_some_and(|p| p.live && p.only_sound && p.stream.is_some())
    };
    b.until("стрим звука", listening).await;
    a.until("слушатель", |s| {
        s.call.as_ref().is_some_and(|c| c.only_sound && c.viewers == 1 && c.sending.is_none())
    })
    .await;
    b.core.voice().light(false, 0, false);
    a.core.voice().stream(None).await.unwrap();
    b.until("конец звука", |s| s.call.as_ref().is_some_and(|c| !c.people[0].live)).await;

    a.core.voice().hang_up().await;
    b.until("собеседник вышел", waits).await;
    b.core.voice().hang_up().await;
    let call = |body: &Body| matches!(body, Body::Call { mine: true, seconds: Some(_) });
    a.message(&format!("dm:{b_id}"), call).await;

    // Отказ слышен сразу.
    a.core.voice().call(&a.base, &b_id).await.unwrap();
    b.until("второй звонок", |state| state.incoming.is_some()).await;
    b.core.voice().decline().await.unwrap();
    a.until("отказ", |state| state.call.is_none()).await;

    tokio::join!(a.close(), b.close(), stranger.close());
}

#[tokio::test(flavor = "multi_thread")]
async fn server_with_text_and_voice_channels() {
    need_server!();
    let (mut a, mut b, mut c) = tokio::join!(App::new("ann"), App::new("ben"), App::new("cat"));
    let server = a.core.create_server(&a.base, "Дом").await.unwrap();
    let state = a.until("сервер", |state| !state.servers.is_empty()).await;
    let invite = state.servers[0].invite.clone();
    // Сервер закрыт с самого начала, а ключ едет в приглашении.
    assert_eq!(state.servers[0].guard, HallView::Sealed);
    let (bare, _) = invite.split_once('.').expect("в приглашении нет ключа");
    assert!(c.core.join_server(&c.base, bare).await.is_err());
    c.until("без ключа", |s| s.servers.first().is_some_and(|s| s.guard == HallView::Lost)).await;
    assert!(c.state().servers[0].name.is_empty() && c.state().servers[0].channels.is_empty());
    assert!(b.core.join_server(&b.base, "nonsense").await.is_err());
    b.core.join_server(&b.base, &invite).await.unwrap();
    c.core.join_server(&c.base, &invite).await.unwrap();
    let three = |state: &View| state.servers.first().is_some_and(|s| s.here.len() == 3);
    let (state, ..) =
        tokio::join!(a.until("все на связи", three), b.until("все", three), c.until("все", three));
    // Свой сетевой адрес незнакомым соседям никто не показывает, пока сам не разрешит.
    assert_eq!(state.servers[0].shown, None);
    let first = state.servers[0].channels.iter().find(|c| c.channel.kind == ChannelKind::Text);
    let quiet = format!("ch:{}", first.unwrap().channel.id);
    a.core.send(&a.base, &quiet, "меня не видно").await.unwrap();
    if !at_home() {
        // У домашней базы есть медиасервер, и через него адрес никому не виден.
        sleep(Duration::from_secs(4)).await;
        assert!(b.core.history(&b.base, &quiet, None).unwrap().messages.is_empty());
    }
    for app in [&a, &b, &c] {
        app.core.show_address(&app.base, &server, true).unwrap();
    }
    b.message(&quiet, is("меня не видно")).await;
    c.message(&quiet, is("меня не видно")).await;

    let find = |kind| {
        let mut channels = state.servers[0].channels.iter().map(|view| &view.channel);
        channels.find(|channel| channel.kind == kind).unwrap().id.clone()
    };
    let (text, voice) = (find(ChannelKind::Text), find(ChannelKind::Voice));
    // Новое название видят все, а сменить его может только владелец.
    assert!(b.core.rename_channel(&b.base, &text, "чужое").await.is_err());
    a.core.rename_channel(&a.base, &text, "болталка").await.unwrap();
    let named = |state: &View| {
        let mut channels = state.servers.iter().flat_map(|server| &server.channels);
        channels.any(|view| view.channel.id == text && view.channel.name == "болталка")
    };
    b.until("новое название", named).await;
    let chat = format!("ch:{text}");
    a.core.send(&a.base, &chat, "всем привет").await.unwrap();
    b.message(&chat, is("всем привет")).await;
    b.core.send(&b.base, &chat, "ага").await.unwrap();
    a.message(&chat, is("ага")).await;
    // Своё сообщение правит автор, а удалить чужое может только владелец сервера.
    let page = |app: &App| app.core.history(&app.base, &chat, None).unwrap().messages;
    let id = |text: &'static str| {
        let known = page(&a).into_iter().find(|message| is(text)(&message.body));
        known.unwrap_or_else(|| panic!("нет сообщения «{text}»")).id
    };
    let (hello, answer) = (id("всем привет"), id("ага"));
    assert!(b.core.erase(&b.base, &chat, hello).await.is_err());
    assert!(a.core.edit(&a.base, &chat, answer, "подмена").await.is_err());
    a.core.edit(&a.base, &chat, hello, "всем привет!").await.unwrap();
    a.core.erase(&a.base, &chat, answer).await.unwrap();
    for app in [&a, &b, &c] {
        app.until("правка в канале", |_| {
            let seen = page(app);
            seen.iter().any(|m| is("всем привет!")(&m.body)) && seen.iter().all(|m| m.id != answer)
        })
        .await;
    }
    // У голосового канала чат тоже есть.
    let beside = format!("ch:{voice}");
    a.core.send(&a.base, &beside, "рядом").await.unwrap();
    b.message(&beside, is("рядом")).await;
    c.message(&beside, is("рядом")).await;

    // Соседа нет, и по списку присутствующих это видно: зовут его раз в час. Узнать о его
    // возвращении можно только оттуда, ведь знакомыми они не становились.
    let here = |many| move |state: &View| state.servers.first().map(|s| s.here.len()) == Some(many);
    c.core.sign_out(&c.base).await.unwrap();
    a.until("сосед ушёл", here(2)).await;
    a.core.send(&a.base, &chat, "вернёшься — прочтёшь").await.unwrap();
    b.message(&chat, is("вернёшься — прочтёшь")).await;
    sleep(Duration::from_secs(12)).await;
    c.core.sign_in(&c.base, &c.login, PASSWORD, false).await.unwrap();
    let back = Instant::now();
    c.message(&chat, is("вернёшься — прочтёшь")).await;
    assert!(back.elapsed() < Duration::from_secs(10), "сосед ждал {:?}", back.elapsed());
    c.until("все снова", three).await;

    // Картинку ставит владелец, а сама она идёт между участниками, минуя базу.
    let picture = |mark: u8| {
        let mut data =
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x01\0\0\0\x01\0\x08\x02\0\0\0\0\0\0\0".to_vec();
        data.extend((0..18_000).map(|n| (n % 251) as u8 ^ mark));
        data
    };
    let faced = |state: &View| state.servers.first().is_some_and(|server| server.face.is_some());
    let shows = |app: &App, data: &[u8]| {
        app.core.crest(&app.base, &server).is_ok_and(|known| known == data)
    };
    assert!(b.core.set_crest(&b.base, &server, Some(picture(9))).await.is_err());
    a.core.set_crest(&a.base, &server, Some(picture(1))).await.unwrap();
    tokio::join!(b.until("картинка", faced), c.until("картинка", faced));
    assert!(shows(&b, &picture(1)) && shows(&c, &picture(1)));
    // Владельца нет: вернувшийся участник берёт новую картинку у соседа.
    c.core.sign_out(&c.base).await.unwrap();
    b.until("сосед ушёл", here(2)).await;
    a.core.set_crest(&a.base, &server, Some(picture(2))).await.unwrap();
    b.until("новая картинка", |_| shows(&b, &picture(2))).await;
    a.core.sign_out(&a.base).await.unwrap();
    b.until("владелец ушёл", here(1)).await;
    c.core.sign_in(&c.base, &c.login, PASSWORD, false).await.unwrap();
    c.until("картинка от соседа", |_| shows(&c, &picture(2))).await;
    a.core.sign_in(&a.base, &a.login, PASSWORD, false).await.unwrap();
    a.until("владелец вернулся", three).await;
    a.core.set_crest(&a.base, &server, None).await.unwrap();
    c.until("картинку убрали", |state| !faced(state)).await;
    assert!(c.core.crest(&c.base, &server).is_err());
    a.core.set_crest(&a.base, &server, Some(picture(2))).await.unwrap();
    c.until("ту же картинку вернули", |_| shows(&c, &picture(2))).await;

    // Трое в голосовом канале: каждый соединён с каждым.
    for app in [&a, &b, &c] {
        app.core.voice().join(&app.base, &server, &voice).await.unwrap();
    }
    let full = |state: &View| talking(state) && state.call.as_ref().unwrap().people.len() == 2;
    tokio::join!(a.until("трое", full), b.until("трое", full), c.until("трое", full));
    let seen =
        |state: &View| state.servers[0].channels.iter().any(|channel| channel.people.len() == 3);
    a.until("трое в списке", seen).await;

    // Двоим зрителям стрим сжимают один раз, и кадры доходят до обоих. Ушёл один — второй смотрит
    // дальше. Кадры из файла, а он весь из дыр и места не занимает.
    let file = a.dir.join("frames.yuv");
    std::fs::File::create(&file).unwrap().set_len(1280 * 720 * 3 / 2 * 30 * 60).unwrap();
    let device = format!("file:{}", file.display());
    let request = StreamRequest { device: Some(device), ..Default::default() };
    a.core.voice().stream(Some(request)).await.unwrap();
    let live = |state: &View| {
        let people = state.call.iter().flat_map(|call| &call.people);
        people.into_iter().find(|person| person.live).map(|person| person.device.clone())
    };
    for app in [&b, &c] {
        let state = app.until("стрим в канале", |state| live(state).is_some()).await;
        app.core.voice().watch(&live(&state).unwrap(), true).await.unwrap();
    }
    let common = |s: &View| {
        let call = s.call.as_ref();
        call.is_some_and(|c| c.viewers == 2 && c.sending.as_ref().is_some_and(|s| s.shared))
    };
    a.until("одно сжатие на двоих", common).await;
    let watches = async |app: &App| {
        let key = |state: &View| {
            let people = state.call.iter().flat_map(|call| &call.people);
            people.into_iter().find_map(|person| person.stream.clone())
        };
        let state = app.until("стрим открылся", |state| key(state).is_some()).await;
        let key = key(&state).unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        let mut frames = 0;
        while frames < 30 {
            assert!(Instant::now() < end, "{}: пришло кадров: {frames}", app.login);
            if app.core.voice().frame(&key, "зритель", 4000).await.is_empty() {
                sleep(Duration::from_millis(50)).await;
            } else {
                frames += 1;
            }
        }
    };
    tokio::join!(watches(&b), watches(&c));

    c.core.voice().hang_up().await;
    let pair = |state: &View| talking(state) && state.call.as_ref().unwrap().people.len() == 1;
    tokio::join!(a.until("двое", pair), b.until("двое", pair));
    watches(&b).await;
    a.core.voice().stream(None).await.unwrap();

    // Выгнанный сразу теряет и сервер, и разговор.
    let b_id = b.id();
    a.core.kick(&a.base, &server, &b_id).await.unwrap();
    b.until("исключение", |state| state.servers.is_empty() && state.call.is_none()).await;
    a.until("никого", |s| s.call.as_ref().is_some_and(|call| call.people.is_empty())).await;
    // Канал присутствия после этого новый, и оставшиеся на нём встречаются.
    a.core.voice().hang_up().await;
    tokio::join!(a.until("двое остались", here(2)), c.until("двое остались", here(2)));
    c.core.voice().join(&c.base, &server, &voice).await.unwrap();
    a.until("сосед в канале", |state| {
        state.servers[0].channels.iter().any(|channel| channel.people.len() == 1)
    })
    .await;
    c.core.voice().hang_up().await;
    // Ключ после исключения новый: оставшиеся получили его сами, а телефон — от компьютера.
    let state = a.state();
    assert_ne!(
        state.servers[0].invite.split_once('.').unwrap().1,
        invite.split_once('.').unwrap().1
    );
    let sealed = |state: &View| {
        state.servers.first().is_some_and(|s| s.guard == HallView::Sealed && s.name == "Дом")
    };
    let same = |app: &App| app.state().servers[0].invite == a.state().servers[0].invite;
    c.until("новый ключ", |state| sealed(state) && same(&c)).await;
    a.core.send(&a.base, &chat, "остались свои").await.unwrap();
    c.message(&chat, is("остались свои")).await;
    let phone = a.second().await;
    a.admit(&phone).await;
    phone
        .until("ключ сервера на телефоне", |state| {
            sealed(state) && same(&phone)
        })
        .await;
    a.core.delete_server(&a.base, &server).await.unwrap();
    c.until("сервер удалён", |state| state.servers.is_empty()).await;

    tokio::join!(a.close(), b.close(), c.close());
}

/// Разговор переходит на другое устройство и обратно, а собеседник остаётся на связи.
#[tokio::test(flavor = "multi_thread")]
async fn talk_continues_on_another_device() {
    need_server!();
    let (a, b) = tokio::join!(App::new("olga"), App::new("pavel"));
    let (a_id, b_id) = (a.id(), b.id());
    // По коду друга ключ проверен сразу, а чужой код не подходит, и человек не добавляется.
    let code = |app: &App| {
        let bases = app.core.state().bases;
        bases.into_iter().find(|base| base.id == app.base).unwrap().friend_code.unwrap()
    };
    let wrong = code(&a).replace(&a.login, &b.login);
    assert!(a.core.add_contact(&a.base, &wrong).await.is_err() && a.state().chats.is_empty());
    a.core.add_contact(&a.base, &code(&b)).await.unwrap();
    assert_eq!(a.state().chats[0].trust, Trust::Verified);
    b.core.add_contact(&b.base, &a.login).await.unwrap();
    a.core.voice().call(&a.base, &b_id).await.unwrap();
    b.until("звонок", |state| state.incoming.is_some()).await;
    b.core.voice().accept().await.unwrap();
    tokio::join!(a.until("разговор", talking), b.until("разговор", talking));

    // Телефон включили посреди разговора: он узнаёт о нём сам.
    let phone = a.second().await;
    a.admit(&phone).await;
    b.until_known(&a.id(), 2).await;
    let away = |state: &View| state.elsewhere.is_some();
    let state = phone.until("разговор на компьютере", away).await;
    assert_eq!(state.elsewhere.unwrap().user.as_deref(), Some(b_id.as_str()));
    let device = |state: View| state.call.unwrap().people[0].device.clone();
    let first = device(b.state());
    let alone = |state: &View| state.call.is_none();
    let moved = |state: &View| {
        let person = state.call.as_ref().and_then(|call| call.people.first());
        person.is_some_and(|one| one.linked && one.device != first)
    };
    let started = Instant::now();
    phone.core.voice().resume(&phone.base).await.unwrap();
    let (..) = tokio::join!(
        phone.until("разговор на телефоне", talking),
        a.until("компьютер отпустил", alone),
        b.until("собеседник пересел", moved)
    );
    println!("перенесли за {:?}", started.elapsed());
    let state = b.state();
    assert_eq!(state.call.unwrap().people.len(), 1, "собеседник раздвоился");

    // И обратно: теперь разговор предлагает продолжить компьютер.
    a.until("разговор на телефоне", away).await;
    a.core.voice().resume(&a.base).await.unwrap();
    let back = |state: &View| talking(state) && !moved(state);
    tokio::join!(
        a.until("снова на компьютере", talking),
        phone.until("телефон отпустил", alone),
        b.until("собеседник вернулся", back)
    );
    a.core.voice().hang_up().await;
    b.until("собеседник вышел", waits).await;
    // Вернуться можно с любого своего устройства, пока там ждут.
    let invited = |state: &View| state.elsewhere.as_ref().is_some_and(|away| away.invite);
    tokio::join!(a.until("ждут", invited), phone.until("ждут и на телефоне", invited));
    phone.core.voice().resume(&phone.base).await.unwrap();
    tokio::join!(phone.until("вернулся", talking), b.until("вернулся", talking));
    phone.core.voice().hang_up().await;
    b.until("снова вышел", waits).await;
    b.core.voice().hang_up().await;
    a.until("на компьютере уже не ждут", |state| state.elsewhere.is_none()).await;
    phone.until("предлагать нечего", |state| state.elsewhere.is_none()).await;

    // В канале сервера человек тоже один.
    let server = a.core.create_server(&a.base, "Дом").await.unwrap();
    let state = a.until("сервер", |state| !state.servers.is_empty()).await;
    b.core.join_server(&b.base, &state.servers[0].invite).await.unwrap();
    let mut channels = state.servers[0].channels.iter().map(|view| &view.channel);
    let voice = channels.find(|channel| channel.kind == ChannelKind::Voice).unwrap().id.clone();
    phone.until("сервер на телефоне", |state| !state.servers.is_empty()).await;
    a.core.voice().join(&a.base, &server, &voice).await.unwrap();
    b.core.voice().join(&b.base, &server, &voice).await.unwrap();
    let pair = |state: &View| talking(state) && state.call.as_ref().unwrap().people.len() == 1;
    tokio::join!(a.until("двое", pair), b.until("двое", pair));
    let first = device(b.state());
    let state = phone.until("канал на компьютере", away).await;
    assert_eq!(state.elsewhere.unwrap().channel.as_deref(), Some(voice.as_str()));
    phone.core.voice().resume(&phone.base).await.unwrap();
    let moved =
        |state: &View| pair(state) && state.call.as_ref().unwrap().people[0].device != first;
    tokio::join!(
        phone.until("канал на телефоне", pair),
        a.until("компьютер вышел", alone),
        b.until("в канале телефон", moved)
    );
    let seated = |state: &View| state.servers[0].channels.iter().any(|c| c.people.len() == 2);
    b.until("в списке двое", seated).await;
    assert_eq!(a.id(), a_id);
    phone.core.voice().hang_up().await;
    b.core.voice().hang_up().await;
    phone.core.sign_out(&phone.base).await.unwrap();
    drop(phone);
    tokio::join!(a.close(), b.close());
}

/// Две базы работают одновременно, а разговор на всё приложение один.
#[tokio::test(flavor = "multi_thread")]
async fn two_bases_work_side_by_side() {
    need_server!();
    let (mut a, b) = tokio::join!(App::new("home"), App::new("friend"));
    let mut c = App::open(a.dir.join("colleague"), &a.login.replace("home", "colleague"));
    c.base = c.core.add_base(&second_code()).await.unwrap();
    c.core.sign_up(&c.base, &c.login, PASSWORD).await.unwrap();
    c.until("связь", |state| state.online).await;

    // Вторая база не мешает первой.
    let work = a.core.add_base(&second_code()).await.unwrap();
    assert_ne!(work, a.base);
    assert!(a.state().online && !a.look(&work).signed);
    let login = a.login.replace("home", "work");
    a.core.sign_up(&work, &login, PASSWORD).await.unwrap();
    a.until_in(&work, "вторая связь", |state| state.online).await;
    a.core.rename_base(&work, " Работа ").unwrap();
    assert_eq!(a.core.state().bases[1].title.as_deref(), Some("Работа"));
    let (home_id, work_id) = (a.id(), a.look(&work).me.id);
    assert_ne!(home_id, work_id);

    // Письма приходят в обе, и каждая база знает только своих.
    let (b_id, c_id) = (b.id(), c.id());
    b.core.add_contact(&b.base, &a.login).await.unwrap();
    c.core.add_contact(&c.base, &login).await.unwrap();
    // Соединение прямое, поэтому сначала здесь должны согласиться на разговор.
    a.core.open_chat(&a.base, &b_id).await.unwrap();
    a.core.open_chat(&work, &c_id).await.unwrap();
    b.core.send(&b.base, &format!("dm:{home_id}"), "из дома").await.unwrap();
    c.core.send(&c.base, &format!("dm:{work_id}"), "с работы").await.unwrap();
    let from = |id: &str| {
        let id = id.to_owned();
        move |state: &View| state.chats.len() == 1 && state.chats[0].person.id == id
    };
    a.until("друг", from(&b_id)).await;
    a.until_in(&work, "коллега", from(&c_id)).await;
    a.message(&format!("dm:{c_id}"), is("с работы")).await;
    a.core.send(&work, &format!("dm:{c_id}"), "принято").await.unwrap();
    c.message(&format!("dm:{work_id}"), is("принято")).await;

    // Звонит коллега, пока идёт разговор с другом: занято. Разговор при этом цел.
    b.core.voice().call(&b.base, &home_id).await.unwrap();
    let ring = a.until("звонок", |state| state.incoming.is_some()).await.incoming.unwrap();
    assert_eq!((ring.base.as_str(), ring.person.id.as_str()), (a.base.as_str(), b_id.as_str()));
    a.core.voice().accept().await.unwrap();
    tokio::join!(a.until("разговор", talking), b.until("разговор", talking));
    c.core.voice().call(&c.base, &work_id).await.unwrap();
    c.until("занято", |state| state.call.is_none()).await;
    assert!(talking(&a.state()) && a.state().incoming.is_none());

    // Выход из второй базы первую не задевает.
    a.core.sign_out(&work).await.unwrap();
    assert!(!a.look(&work).signed && a.state().signed);
    sleep(Duration::from_secs(1)).await;
    assert!(talking(&a.state()), "выход из одной базы оборвал разговор в другой");
    a.core.sign_in(&work, &login, PASSWORD, false).await.unwrap();
    a.until_in(&work, "снова связь", |state| state.online).await;

    // Звонок в другую базу заканчивает прежний разговор.
    a.core.voice().call(&work, &c_id).await.unwrap();
    b.until("друг ждёт", waits).await;
    b.core.voice().hang_up().await;
    c.until("звонок с работы", |state| state.incoming.is_some()).await;
    c.core.voice().accept().await.unwrap();
    tokio::join!(a.until("разговор", talking), c.until("разговор", talking));
    assert_eq!(a.state().call.unwrap().base, work);
    a.core.delete_account(&work).await.unwrap();
    c.until("коллега ждёт", waits).await;
    c.core.voice().hang_up().await;
    a.core.forget_base(&work).await.unwrap();
    assert_eq!(a.core.state().bases.len(), 1);
    assert!(a.state().online);

    c.core.delete_account(&c.base).await.unwrap();
    drop(c);
    b.core.view(None).unwrap();
    tokio::join!(a.close(), b.close());
}

/// Сервер не видит пароля, а аккаунт, где он его видел, переходит на новый вход.
#[tokio::test(flavor = "multi_thread")]
async fn the_server_never_gets_the_password() {
    need_server!();
    let app = App::new("pass").await;
    let enters = async |app: &App, password: &str, plain: bool| {
        app.core.sign_out(&app.base).await.unwrap();
        app.core.sign_in(&app.base, &app.login, password, plain).await
    };
    let raw = |login: &str| {
        let server = p2c_net::Connection::parse(&code().unwrap()).unwrap();
        (p2c_net::Client::new(server, None, Box::new(|_| {})).unwrap(), login.to_owned())
    };
    if !at_home() {
        // До домашней базы простому клиенту не дойти: дорогу прокладывает приложение.
        let (client, login) = raw(&app.login);
        assert!(client.sign_in(&login, PASSWORD).await.is_err(), "сервер знает сам пароль");
    }
    assert!(enters(&app, PASSWORD, true).await.is_err(), "пароль отправили как есть");
    app.core.sign_in(&app.base, &app.login, PASSWORD, false).await.unwrap();

    // Знакомые закрыты ключом из пароля и переживают его смену: их увидит и новое устройство.
    let friend = App::new("mate").await;
    app.core.add_contact(&app.base, &friend.login).await.unwrap();
    let other = "другой верный пароль";
    assert!(app.core.change_password(&app.base, "не тот пароль", other).await.is_err());
    app.core.change_password(&app.base, PASSWORD, other).await.unwrap();
    assert!(enters(&app, PASSWORD, false).await.is_err(), "прежний пароль ещё действует");
    app.core.sign_in(&app.base, &app.login, other, false).await.unwrap();
    app.until("связь", |state| state.online).await;
    let mut fresh = App::open(app.dir.join("fresh"), &app.login);
    fresh.base = fresh.core.add_base(&code().unwrap()).await.unwrap();
    fresh.core.sign_in(&fresh.base, &app.login, other, false).await.unwrap();
    let there = |state: &View| state.chats.iter().any(|chat| chat.person.id == friend.id());
    fresh.until("знакомый на новом устройстве", there).await;
    app.core.remove_contact(&app.base, &friend.id()).unwrap();
    fresh.until("убрали везде", |state| state.chats.is_empty()).await;
    fresh.core.sign_out(&fresh.base).await.unwrap();
    drop(fresh);
    friend.close().await;

    // Аккаунт, заведённый прежней версией: пароль у сервера как есть.
    let old = |app: &App| {
        let bases = app.core.state().bases;
        bases.iter().find(|base| base.id == app.base).unwrap().old_password
    };
    assert!(!old(&app));
    if at_home() {
        return app.close().await; // такая база старых входов не застала
    }
    let (client, login) = raw(&format!("old_{}", app.login));
    client.sign_up(&login, PASSWORD).await.unwrap();
    let mut before = App::open(app.dir.join("old"), &login);
    before.base = before.core.add_base(&code().unwrap()).await.unwrap();
    let enter = |plain| before.core.sign_in(&before.base, &login, PASSWORD, plain);
    assert!(enter(false).await.is_err());
    enter(true).await.unwrap();
    assert!(old(&before));
    before.core.change_password(&before.base, "", other).await.unwrap();
    assert!(!old(&before) && client.sign_in(&login, PASSWORD).await.is_err());
    enters(&before, other, false).await.unwrap();
    before.core.delete_account(&before.base).await.unwrap();
    drop(before);
    app.close().await;
}

/// У Алисы есть аккаунт в базе, у Боба нет ничего, кроме имени.
#[tokio::test(flavor = "multi_thread")]
async fn a_friend_without_an_account_learns_nothing_about_the_base() {
    need_server!();
    let node = relay::Relay::start().await;
    let open = |dir: PathBuf| {
        let (sender, events) = mpsc::unbounded_channel();
        let port = 20_000 + (uuid::Uuid::new_v4().as_u128() % 20_000) as u16;
        let near = Scope::Computer(port);
        let options = Options { nodes: vec![node.url()], near, ..Options::new(dir, Guard::File) };
        let core = Core::new(options, Box::new(move |event| drop(sender.send(event)))).unwrap();
        (core, events)
    };
    let dir =
        |name: &str| std::env::temp_dir().join(format!("p2call-{name}-{}", uuid::Uuid::new_v4()));
    let (alice_dir, bob_dir) = (dir("alice"), dir("bob"));
    let ((alice, events), (bob, mut heard)) = (open(alice_dir.clone()), open(bob_dir.clone()));
    let login = format!("alice_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let base = alice.add_base(&code().unwrap()).await.unwrap();
    alice.sign_up(&base, &login, PASSWORD).await.unwrap();
    let mut alice =
        App { core: alice, events, dir: alice_dir, login: login.clone(), base: base.clone() };
    alice.until("связь с сервером", |state| state.online).await;

    alice.core.start_open("Алиса").unwrap();
    bob.start_open("Боб").unwrap();
    let link = alice.core.make_link().unwrap().text;
    bob.use_link(&link).unwrap();
    let ask = |core: &Core| {
        let bases = core.state().bases;
        let open = bases.iter().find_map(|base| base.open.as_ref())?;
        open.meets.iter().find(|meet| meet.asks).map(|meet| meet.id.clone())
    };
    alice.until("вопрос", |_| ask(&alice.core).is_some()).await;
    alice.core.answer_meet(&ask(&alice.core).unwrap(), true).unwrap();
    alice.until("вопрос гостю", |_| ask(&bob).is_some()).await;
    bob.answer_meet(&ask(&bob).unwrap(), true).unwrap();
    let friends = alice.until_in(OPEN, "друг без аккаунта", |state| state.chats.len() == 1).await;
    // Раздел отдельный: в базе этого друга нет.
    assert!(alice.state().chats.is_empty());
    let bob_id = friends.chats[0].person.id.clone();
    alice.core.send(OPEN, &format!("dm:{bob_id}"), "привет").await.unwrap();
    let got = tokio::time::timeout(Duration::from_secs(40), async {
        while let Some(event) = heard.recv().await {
            if let Event::Message { message, .. } = event
                && is("привет")(&message.body)
            {
                return true;
            }
        }
        false
    });
    assert!(got.await.unwrap_or(false), "сообщение другу без аккаунта не пришло");

    // Боб знает только имя, а база по-прежнему работает.
    let seen = serde_json::to_string(&bob.state()).unwrap();
    let account = alice.id();
    for secret in [&base, &login, &account, &code().unwrap(), &key()] {
        assert!(!seen.contains(secret.as_str()) && !link.contains(secret.as_str()));
        assert!(!node.seen.lock().text.join("").contains(secret.as_str()));
    }
    assert!(seen.contains("Алиса") && alice.state().online);
    alice.core.sign_out(&base).await.unwrap();
    assert_eq!(alice.core.state().stage, Stage::Main, "без базы друзья остаются");
    alice.core.sign_in(&base, &login, PASSWORD, false).await.unwrap();
    alice.until("снова в базе", |state| state.online).await;
    drop(bob);
    let _ = std::fs::remove_dir_all(bob_dir);
    alice.events.close();
    alice.close().await;
}

/// Отправитель и получатель разминулись, а письма довёз сосед по серверу.
#[tokio::test(flavor = "multi_thread")]
async fn a_neighbour_carries_letters_for_those_who_missed_each_other() {
    need_server!();
    // Дома письма везут и незнакомые, а их расписка нарочно не торопится.
    let new = async |name| if at_home() { App::helper(name).await } else { App::new(name).await };
    let (a, mut b, mut c) = tokio::join!(new("ada"), new("bea"), new("cid"));
    let server = a.core.create_server(&a.base, "Почта").await.unwrap();
    let state = a.until("сервер", |state| !state.servers.is_empty()).await;
    let channels = &state.servers[0].channels;
    let text = channels.iter().find(|view| view.channel.kind == ChannelKind::Text).unwrap();
    let chat = format!("ch:{}", text.channel.id);
    for app in [&b, &c] {
        app.core.join_server(&app.base, &state.servers[0].invite).await.unwrap();
    }
    let here = |many| move |state: &View| state.servers.first().map(|s| s.here.len()) == Some(many);
    for app in [&a, &b, &c] {
        app.until("все на связи", here(3)).await;
        app.core.show_address(&app.base, &server, true).unwrap();
    }
    a.core.send(&a.base, &chat, "все тут?").await.unwrap();
    b.message(&chat, is("все тут?")).await;
    c.message(&chat, is("все тут?")).await;
    let (to_a, to_c) = (format!("dm:{}", a.id()), format!("dm:{}", c.id()));
    a.core.add_contact(&a.base, &c.login).await.unwrap();
    a.core.send(&a.base, &to_c, "и лично").await.unwrap();
    let a_id = a.id();
    c.until("просьба", |s| s.chats.iter().any(|chat| chat.person.id == a_id)).await;
    c.core.open_chat(&c.base, &a_id).await.unwrap();
    c.message(&to_a, is("и лично")).await;
    a.until_received(&to_c).await;

    c.core.sign_out(&c.base).await.unwrap();
    a.until("один ушёл", here(2)).await;
    a.core.send(&a.base, &chat, "для всех").await.unwrap();
    a.core.send(&a.base, &to_c, "для одного").await.unwrap();
    b.message(&chat, is("для всех")).await;
    // Письма лежат полминуты и уходят к соседу. Он их не видит.
    sleep(Duration::from_secs(35)).await;
    a.core.sign_out(&a.base).await.unwrap();
    b.until("ушёл и второй", here(1)).await;
    assert!(b.core.history(&b.base, &to_c, None).unwrap().messages.is_empty());

    c.core.sign_in(&c.base, &c.login, PASSWORD, false).await.unwrap();
    let back = Instant::now();
    c.until("оба письма", |_| {
        let has = |chat: &str, text| {
            let page = c.core.history(&c.base, chat, None).unwrap();
            page.messages.iter().filter(|message| is(text)(&message.body)).count() == 1
        };
        has(&chat, "для всех") && has(&to_a, "для одного")
    })
    .await;
    println!("попутчик довёз за {:?}", back.elapsed());
    // Расписка уходит следом за последним письмом, а если его привезли незнакомые — чуть погодя.
    sleep(Duration::from_secs(if at_home() { 8 } else { 2 })).await;
    c.core.sign_out(&c.base).await.unwrap();

    // Отправитель узнаёт, что письмо дошло, хотя получателя снова нет.
    a.core.sign_in(&a.base, &a.login, PASSWORD, false).await.unwrap();
    a.until("расписка", |_| a.waiting(&to_c) == 0).await;
    c.core.sign_in(&c.base, &c.login, PASSWORD, false).await.unwrap();
    c.until("снова на связи", |state| state.online).await;
    tokio::join!(a.close(), b.close(), c.close());
}

/// Четверо в одной базе. Двое переписываются, остальные не знакомы ни с кем: ни общих серверов, ни
/// друзей. Письмо и расписка всё равно доходят, хотя отправитель с получателем разминулись.
#[tokio::test(flavor = "multi_thread")]
async fn strangers_of_one_base_pass_a_letter_and_learn_nothing() {
    need_server!();
    // Медиасервера в этой базе нет, поэтому человека спрашивают, и только один раз.
    if !at_home() {
        let shy = App::new("shy").await;
        let asks = |app: &App| app.core.state().bases.iter().any(|base| base.asks_strangers);
        shy.until("вопрос о незнакомых", |_| asks(&shy)).await;
        shy.core.let_strangers(false).unwrap();
        assert!(!asks(&shy));
        shy.close().await;
    }

    let (a, mut b) = tokio::join!(App::helper("ann"), App::helper("ben"));
    let (c, d) = tokio::join!(App::helper("cat"), App::helper("dan"));
    let (to_a, to_b) = (format!("dm:{}", a.id()), format!("dm:{}", b.id()));
    let a_id = a.id();
    a.core.add_contact(&a.base, &b.login).await.unwrap();
    a.core.send(&a.base, &to_b, "знакомимся").await.unwrap();
    b.until("просьба", |s| s.chats.iter().any(|chat| chat.person.id == a_id)).await;
    b.core.open_chat(&b.base, &a_id).await.unwrap();
    b.message(&to_a, is("знакомимся")).await;
    a.until_received(&to_b).await;
    sleep(Duration::from_secs(2)).await;

    b.core.sign_out(&b.base).await.unwrap();
    a.core.send(&a.base, &to_b, "через незнакомых").await.unwrap();
    sleep(Duration::from_secs(15)).await;
    a.core.sign_out(&a.base).await.unwrap();
    b.core.sign_in(&b.base, &b.login, PASSWORD, false).await.unwrap();
    let back = Instant::now();
    b.until("письмо", |_| {
        let page = b.core.history(&b.base, &to_a, None).unwrap();
        page.messages.iter().any(|message| is("через незнакомых")(&message.body))
    })
    .await;
    println!("незнакомые довезли за {:?}", back.elapsed());
    // На письмо было столько же: занятые незнакомые отвечают не сразу.
    sleep(Duration::from_secs(15)).await;
    b.core.sign_out(&b.base).await.unwrap();
    a.core.sign_in(&a.base, &a.login, PASSWORD, false).await.unwrap();
    a.until("расписка", |_| a.waiting(&to_b) == 0).await;
    for stranger in [&c, &d] {
        assert!(stranger.state().chats.is_empty(), "помощник никого не узнал");
    }
    b.core.sign_in(&b.base, &b.login, PASSWORD, false).await.unwrap();
    b.until("снова на связи", |state| state.online).await;
    tokio::join!(a.close(), b.close(), c.close(), d.close());
}

/// Стрим в канале раздаёт медиасервер, в личном разговоре он идёт напрямую, а пропал сервер —
/// зрители досматривают напрямую. Сервер настоящий: `P2CALL_MEDIA=адрес:порт`, логин и пароль —
/// `p2call` и `test-password`; `P2CALL_MEDIA_STOP` — команда, которая его выключает.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_media_server_hosts_a_stream() {
    need_server!();
    let Ok(place) = std::env::var("P2CALL_MEDIA") else {
        eprintln!("пропущено: нет P2CALL_MEDIA");
        return;
    };
    let (a, b, c) = tokio::join!(App::new("ann"), App::new("ben"), App::new("cat"));
    let media = MediaServer::parse(&format!("turn:p2call:test-password@{place}"), "", "", false);
    a.core.set_media(&a.base, Some(media.unwrap())).await.unwrap();

    let server = a.core.create_server(&a.base, "Кино").await.unwrap();
    let state = a.until("сервер", |state| !state.servers.is_empty()).await;
    let mut channels = state.servers[0].channels.iter().map(|view| &view.channel);
    let voice = channels.find(|channel| channel.kind == ChannelKind::Voice).unwrap().id.clone();
    for app in [&b, &c] {
        app.core.join_server(&app.base, &state.servers[0].invite).await.unwrap();
    }
    let three = |state: &View| state.servers.first().is_some_and(|s| s.here.len() == 3);
    tokio::join!(a.until("все", three), b.until("все", three), c.until("все", three));
    for app in [&a, &b, &c] {
        app.core.show_address(&app.base, &server, true).unwrap();
        // Страница умеет распаковывать стримы сама.
        app.core.voice().light(true, 60, true);
        app.core.voice().join(&app.base, &server, &voice).await.unwrap();
    }
    let full = |state: &View| talking(state) && state.call.as_ref().unwrap().people.len() == 2;
    tokio::join!(a.until("трое", full), b.until("трое", full), c.until("трое", full));

    let file = a.dir.join("frames.yuv");
    std::fs::File::create(&file).unwrap().set_len(1280 * 720 * 3 / 2 * 30 * 60).unwrap();
    let device = format!("file:{}", file.display());
    let request = StreamRequest { device: Some(device), ..Default::default() };
    a.core.voice().stream(Some(request)).await.unwrap();
    for app in [&b, &c] {
        let live = |state: &View| {
            let people = state.call.iter().flat_map(|call| &call.people);
            people.into_iter().find(|person| person.live).map(|person| person.device.clone())
        };
        let state = app.until("стрим в канале", |state| live(state).is_some()).await;
        app.core.voice().watch(&live(&state).unwrap(), true).await.unwrap();
    }
    let hosted = |on: bool| {
        move |state: &View| {
            let Some(call) = &state.call else { return false };
            call.viewers == 2 && call.sending.as_ref().is_some_and(|sending| sending.hosted == on)
        }
    };
    a.until("раздаёт сервер", hosted(true)).await;
    let watches = async |app: &App| {
        let key = |state: &View| {
            let people = state.call.iter().flat_map(|call| &call.people);
            people.into_iter().find_map(|person| person.stream.clone())
        };
        let end = Instant::now() + Duration::from_secs(30);
        let mut packets = 0;
        while packets < 20 {
            assert!(Instant::now() < end, "{}: пришло пачек: {packets}", app.login);
            let Some(key) = key(&app.state()) else {
                sleep(Duration::from_millis(50)).await;
                continue;
            };
            let wait = app.core.voice().packets(&key, "зритель");
            let got = tokio::time::timeout(Duration::from_secs(2), wait).await;
            packets += usize::from(got.is_ok_and(|got| got.len() > 1));
        }
    };
    tokio::join!(watches(&b), watches(&c));

    // H265 показывают оба, и если видеокарта так сжимает, то стрим в нём и идёт.
    let format = async |app: &App| {
        let end = Instant::now() + Duration::from_secs(20);
        let viewer = uuid::Uuid::new_v4().to_string();
        loop {
            assert!(Instant::now() < end, "{}: нет полного кадра", app.login);
            let state = app.state();
            let mut people = state.call.iter().flat_map(|call| &call.people);
            let Some(key) = people.find_map(|person| person.stream.clone()) else {
                sleep(Duration::from_millis(50)).await;
                continue;
            };
            let wait = app.core.voice().packets(&key, &viewer);
            let got = tokio::time::timeout(Duration::from_secs(2), wait).await.unwrap_or_default();
            // Полный кадр начинается с параметров картинки: у H265 их три, и первые — эти.
            if got.len() > 40 && got[4] == 1 {
                return got[32..].windows(5).any(|part| part == [0, 0, 1, 0x40, 1]);
            }
            sleep(Duration::from_millis(50)).await;
        }
    };
    let cards = a.core.voice().video_cards().await.unwrap();
    let h265 = cards.iter().any(|card| card.h265);
    println!("H265 у видеокарты: {h265}");
    assert_eq!(tokio::join!(format(&b), format(&c)), (h265, h265));
    // Один из них с ним не справился: на H264 переходят оба.
    c.core.voice().light(true, 60, false);
    let end = Instant::now() + Duration::from_secs(20);
    while tokio::join!(format(&b), format(&c)) != (false, false) {
        assert!(Instant::now() < end, "стрим остался в H265");
    }
    a.until("раздаёт сервер", hosted(true)).await;

    // Одному канал мал: ему хватит маленькой версии, а сервер раздаёт обе.
    let height = async |app: &App, wanted: u32| {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let state = app.state();
            let people = state.call.iter().flat_map(|call| &call.people);
            if let Some(key) = people.into_iter().find_map(|person| person.stream.clone()) {
                let wait = app.core.voice().packets(&key, "зритель");
                let got = tokio::time::timeout(Duration::from_secs(2), wait).await;
                let size = got.ok().filter(|got| got.len() > 32);
                let size = size.map(|got| u32::from_le_bytes(got[12..16].try_into().unwrap()));
                if size == Some(wanted) {
                    return key;
                }
            }
            assert!(Instant::now() < end, "{}: нет картинки высотой {wanted}", app.login);
            sleep(Duration::from_millis(50)).await;
        }
    };
    b.core.voice().pretend_narrow(&height(&b, 720).await);
    let little = height(&b, 480).await;
    a.until("раздаёт сервер обоих", hosted(true)).await;
    height(&c, 720).await;
    // Не проходит и она: дальше напрямую.
    b.core.voice().pretend_narrow(&little);
    a.until("один напрямую", |state: &View| {
        let sending = state.call.as_ref().and_then(|call| call.sending.as_ref());
        state.call.as_ref().is_some_and(|call| call.viewers == 2) && sending.is_some()
    })
    .await;
    height(&b, 720).await;
    height(&c, 720).await;

    if let Ok(stop) = std::env::var("P2CALL_MEDIA_STOP") {
        let done = std::process::Command::new("sh").args(["-c", &stop]).status().unwrap();
        assert!(done.success(), "сервер не выключился");
        a.until("дальше напрямую", hosted(false)).await;
        tokio::join!(watches(&b), watches(&c));
    }
    for app in [a, b, c] {
        app.core.voice().hang_up().await;
        app.close().await;
    }
}
