//! Жизнь без аккаунта: через свои узлы, поднятые здесь же, и через локальную сеть.
//!
//! К чужим узлам эти проверки не обращаются.
#![cfg(not(target_os = "android"))]

mod relay;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use p2c_core::*;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep};

use relay::Relay;

struct App {
    core: Arc<Core>,
    events: mpsc::UnboundedReceiver<Event>,
    dir: PathBuf,
    name: String,
    options: (Vec<String>, u16),
}

fn port() -> u16 {
    20_000 + (uuid::Uuid::new_v4().as_u128() % 20_000) as u16
}

fn folder() -> PathBuf {
    std::env::temp_dir().join(format!("p2call-open-{}", uuid::Uuid::new_v4().simple()))
}

impl App {
    fn open(dir: PathBuf, name: &str, nodes: &[&Relay], port: u16) -> Self {
        let nodes: Vec<String> = nodes.iter().map(|relay| relay.url()).collect();
        Self::with(dir, name, (nodes, port))
    }

    fn with(dir: PathBuf, name: &str, options: (Vec<String>, u16)) -> Self {
        let (sender, events) = mpsc::unbounded_channel();
        let (nodes, port) = options.clone();
        let near = Scope::Computer(port);
        let settings = Options { nodes, near, ..Options::new(dir.clone(), Guard::File) };
        let core = Core::new(settings, Box::new(move |event| drop(sender.send(event)))).unwrap();
        Self { core, events, dir, name: name.to_owned(), options }
    }

    /// Человек без аккаунта, у которого никого нет в локальной сети.
    async fn new(name: &str, nodes: &[&Relay]) -> Self {
        Self::beside(name, nodes, port()).await
    }

    async fn beside(name: &str, nodes: &[&Relay], port: u16) -> Self {
        let app = Self::open(folder(), name, nodes, port);
        assert_eq!(app.core.state().stage, Stage::Connect);
        app.core.start_open(name).unwrap();
        app.until("связь", |view| view.online && ready(view) >= nodes.len().min(1)).await;
        app
    }

    fn view(&self) -> BaseView {
        self.core.state().bases.into_iter().find(|base| base.id == OPEN).unwrap_or_default()
    }

    async fn until(&self, what: &str, check: impl Fn(&BaseView) -> bool) -> BaseView {
        self.until_state(what, |_, view| check(view)).await
    }

