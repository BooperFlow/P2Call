//! Два приложения разговаривают через настоящий Supabase.
//!
//! Нужен запущенный сервер (`supabase start`) и переменные `P2CALL_TEST_URL` и
//! `P2CALL_TEST_KEY`; без них проверка пропускается.
#![cfg(not(target_os = "android"))]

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
}

fn code() -> Option<String> {
    let (url, key) =
        (std::env::var("P2CALL_TEST_URL").ok()?, std::env::var("P2CALL_TEST_KEY").ok()?);
    Some(connection_code(&url, &key).expect("адрес или ключ проверочного сервера не подходят"))
}

impl App {
    fn open(dir: PathBuf, login: &str) -> Self {
        let (sender, events) = mpsc::unbounded_channel();
        let options = Options { dir: dir.clone(), guard: Guard::File };
        let core = Core::new(options, Box::new(move |event| drop(sender.send(event)))).unwrap();
        Self { core, events, dir, login: login.to_owned() }
    }

    async fn new(name: &str) -> Self {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let dir = std::env::temp_dir().join(format!("p2call-live-{id}"));
        let app = Self::open(dir, &format!("{name}_{}", &id[..8]));
        app.core.set_server(&code().unwrap()).await.unwrap();
        app.core.sign_up(&app.login, PASSWORD).await.unwrap();
        app.until("связь с сервером", |state| state.online).await;
        app
    }

    fn id(&self) -> String {
        self.core.state().me.id
    }

    async fn until(&self, what: &str, check: impl Fn(&State) -> bool) -> State {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let state = self.core.state();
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
                    Event::Message { chat: place, message }
                        if place == chat && check(&message.body) =>
                    {
                        return;
                    }
                    _ => {}
                }
            }
        };
        let got = tokio::time::timeout(Duration::from_secs(20), wait).await;
        assert!(got.is_ok(), "{}: сообщение в {chat} не пришло", self.login);
    }

    /// То же приложение того же человека на другом устройстве.
    async fn second(&self) -> Self {
        let phone = Self::open(self.dir.join("phone"), &self.login);
        phone.core.set_server(&code().unwrap()).await.unwrap();
        phone.core.sign_in(&phone.login, PASSWORD).await.unwrap();
        phone.until("второе устройство", |state| state.online).await;
        phone
    }

    async fn close(self) {
        self.core.delete_account().await.unwrap();
        drop(self.core);
        std::fs::remove_dir_all(self.dir).unwrap();
    }
}

fn is(text: &'static str) -> impl Fn(&Body) -> bool {
    move |body| matches!(body, Body::Text { text: known } if known == text)
}

