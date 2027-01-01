//! Приложение человека без аккаунта. К чужим узлам эти проверки не обращаются.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use p2c_core::*;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep};

use crate::relay::Relay;

pub struct App {
    pub core: Arc<Core>,
    pub events: mpsc::UnboundedReceiver<Event>,
    pub dir: PathBuf,
    pub name: String,
    pub options: (Vec<String>, u16),
}

pub fn port() -> u16 {
    20_000 + (uuid::Uuid::new_v4().as_u128() % 20_000) as u16
}

pub fn folder() -> PathBuf {
    std::env::temp_dir().join(format!("p2call-open-{}", uuid::Uuid::new_v4().simple()))
}

impl App {
    pub fn open(dir: PathBuf, name: &str, nodes: &[&Relay], port: u16) -> Self {
        let nodes: Vec<String> = nodes.iter().map(|relay| relay.url()).collect();
        Self::with(dir, name, (nodes, port))
    }

    pub fn with(dir: PathBuf, name: &str, options: (Vec<String>, u16)) -> Self {
        let (sender, events) = mpsc::unbounded_channel();
        let (nodes, port) = options.clone();
        let near = Scope::Computer(port);
        let lend_after = Duration::from_secs(1);
        let settings =
            Options { nodes, near, lend_after, ..Options::new(dir.clone(), Guard::File) };
        let core = Core::new(settings, Box::new(move |event| drop(sender.send(event)))).unwrap();
        // Проверки звонят по-настоящему, но пищать в чужие колонки им ни к чему.
        let cues = Cues { volume: 0.0, ..Default::default() };
        core.set_settings(Settings { cues, ..core.settings() }).unwrap();
        Self { core, events, dir, name: name.to_owned(), options }
    }

    /// Человек без аккаунта, у которого никого нет в локальной сети.
    pub async fn new(name: &str, nodes: &[&Relay]) -> Self {
        Self::beside(name, nodes, port()).await
    }

    pub async fn beside(name: &str, nodes: &[&Relay], port: u16) -> Self {
        let app = Self::open(folder(), name, nodes, port);
        assert_eq!(app.core.state().stage, Stage::Connect);
        app.core.start_open(name).unwrap();
        app.until("связь", |view| view.online && ready(view) >= nodes.len().min(1)).await;
        app
    }

    pub fn view(&self) -> BaseView {
        self.core.state().bases.into_iter().find(|base| base.id == OPEN).unwrap_or_default()
    }

    pub async fn until(&self, what: &str, check: impl Fn(&BaseView) -> bool) -> BaseView {
        self.until_state(what, |_, view| check(view)).await
    }

    pub async fn until_state(
        &self,
        what: &str,
        check: impl Fn(&State, &BaseView) -> bool,
    ) -> BaseView {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let (state, view) = (self.core.state(), self.view());
            if check(&state, &view) {
                return view;
            }
            assert!(Instant::now() < end, "{}: не дождались: {what}\n{state:#?}", self.name);
            sleep(Duration::from_millis(50)).await;
        }
    }

    pub fn id(&self) -> String {
        self.view().me.id
    }

    pub async fn ask(&self) -> MeetView {
        let view = self.until("вопрос о знакомстве", |view| asks(view).is_some()).await;
        asks(&view).unwrap()
    }

    pub async fn friend(&self, name: &str) -> String {
        let view =
            self.until("друг", |view| view.chats.iter().any(|chat| chat.person.name == name)).await;
        view.chats.iter().find(|chat| chat.person.name == name).unwrap().person.id.clone()
    }

    pub async fn say(&self, to: &str, text: &str) {
        self.core.send(OPEN, &format!("dm:{to}"), text).await.unwrap();
    }

    pub async fn hears(&mut self, from: &str, text: &str) {
        let chat = format!("dm:{from}");
        let wait = async {
            loop {
                if let Event::Message { base, chat: place, message, .. } =
                    self.events.recv().await.unwrap()
                    && base == OPEN
                    && place == chat
                    && matches!(&message.body, Body::Text { text: known } if known == text)
                {
                    return;
                }
            }
        };
        let got = tokio::time::timeout(Duration::from_secs(45), wait).await;
        assert!(got.is_ok(), "{}: сообщение «{text}» не пришло", self.name);
    }

    pub fn waiting(&self, to: &str) -> usize {
        self.core.history(OPEN, &format!("dm:{to}"), None).unwrap().waiting.len()
    }

    /// Закрывает приложение; данные остаются.
    pub async fn quit(self) -> (PathBuf, String, (Vec<String>, u16)) {
        let Self { core, dir, name, options, .. } = self;
        let left = Arc::downgrade(&core);
        drop(core);
        // Начатое приглашение держит приложение ещё мгновение, и всё это время оно на связи.
        let start = Instant::now();
        while left.strong_count() > 0 {
            assert!(start.elapsed() < Duration::from_secs(30), "{name}: приложение не закрылось");
            sleep(Duration::from_millis(20)).await;
        }
        println!("{name}: закрылось за {:?}", start.elapsed());
        sleep(Duration::from_millis(500)).await;
        (dir, name, options)
    }

    pub fn close(self) {
        drop(self.core);
        let _ = std::fs::remove_dir_all(self.dir);
    }
}

pub fn ready(view: &BaseView) -> usize {
    view.open.as_ref().map_or(0, |open| open.nodes.iter().filter(|node| node.ready).count())
}

pub fn asks(view: &BaseView) -> Option<MeetView> {
    view.open.as_ref()?.meets.iter().find(|meet| meet.asks).cloned()
}

pub fn paused(view: &BaseView) -> bool {
    view.open.as_ref().is_some_and(|open| open.paused)
}

pub fn talking(state: &State) -> bool {
    state.call.as_ref().is_some_and(|call| {
        call.phase == Phase::Connected
            && !call.people.is_empty()
            && call.people.iter().all(|p| p.linked)
    })
}

/// Один вышел, второй остался ждать. Здесь ждать уже незачем: выходит и он.
pub async fn left_alone(app: &App) {
    app.until_state("собеседник вышел", |state, _| waits(state)).await;
    app.core.voice().hang_up().await;
    assert!(app.core.state().call.is_none());
}

/// Собеседник вышел, и мы ждём его в разговоре.
pub fn waits(state: &State) -> bool {
    let call = state.call.as_ref();
    call.is_some_and(|call| call.phase == Phase::Waiting && call.people.is_empty())
}

/// Знакомит двоих по ссылке: `host` создаёт её и подтверждает. Возвращает их номера.
pub async fn befriend(host: &App, guest: &App) -> (String, String) {
    let link = host.core.make_link().unwrap();
    guest.core.use_link(&link.text).unwrap();
    let ask = host.ask().await;
    assert_eq!(ask.name.as_deref(), Some(guest.name.as_str()));
    assert!(
        host.view().chats.is_empty()
            || host.view().chats.iter().all(|c| c.person.name != guest.name)
    );
    host.core.answer_meet(&ask.id, true).unwrap();
    guest.core.answer_meet(&guest.ask().await.id, true).unwrap();
    (guest.friend(&host.name).await, host.friend(&guest.name).await)
}