    async fn until_state(&self, what: &str, check: impl Fn(&State, &BaseView) -> bool) -> BaseView {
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

    fn id(&self) -> String {
        self.view().me.id
    }

    async fn ask(&self) -> MeetView {
        let view = self.until("вопрос о знакомстве", |view| asks(view).is_some()).await;
        asks(&view).unwrap()
    }

    async fn friend(&self, name: &str) -> String {
        let view =
            self.until("друг", |view| view.chats.iter().any(|chat| chat.person.name == name)).await;
        view.chats.iter().find(|chat| chat.person.name == name).unwrap().person.id.clone()
    }

    async fn say(&self, to: &str, text: &str) {
        self.core.send(OPEN, &format!("dm:{to}"), text).await.unwrap();
    }

    async fn hears(&mut self, from: &str, text: &str) {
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

    fn waiting(&self, to: &str) -> usize {
        self.core.history(OPEN, &format!("dm:{to}"), None).unwrap().waiting.len()
    }

    /// Закрывает приложение; данные остаются.
    async fn quit(self) -> (PathBuf, String, (Vec<String>, u16)) {
        let Self { core, dir, name, options, .. } = self;
        drop(core);
        // Задачи держат приложение ещё мгновение.
        sleep(Duration::from_millis(500)).await;
        (dir, name, options)
    }

    fn close(self) {
        drop(self.core);
        let _ = std::fs::remove_dir_all(self.dir);
    }
}

fn ready(view: &BaseView) -> usize {
    view.open.as_ref().map_or(0, |open| open.nodes.iter().filter(|node| node.ready).count())
}

fn asks(view: &BaseView) -> Option<MeetView> {
    view.open.as_ref()?.meets.iter().find(|meet| meet.asks).cloned()
}

fn paused(view: &BaseView) -> bool {
    view.open.as_ref().is_some_and(|open| open.paused)
}

fn talking(state: &State) -> bool {
    state.call.as_ref().is_some_and(|call| {
        call.phase == Phase::Connected
            && !call.people.is_empty()
            && call.people.iter().all(|p| p.linked)
    })
}

/// Знакомит двоих по ссылке: `host` создаёт её и подтверждает. Возвращает их номера.
async fn befriend(host: &App, guest: &App) -> (String, String) {
    let link = host.core.make_link().unwrap();
    guest.core.use_link(&link.text).unwrap();
    let ask = host.ask().await;
    assert_eq!(ask.name.as_deref(), Some(guest.name.as_str()));
    assert!(
        host.view().chats.is_empty()
            || host.view().chats.iter().all(|c| c.person.name != guest.name)
    );
    host.core.answer_meet(&ask.id, true).unwrap();
    (guest.friend(&host.name).await, host.friend(&guest.name).await)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_without_an_account() {
    let (one, mut two) = (Relay::start().await, Relay::start().await);
    // Нечестный узел повторяет всё по три раза.
    one.repeats.store(true, Ordering::Relaxed);
    let mut anna = App::new("Анна Секретная", &[&one, &two]).await;
    let mut boris = App::new("Борис Тайный", &[&one, &two]).await;
    let mut late = App::new("Опоздавший", &[&one, &two]).await;

    // Ссылка одноразовая, и без согласия хозяина по ней не добавляют.
    let link = anna.core.make_link().unwrap();
    assert!(anna.core.use_link(&link.text).is_err(), "своя ссылка");
    boris.core.use_link(&link.text).unwrap();
    let ask = anna.ask().await;
    assert_eq!(ask.name.as_deref(), Some("Борис Тайный"));
    assert!(anna.view().open.unwrap().link.is_none(), "использованную ссылку больше не показывают");
    late.core.use_link(&link.text).unwrap();
    sleep(Duration::from_secs(3)).await;
    assert!(boris.view().chats.is_empty() && anna.view().chats.is_empty());
    anna.core.answer_meet(&ask.id, true).unwrap();
    let boris_id = anna.friend("Борис Тайный").await;
    let anna_id = boris.friend("Анна Секретная").await;
    assert_eq!((anna.id(), boris.id()), (anna_id.clone(), boris_id.clone()));
    assert!(late.view().chats.is_empty() && anna.view().chats.len() == 1);

    // Код безопасности одинаковый, и он же был виден при знакомстве.
    let ours = anna.core.safety(OPEN, &boris_id).await.unwrap().code;
    assert_eq!(ours, boris.core.safety(OPEN, &anna_id).await.unwrap().code);
    assert_eq!(Some(ours), ask.code);

    anna.say(&boris_id, "привет без сервера").await;
    boris.hears(&anna_id, "привет без сервера").await;
    boris.say(&anna_id, "и тебе").await;
    anna.hears(&boris_id, "и тебе").await;

    // Один узел пропал — остальное работает, в том числе звонок.
    two.stop().await;
    anna.until("узел отвалился", |view| ready(view) == 1).await;
    anna.core.voice().call(OPEN, &boris_id).await.unwrap();
    boris
        .until_state("вызов", |state, _| {
            state.incoming.as_ref().is_some_and(|c| c.base == OPEN && c.person.id == anna_id)
        })
        .await;
    boris.core.voice().accept().await.unwrap();
    anna.until_state("разговор", |state, _| talking(state)).await;
    boris.until_state("разговор", |state, _| talking(state)).await;
    anna.core.voice().hang_up().await;
    boris.until_state("конец разговора", |state, _| state.call.is_none()).await;
    two.wake().await;
    anna.until("узел вернулся", |view| ready(view) == 2).await;

    // Повтор вчерашних сигналов ничего не меняет.
    let events = one.seen.lock().events.clone();
    events.iter().for_each(|event| one.replay(event));
    sleep(Duration::from_secs(2)).await;
    assert!(boris.core.state().incoming.is_none() && boris.core.state().call.is_none());

    // Имя сменилось — друг узнал.
    anna.core.set_name(OPEN, "Аня").await.unwrap();
    assert_eq!(boris.friend("Аня").await, anna_id);

    // Узлы не видели ни имён, ни постоянных ключей и номеров, ни слов.
    for relay in [&one, &two] {
        let seen = relay.seen.lock();
        let all = seen.text.join("\n");
        assert!(seen.events.len() > 5, "узел без дела");
        for secret in ["Анна", "Аня", "Борис", "привет", &anna_id, &boris_id] {
            assert!(!all.contains(secret), "узел видел «{secret}»");
        }
        let authors: std::collections::HashSet<&str> =
            seen.events.iter().map(|event| event["pubkey"].as_str().unwrap()).collect();
        let unique: std::collections::HashSet<&str> =
            seen.events.iter().map(|event| event["id"].as_str().unwrap()).collect();
        assert_eq!(authors.len(), unique.len(), "по подписи события можно связать");
    }

    // Удалили — больше не дозвониться.
    boris.core.remove_contact(OPEN, &anna_id).unwrap();
    anna.core.voice().call(OPEN, &boris_id).await.unwrap();
    sleep(Duration::from_secs(5)).await;
    assert!(boris.core.state().incoming.is_none());
    anna.core.voice().hang_up().await;
    late.events.close();
    [anna, boris, late].into_iter().for_each(App::close);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refused_and_withdrawn_links() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let boris = App::new("Борис", &[&relay]).await;

    let link = anna.core.make_link().unwrap();
    boris.core.use_link(&link.text).unwrap();
    let ask = anna.ask().await;
    anna.core.answer_meet(&ask.id, false).unwrap();
    boris.until("отказ", |view| view.open.as_ref().unwrap().meets.is_empty()).await;

    // Новая ссылка отменяет прежнюю.
    let old = anna.core.make_link().unwrap();
    let new = anna.core.make_link().unwrap();
    assert_ne!(old.text, new.text);
    boris.core.use_link(&old.text).unwrap();
    sleep(Duration::from_secs(4)).await;
    assert!(asks(&anna.view()).is_none());
    assert!(anna.view().open.unwrap().link.is_some(), "чужая попытка не тратит новую ссылку");
    assert!(boris.view().chats.is_empty() && anna.view().chats.is_empty());
    [anna, boris].into_iter().for_each(App::close);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn letters_wait_and_a_backup_brings_friends_back() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let boris = App::new("Борис", &[&relay]).await;
    let (anna_id, boris_id) = befriend(&anna, &boris).await;

    // Бориса нет в сети: письмо ждёт у Анны, даже если она перезапустит приложение.
    let (dir, name, options) = boris.quit().await;
    anna.say(&boris_id, "дождись").await;
    sleep(Duration::from_secs(1)).await;
    assert_eq!(anna.waiting(&boris_id), 1);
    let (anna_dir, anna_name, anna_options) = anna.quit().await;
    let anna = App::with(anna_dir, &anna_name, anna_options);
    assert_eq!(anna.waiting(&boris_id), 1);
    let mut boris = App::with(dir, &name, options);
    boris.hears(&anna_id, "дождись").await;
    anna.until("получено", |_| anna.waiting(&boris_id) == 0).await;

    // Копия: без пароля не открывается, с паролем возвращает ключ и друзей.
    assert!(anna.view().open.unwrap().unsaved);
    assert!(anna.core.make_backup("мало").await.is_err());
    let file = anna.core.make_backup("надёжный пароль").await.unwrap();
    anna.core.backup_saved().unwrap();
    assert!(!anna.view().open.unwrap().unsaved);
    let phone = App::open(folder(), "Анна", &[&relay], port());
    assert!(phone.core.restore_backup(file.clone(), "другой пароль").await.is_err());
    assert_eq!(phone.core.state().stage, Stage::Connect, "неудача ничего не меняет");
    assert_eq!(phone.core.restore_backup(file.clone(), "надёжный пароль").await.unwrap(), 1);
    assert_eq!(phone.id(), anna_id);
    assert_eq!(phone.friend("Борис").await, boris_id);

    // Один ключ на двух устройствах не работает: остаётся то, где его включили последним.
    anna.until("прежнее устройство остановлено", paused).await;
    assert!(anna.core.send(OPEN, &format!("dm:{boris_id}"), "нет").await.is_err());
    phone.until("новое работает", |view| view.online && !paused(view)).await;
    phone.say(&boris_id, "я с нового").await;
    boris.hears(&anna_id, "я с нового").await;
    anna.core.take_key().unwrap();
    phone.until("теперь остановлено новое", paused).await;
    assert!(!paused(&anna.view()));
    anna.say(&boris_id, "я снова здесь").await;
    boris.hears(&anna_id, "я снова здесь").await;

    // Чужую копию поверх своего ключа не поставить.
    assert!(boris.core.restore_backup(file, "надёжный пароль").await.is_err());
    [anna, boris, phone].into_iter().for_each(App::close);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn neighbours_without_the_internet() {
    let port = port();
    let mut anna = App::beside("Анна", &[], port).await;
    let boris = App::beside("Борис", &[], port).await;
    let look = |app: &App| app.core.look_near(true).unwrap();

    // Пока экран «Рядом» закрыт, человека не видно.
    look(&anna);
    sleep(Duration::from_secs(3)).await;
    look(&anna);
    assert_eq!(anna.view().open.unwrap().near.unwrap(), []);
    look(&boris);
    let near = |view: &BaseView| view.open.as_ref().unwrap().near.clone().unwrap_or_default();
    let view = anna.until("сосед", |view| near(view).len() == 1).await;
    assert_eq!(near(&view)[0].name, "Борис");
    anna.core.meet_near(&near(&view)[0].id).unwrap();

    // Спрашивают обоих, и код у них один и тот же.
    let (ours, theirs) = (anna.ask().await, boris.ask().await);
    assert_eq!(ours.code, theirs.code);
    assert_eq!((ours.name.as_deref(), theirs.name.as_deref()), (Some("Борис"), Some("Анна")));
    anna.core.answer_meet(&ours.id, true).unwrap();
    sleep(Duration::from_millis(1500)).await;
    assert!(anna.view().chats.is_empty(), "второй ещё не согласился");
    boris.core.answer_meet(&theirs.id, true).unwrap();
    let (boris_id, anna_id) = (anna.friend("Борис").await, boris.friend("Анна").await);

    // Экран закрыли — соседи нас больше не видят, а друг находит.
    anna.core.look_near(false).unwrap();
    boris.core.look_near(false).unwrap();
    boris.say(&anna_id, "без интернета").await;
    anna.hears(&boris_id, "без интернета").await;
    anna.core.voice().call(OPEN, &boris_id).await.unwrap();
    boris.until_state("вызов", |state, _| state.incoming.is_some()).await;
    boris.core.voice().accept().await.unwrap();
    anna.until_state("разговор", |state, _| talking(state)).await;
    anna.core.voice().hang_up().await;
    [anna, boris].into_iter().for_each(App::close);
}
