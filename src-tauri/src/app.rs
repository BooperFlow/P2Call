//! Приложение вокруг ядра: события в окно, уведомления и значок.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result};
use p2c_core::{Core, Event, Guard, Options, State};
use parking_lot::Mutex;
use tauri::{AppHandle, Emitter};

use crate::notify::{self, Note};
use crate::overlay;
use crate::update::{self, Updates};
use crate::words::say;

/// Ключ уведомления о звонке: он бывает один.
const RING: &str = "ring";

pub struct App {
    pub core: Arc<Core>,
    pub updates: Updates,
    handle: Mutex<Option<AppHandle>>,
    visible: AtomicBool,
    /// Разговор, который попросили открыть, пока окна ещё не было.
    /// Ссылка друга, которой открыли приложение, пока страницы ещё не было.
    invite: Mutex<Option<String>>,
    /// Файлы, которые бросили на окно и о которых ещё не решили.
    pub dropped: Mutex<Vec<crate::share::Picked>>,
    requested: Mutex<Option<String>>,
    #[cfg(target_os = "android")]
    staying: Mutex<Option<bool>>,
    #[cfg(target_os = "ios")]
    awake: AtomicBool,
    #[cfg(any(windows, target_os = "macos"))]
    hidden: AtomicBool,
}

static APP: OnceLock<Arc<App>> = OnceLock::new();

/// Что человек выбрал в уведомлении.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Open,
    Accept,
    Decline,
}

/// Состояние для страницы, на языке человека.
pub fn told(state: State) -> State {
    State { problem: state.problem.as_deref().map(say), ..state }
}