fn talking(state: &State) -> bool {
    state.call.as_ref().is_some_and(|call| {
        call.phase == Phase::Connected
            && !call.people.is_empty()
            && call.people.iter().all(|p| p.linked)
    })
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

    assert!(a.core.add_contact("nobody_here").await.is_err());
    assert_eq!(a.core.add_contact(&b.login.to_uppercase()).await.unwrap(), b_id);
    a.core.send(&to_b, "привет").await.unwrap();
    b.message(&to_a, is("привет")).await;
    let state = b.until("непрочитанное", |s| s.chats.iter().any(|c| c.unread == 1)).await;
    assert_eq!(state.chats[0].person.username, a.login);
    b.core.view(Some(to_a.clone())).unwrap();
    assert_eq!(b.core.state().chats[0].unread, 0);
    b.core.send(&to_a, "и тебе").await.unwrap();
    a.message(&to_b, is("и тебе")).await;

    let (ours, theirs) = tokio::join!(a.core.safety(&b_id), b.core.safety(&a_id));
    let (ours, theirs) = (ours.unwrap(), theirs.unwrap());
    assert_eq!(ours.code, theirs.code);
    assert_eq!(ours.devices, 1);

    // Пока человека нет, письма ждут его на сервере.
    b.core.sign_out().await.unwrap();
    b.until("выход", |state| state.stage == Stage::Login).await;
    a.core.send(&to_b, "пока тебя не было").await.unwrap();
    assert!(b.core.sign_in(&b.login, "wrong password").await.is_err());
    b.core.sign_in(&b.login, PASSWORD).await.unwrap();
    b.message(&to_a, is("пока тебя не было")).await;
    let page = b.core.history(&to_a, None).unwrap();
    assert_eq!(page.messages.len(), 3, "{page:?}");

    // Второе устройство: проверенному собеседнику оно видно сразу.
    a.core.trust(&b_id, true).unwrap();
    let phone = b.second().await;
    // Знакомые уже там, хотя переписка осталась на первом.
    let known = |state: &State| state.chats.iter().any(|chat| chat.person.id == a_id);
    phone.until("знакомый на втором устройстве", known).await;
    assert!(phone.core.history(&to_a, None).unwrap().messages.is_empty());
    phone.core.remove_contact(&a_id).unwrap();
    b.until("знакомый убран", |state| !known(state)).await;
    b.core.open_chat(&a_id).await.unwrap();
    phone.until("знакомый вернулся", known).await;
    let safety = a.core.safety(&b_id).await.unwrap();
    assert_eq!((safety.devices, safety.trust), (2, Trust::Changed));
    assert_ne!(safety.code, ours.code);
    assert!(a.core.send(&to_b, "секрет").await.is_err(), "новому ключу поверили молча");
    a.core.trust(&b_id, false).unwrap();
    a.core.send(&to_b, "теперь можно").await.unwrap();
    b.message(&to_a, is("теперь можно")).await;
    assert_eq!(b.core.own_devices().await.unwrap().len(), 2);
    phone.core.sign_out().await.unwrap();

    // Заблокированного не слышно.
    b.core.set_blocked(&a_id, true).await.unwrap();
    assert!(a.core.send(&to_b, "ау").await.is_err());
    b.core.set_blocked(&a_id, false).await.unwrap();

    tokio::join!(a.close(), b.close());
}

#[tokio::test(flavor = "multi_thread")]
async fn private_call_with_a_stream() {
    need_server!();
    let (mut a, b, stranger) = tokio::join!(App::new("anna"), App::new("boris"), App::new("eve"));
    let (a_id, b_id) = (a.id(), b.id());
    a.core.add_contact(&b.login).await.unwrap();
    b.core.add_contact(&a.login).await.unwrap();

    // Незнакомый человек до нас не дозвонится.
    stranger.core.add_contact(&b.login).await.unwrap();
    stranger.core.voice().call(&b_id).await.unwrap();
    sleep(Duration::from_secs(3)).await;
    assert!(b.core.state().incoming.is_none(), "звонит незнакомец");
    stranger.core.voice().hang_up().await;

    a.core.voice().call(&b_id).await.unwrap();
    let state = a.until("вызов", |state| state.call.is_some()).await;
    assert_eq!(state.call.unwrap().phase, Phase::Calling);
    let ringing = b.until("звонок", |state| state.incoming.is_some()).await;
    assert_eq!(ringing.incoming.unwrap().id, a_id);
    let started = Instant::now();
    b.core.voice().accept().await.unwrap();
    tokio::join!(a.until("разговор", talking), b.until("разговор", talking));
    println!("соединились за {:?}", started.elapsed());

    b.core.voice().mute(true).await.unwrap();
    a.until("микрофон выключен", |s| {
        s.call.as_ref().is_some_and(|c| c.people[0].muted)
    })
    .await;

    // Вместо экрана — кадры из файла: настоящего экрана на сервере проверок нет.
    let file = a.dir.join("frames.yuv");
    let mut picture = vec![180u8; 1280 * 720];
    picture.resize(picture.len() * 3 / 2, 128);
    std::fs::write(&file, picture.repeat(60)).unwrap();
    let device = format!("file:{}", file.display());
    let request = StreamRequest { device, quality: Default::default(), sound: None };
    a.core.voice().stream(Some(request)).await.unwrap();
    let watching = |state: &State| {
        state.call.as_ref().is_some_and(|c| c.people.iter().any(|p| p.stream.is_some()))
    };
    let state = b.until("стрим", watching).await;
    let key = state.call.unwrap().people[0].stream.clone().unwrap();
    let end = Instant::now() + Duration::from_secs(15);
    while b.core.voice().frame(&key, 0, 4000).is_empty() {
        assert!(Instant::now() < end, "кадров стрима нет");
        sleep(Duration::from_millis(50)).await;
    }
    a.until("зритель", |s| s.call.as_ref().is_some_and(|c| c.viewers == 1)).await;
    a.core.voice().stream(None).await.unwrap();
    b.until("конец стрима", |s| {
        s.call.as_ref().is_some_and(|c| c.people[0].stream.is_none())
    })
    .await;

    a.core.voice().hang_up().await;
    b.until("конец разговора", |state| state.call.is_none()).await;
    let call = |body: &Body| matches!(body, Body::Call { mine: true, seconds: Some(_) });
    a.message(&format!("dm:{b_id}"), call).await;

    // Отказ слышен сразу.
    a.core.voice().call(&b_id).await.unwrap();
    b.until("второй звонок", |state| state.incoming.is_some()).await;
    b.core.voice().decline().await.unwrap();
    a.until("отказ", |state| state.call.is_none()).await;

    tokio::join!(a.close(), b.close(), stranger.close());
}