impl App {
    pub fn get() -> Option<&'static Arc<Self>> {
        APP.get()
    }

    /// Поднимает всё, кроме окна. На Android это делает само приложение ещё до окна, поэтому
    /// второй вызов возвращает уже готовое.
    pub fn boot(dir: PathBuf) -> Result<Arc<Self>> {
        static BOOT: Mutex<()> = Mutex::new(());
        let _guard = BOOT.lock();
        if let Some(app) = APP.get() {
            return Ok(app.clone());
        }
        crate::start_logging();
        crate::words::start(&dir);
        let core = tauri::async_runtime::block_on(async {
            let emit = Box::new(|event| {
                if let Some(app) = App::get() {
                    app.on_event(event);
                }
            });
            #[allow(unused_mut)]
            let mut options = Options::new(dir, Guard::System);
            #[cfg(target_os = "android")]
            {
                options.disk = Arc::new(crate::share::Places);
            }
            Core::new(options, emit)
        })?;
        let app = Arc::new(Self {
            core,
            updates: Updates::default(),
            handle: Mutex::default(),
            visible: AtomicBool::new(false),
            requested: Mutex::default(),
            invite: Mutex::default(),
            dropped: Mutex::default(),
            #[cfg(target_os = "android")]
            staying: Mutex::default(),
            #[cfg(target_os = "ios")]
            awake: AtomicBool::new(false),
            #[cfg(any(windows, target_os = "macos"))]
            hidden: AtomicBool::new(false),
        });
        let _ = APP.set(app.clone());
        notify::start();
        update::watch();
        app.on_event(Event::State(Box::new(app.core.state())));
        app.guard_screen();
        Ok(app)
    }

    pub fn attach(&self, handle: AppHandle) {
        *self.handle.lock() = Some(handle);
    }

    pub fn handle(&self) -> Result<AppHandle> {
        self.handle.lock().clone().context("окна ещё нет")
    }

    pub fn emit(&self, event: &Event) {
        let Ok(handle) = self.handle() else { return };
        // Окно закрыто паролем: сообщения и имена до страницы не доходят.
        if self.core.is_covered() && !matches!(event, Event::State(_) | Event::Update(_)) {
            return;
        }
        let _ = match event {
            Event::Notice { error, text } => {
                handle.emit("event", &Event::Notice { error: *error, text: say(text) })
            }
            Event::State(state) if state.problem.is_some() => {
                handle.emit("event", &Event::State(Box::new(told((**state).clone()))))
            }
            _ => handle.emit("event", event),
        };
    }

    /// Язык сменили: страницы откроются заново, а меню и службы переименуются.
    pub fn new_language(&self, quiet: bool) {
        let Ok(handle) = self.handle() else { return };
        #[cfg(desktop)]
        if let Err(error) = crate::tray::rename(&handle) {
            tracing::warn!("меню значка: {error:#}");
        }
        #[cfg(target_os = "android")]
        spawn("новый язык", notify::rename());
        if !quiet {
            let _ = handle.emit("language", ());
        }
    }

    fn on_event(&self, event: Event) {
        self.emit(&event);
        match event {
            Event::State(state) => {
                self.on_state(&state);
                overlay::on_state(self, &state);
            }
            Event::Speaking(devices) => overlay::on_speaking(self, &devices),
            Event::Alert(alert) => {
                self.core.play(p2c_core::Cue::Message);
                if self.core.settings().notify {
                    let key = format!("{}/{}", alert.base, alert.chat);
                    let title = match alert.chat.is_empty() {
                        true => say(&alert.title),
                        false => alert.title,
                    };
                    let title = self.with_base(title, &alert.base);
                    // Слова собеседника не трогаем, даже если они похожи на наши.
                    let text = if alert.quote { alert.text } else { say(&alert.text) };
                    let (title, text) = match self.core.is_covered() {
                        true => ("P2Call".to_owned(), say("Новое сообщение")),
                        false => (title, text),
                    };
                    let note = Note { key, title, text, ring: false };
                    spawn("уведомление", async move { notify::show(note).await });
                }
            }
            Event::Ringing(Some(caller)) => {
                let text = say("Входящий звонок");
                let title = match self.core.is_covered() {
                    true => "P2Call".to_owned(),
                    false => self.with_base(caller.person.name, &caller.base),
                };
                let note = Note { key: RING.into(), title, text, ring: true };
                spawn("звонок", async move { notify::show(note).await });
                #[cfg(desktop)]
                if self.core.settings().ring_flash {
                    crate::tray::flash(true);
                }
            }
            Event::Ringing(None) => {
                spawn("звонок", notify::hide(RING.into()));
                #[cfg(desktop)]
                crate::tray::flash(false);
            }
            _ => {}
        }
    }

    /// Когда баз несколько, уведомление говорит, из какой оно.
    fn with_base(&self, title: String, base: &str) -> String {
        let bases = self.core.state().bases;
        match bases.iter().find(|known| known.id == base) {
            Some(known) if bases.len() > 1 => {
                let name = known.title.clone().unwrap_or_else(|| match known.open {
                    Some(_) => say("без аккаунта"),
                    None => known.id.clone(),
                });
                format!("{title} ({name})")
            }
            _ => title,
        }
    }

    fn on_state(&self, state: &State) {
        let mut all: Vec<(String, u32)> = Vec::new();
        for base in &state.bases {
            // Тем же именем разговор называют страница и уведомления.
            let name = |chat: String| format!("{}/{chat}", base.id);
            let chats = base.chats.iter();
            all.extend(chats.map(|c| (name(format!("dm:{}", c.person.id)), c.unread)));
            let channels = base.servers.iter().flat_map(|server| &server.channels);
            all.extend(channels.map(|c| (name(format!("ch:{}", c.channel.id)), c.unread)));
        }
        let _unread: u32 = all.iter().map(|(_, unread)| unread).sum();
        let read = all.into_iter().filter(|(_, unread)| *unread == 0).map(|(chat, _)| chat);
        spawn("уведомления", notify::keep(read.collect()));
        #[cfg(desktop)]
        crate::reserve::hold(state.call.is_some());
        #[cfg(desktop)]
        if let Ok(handle) = self.handle() {
            crate::tray::set_unread(&handle, _unread);
            let people = state.call.iter().flat_map(|call| &call.people);
            let live: Vec<_> = people
                .filter(|one| one.live && one.watching)
                .map(|one| one.device.as_str())
                .collect();
            crate::windows::close_ended(&handle, &live);
        }
        // На стриме экрана нашему окну не место: в нём собеседники, переписка и сам же стрим,
        // который повторялся бы внутри себя без конца.
        #[cfg(any(windows, target_os = "macos"))]
        if let Ok(handle) = self.handle() {
            use tauri::Manager;
            let live = state.call.as_ref().is_some_and(|call| call.stream && !call.only_sound);
            let hidden = live || self.core.settings().hide_screen;
            if self.hidden.swap(hidden, Relaxed) != hidden {
                for (_, window) in handle.webview_windows() {
                    if let Err(error) = window.set_content_protected(hidden) {
                        tracing::warn!("снимки окна: {error}");
                    }
                }
            }
        }
        #[cfg(target_os = "ios")]
        if self.awake.swap(state.call.is_some(), Relaxed) != state.call.is_some()
            && let Err(error) = crate::ios::stay_awake(self, state.call.is_some())
        {
            tracing::debug!("сон экрана: {error:#}");
        }
        #[cfg(target_os = "android")]
        {
            let main = state.stage == p2c_core::Stage::Main || state.covered;
            let stay = main && self.core.settings().background;
            // Состояние меняется часто, а служба — нет.
            if self.staying.lock().replace(stay) != Some(stay) {
                spawn("связь в фоне", notify::stay_connected(stay));
            }
        }
    }

    /// Нельзя ли сейчас снимать экран приложения.
    #[cfg(desktop)]
    pub fn is_screen_hidden(&self) -> bool {
        self.core.settings().hide_screen || self.core.state().call.is_some_and(|call| call.stream)
    }

    /// Применяет запрет снимков экрана из настроек.
    pub fn guard_screen(&self) {
        #[cfg(target_os = "android")]
        spawn("снимки экрана", notify::hide_screen(self.core.settings().hide_screen));
        #[cfg(any(windows, target_os = "macos"))]
        self.on_state(&self.core.state());
    }

    /// Рассказывает странице, какие стримы ушли в отдельные окна.
    #[cfg(desktop)]
    pub fn tell_popped(&self) {
        if let Ok(handle) = self.handle() {
            let _ = handle.emit("popped", crate::windows::popped(&handle));
        }
    }

    /// Окно на экране или нет: от этого зависит, считать ли сообщения прочитанными.
    pub fn seen(&self, visible: bool) {
        self.visible.store(visible, Relaxed);
        if !visible {
            let _ = self.core.view(None);
        }
        if let Ok(handle) = self.handle() {
            let _ = handle.emit("visible", visible);
        }
        overlay::refresh(self);
    }

    /// Окно открыто, пусть и без фокуса: на ПК рядом с ним работают в других программах.
    pub fn is_shown(&self) -> bool {
        #[cfg(mobile)]
        return self.is_visible();
        #[cfg(desktop)]
        {
            use tauri::Manager;
            let window = self.handle().ok().and_then(|h| h.get_webview_window("main"));
            window.is_some_and(|w| w.is_visible().unwrap_or(true))
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible.load(Relaxed)
    }

    /// Нажали на уведомление или кнопку в нём.
    pub fn chosen(&self, key: String, choice: Choice) {
        let core = self.core.clone();
        match choice {
            Choice::Accept => {
                spawn("ответ на звонок", async move { core.voice().accept().await })
            }
            Choice::Decline => spawn("отказ", async move { core.voice().decline().await }),
            Choice::Open if key != RING => {
                *self.requested.lock() = Some(key.clone());
                if let Ok(handle) = self.handle() {
                    let _ = handle.emit("open", key);
                }
            }
            Choice::Open => {}
        }
    }

    /// Приложение открыли ссылкой друга. Ссылку мог подсунуть кто угодно, поэтому страница только
    /// показывает её, а решает человек.
    #[cfg(target_os = "android")]
    pub fn invited(&self, link: String) {
        if link.len() > 4000 {
            return;
        }
        *self.invite.lock() = Some(link);
        if let Ok(handle) = self.handle() {
            let _ = handle.emit("invite", ());
        }
    }

    pub fn take_invite(&self) -> Option<String> {
        self.invite.lock().take()
    }

    pub fn take_requested(&self) -> Option<String> {
        self.requested.lock().take()
    }
}

fn spawn(what: &'static str, work: impl Future<Output = Result<()>> + Send + 'static) {
    tauri::async_runtime::spawn(async move {
        if let Err(error) = work.await {
            tracing::warn!("{what}: {error:#}");
        }
    });
}