#[tokio::test(flavor = "multi_thread")]
async fn server_with_text_and_voice_channels() {
    need_server!();
    let (mut a, mut b, c) = tokio::join!(App::new("ann"), App::new("ben"), App::new("cat"));
    let server = a.core.create_server("Дом").await.unwrap();
    let state = a.until("сервер", |state| !state.servers.is_empty()).await;
    let invite = state.servers[0].invite.clone();
    assert!(b.core.join_server("nonsense").await.is_err());
    b.core.join_server(&invite).await.unwrap();
    c.core.join_server(&invite).await.unwrap();
    let three = |state: &State| state.servers.first().is_some_and(|s| s.here.len() == 3);
    let (state, ..) =
        tokio::join!(a.until("все на связи", three), b.until("все", three), c.until("все", three));

    let find = |kind| {
        let mut channels = state.servers[0].channels.iter().map(|view| &view.channel);
        channels.find(|channel| channel.kind == kind).unwrap().id.clone()
    };
    let (text, voice) = (find(ChannelKind::Text), find(ChannelKind::Voice));
    let chat = format!("ch:{text}");
    a.core.send(&chat, "всем привет").await.unwrap();
    b.message(&chat, is("всем привет")).await;
    b.core.send(&chat, "ага").await.unwrap();
    a.message(&chat, is("ага")).await;
    // У голосового канала чат тоже есть.
    let beside = format!("ch:{voice}");
    a.core.send(&beside, "рядом").await.unwrap();
    b.message(&beside, is("рядом")).await;

    // Трое в голосовом канале: каждый соединён с каждым.
    for app in [&a, &b, &c] {
        app.core.voice().join(&server, &voice).await.unwrap();
    }
    let full = |state: &State| talking(state) && state.call.as_ref().unwrap().people.len() == 2;
    tokio::join!(a.until("трое", full), b.until("трое", full), c.until("трое", full));
    let seen =
        |state: &State| state.servers[0].channels.iter().any(|channel| channel.people.len() == 3);
    a.until("трое в списке", seen).await;

    c.core.voice().hang_up().await;
    let pair = |state: &State| talking(state) && state.call.as_ref().unwrap().people.len() == 1;
    tokio::join!(a.until("двое", pair), b.until("двое", pair));

    // Выгнанный сразу теряет и сервер, и разговор.
    let b_id = b.id();
    a.core.kick(&server, &b_id).await.unwrap();
    b.until("исключение", |state| state.servers.is_empty() && state.call.is_none()).await;
    a.until("никого", |s| s.call.as_ref().is_some_and(|call| call.people.is_empty())).await;
    a.core.delete_server(&server).await.unwrap();
    c.until("сервер удалён", |state| state.servers.is_empty()).await;

    tokio::join!(a.close(), b.close(), c.close());
}

/// Разговор переходит на другое устройство и обратно, а собеседник остаётся на связи.
#[tokio::test(flavor = "multi_thread")]
async fn talk_continues_on_another_device() {
    need_server!();
    let (a, b) = tokio::join!(App::new("olga"), App::new("pavel"));
    let (a_id, b_id) = (a.id(), b.id());
    a.core.add_contact(&b.login).await.unwrap();
    b.core.add_contact(&a.login).await.unwrap();
    a.core.voice().call(&b_id).await.unwrap();
    b.until("звонок", |state| state.incoming.is_some()).await;
    b.core.voice().accept().await.unwrap();
    tokio::join!(a.until("разговор", talking), b.until("разговор", talking));

    // Телефон включили посреди разговора: он узнаёт о нём сам.
    let phone = a.second().await;
    let away = |state: &State| state.elsewhere.is_some();
    let state = phone.until("разговор на компьютере", away).await;
    assert_eq!(state.elsewhere.unwrap().user.as_deref(), Some(b_id.as_str()));
    let device = |state: State| state.call.unwrap().people[0].device.clone();
    let first = device(b.core.state());
    let alone = |state: &State| state.call.is_none();
    let moved = |state: &State| {
        let person = state.call.as_ref().and_then(|call| call.people.first());
        person.is_some_and(|one| one.linked && one.device != first)
    };
    let started = Instant::now();
    phone.core.voice().resume().await.unwrap();
    let (..) = tokio::join!(
        phone.until("разговор на телефоне", talking),
        a.until("компьютер отпустил", alone),
        b.until("собеседник пересел", moved)
    );
    println!("перенесли за {:?}", started.elapsed());
    let state = b.core.state();
    assert_eq!(state.call.unwrap().people.len(), 1, "собеседник раздвоился");

    // И обратно: теперь разговор предлагает продолжить компьютер.
    a.until("разговор на телефоне", away).await;
    a.core.voice().resume().await.unwrap();
    let back = |state: &State| talking(state) && !moved(state);
    tokio::join!(
        a.until("снова на компьютере", talking),
        phone.until("телефон отпустил", alone),
        b.until("собеседник вернулся", back)
    );
    a.core.voice().hang_up().await;
    b.until("конец", alone).await;
    phone.until("предлагать нечего", |state| state.elsewhere.is_none()).await;

    // В канале сервера человек тоже один.
    let server = a.core.create_server("Дом").await.unwrap();
    let state = a.until("сервер", |state| !state.servers.is_empty()).await;
    b.core.join_server(&state.servers[0].invite).await.unwrap();
    let mut channels = state.servers[0].channels.iter().map(|view| &view.channel);
    let voice = channels.find(|channel| channel.kind == ChannelKind::Voice).unwrap().id.clone();
    phone.until("сервер на телефоне", |state| !state.servers.is_empty()).await;
    a.core.voice().join(&server, &voice).await.unwrap();
    b.core.voice().join(&server, &voice).await.unwrap();
    let pair = |state: &State| talking(state) && state.call.as_ref().unwrap().people.len() == 1;
    tokio::join!(a.until("двое", pair), b.until("двое", pair));
    let first = device(b.core.state());
    let state = phone.until("канал на компьютере", away).await;
    assert_eq!(state.elsewhere.unwrap().channel.as_deref(), Some(voice.as_str()));
    phone.core.voice().resume().await.unwrap();
    let moved =
        |state: &State| pair(state) && state.call.as_ref().unwrap().people[0].device != first;
    tokio::join!(
        phone.until("канал на телефоне", pair),
        a.until("компьютер вышел", alone),
        b.until("в канале телефон", moved)
    );
    let seated = |state: &State| state.servers[0].channels.iter().any(|c| c.people.len() == 2);
    b.until("в списке двое", seated).await;
    assert_eq!(a.id(), a_id);
    phone.core.voice().hang_up().await;
    b.core.voice().hang_up().await;
    phone.core.sign_out().await.unwrap();
    drop(phone);
    tokio::join!(a.close(), b.close());
}
