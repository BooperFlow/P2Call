//! Уведомления рабочего стола по протоколу org.freedesktop.Notifications.

use std::collections::HashMap;

use anyhow::Result;
use futures_util::StreamExt;
use gtk::prelude::GtkWindowExt;
use parking_lot::Mutex;
use tauri::Manager;
use tokio::sync::OnceCell;
use zbus::zvariant::Value;
use zbus::{Connection, MatchRule, MessageStream, message::Type};

use super::Note;
use crate::app::{App, Choice};
use crate::words::say;

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

struct Desktop {
    bus: Connection,
    /// Понимает ли рабочий стол разметку: тогда угловые скобки в тексте надо прятать.
    markup: bool,
}

static DESKTOP: OnceCell<Desktop> = OnceCell::const_new();
static SHOWN: Mutex<Option<HashMap<String, u32>>> = Mutex::new(None);

pub fn start() {
    tauri::async_runtime::spawn(async {
        if let Err(error) = listen().await {
            tracing::warn!("нажатия на уведомления: {error:#}");
        }
    });
}

async fn desktop() -> Result<&'static Desktop> {
    DESKTOP
        .get_or_try_init(|| async {
            let bus = Connection::session().await?;
            let answer =
                bus.call_method(Some(NAME), PATH, Some(NAME), "GetCapabilities", &()).await?;
            let abilities: Vec<String> = answer.body().deserialize()?;
            Ok(Desktop { bus, markup: abilities.iter().any(|name| name == "body-markup") })
        })
        .await
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub async fn show(note: &Note) -> Result<()> {
    let desktop = desktop().await?;
    let known = SHOWN.lock().as_ref().and_then(|shown| shown.get(&note.key).copied());
    let text = if desktop.markup { escape(&note.text) } else { note.text.clone() };
    let (category, sound) = match note.ring {
        true => ("call.incoming", "phone-incoming-call"),
        false => ("im.received", "message-new-instant"),
    };
    let hints = HashMap::from([
        ("desktop-entry", Value::from("P2Call")),
        ("category", Value::from(category)),
        ("sound-name", Value::from(sound)),
        ("urgency", Value::from(if note.ring { 2u8 } else { 1u8 })),
        // Звучит само приложение: о вызове до самого ответа, о сообщении — как выбрал человек.
        ("suppress-sound", Value::from(true)),
    ]);
    let (open, accept, decline) = (say("Открыть"), say("Ответить"), say("Отклонить"));
    let actions: &[&str] = match note.ring {
        true => &["default", &open, "accept", &accept, "decline", &decline],
        false => &["default", &open],
    };
    // Звонок висит, пока на него не ответят; остальное убирает сам рабочий стол.
    let wait = if note.ring { 0i32 } else { -1 };
    let request =
        ("P2Call", known.unwrap_or(0), "P2Call", note.title.as_str(), text, actions, hints, wait);
    let answer = desktop.bus.call_method(Some(NAME), PATH, Some(NAME), "Notify", &request).await?;
    let id: u32 = answer.body().deserialize()?;
    SHOWN.lock().get_or_insert_default().insert(note.key.clone(), id);
    Ok(())
}

pub async fn hide(key: &str) -> Result<()> {
    let known = SHOWN.lock().as_mut().and_then(|shown| shown.remove(key));
    if let Some(id) = known {
        let bus = &desktop().await?.bus;
        // Человек мог закрыть его раньше нас — это не ошибка.
        let _ = bus.call_method(Some(NAME), PATH, Some(NAME), "CloseNotification", &(id,)).await;
    }
    Ok(())
}

async fn listen() -> Result<()> {
    let bus = &desktop().await?.bus;
    let rule = MatchRule::builder().msg_type(Type::Signal).interface(NAME)?.build();
    let mut signals = MessageStream::for_match_rule(rule, bus, None).await?;
    // Wayland отдаёт окну фокус только по жетону, который приходит перед самим нажатием.
    let mut token = None;
    while let Some(signal) = signals.next().await {
        let signal = signal?;
        let member = signal.header().member().map(|name| name.to_string());
        match member.as_deref() {
            Some("ActivationToken") => {
                let (_, fresh): (u32, String) = signal.body().deserialize()?;
                token = Some(fresh);
            }
            Some("ActionInvoked") => {
                let (id, action): (u32, String) = signal.body().deserialize()?;
                let Some(key) = key_of(id) else { continue };
                let Some(app) = App::get() else { return Ok(()) };
                let choice = match action.as_str() {
                    "accept" => Choice::Accept,
                    "decline" => Choice::Decline,
                    _ => Choice::Open,
                };
                if choice != Choice::Decline {
                    focus(app, token.take());
                }
                app.chosen(key, choice);
            }
            _ => {}
        }
    }
    Ok(())
}

fn key_of(id: u32) -> Option<String> {
    let shown = SHOWN.lock();
    shown.as_ref()?.iter().find(|(_, known)| **known == id).map(|(key, _)| key.clone())
}

fn focus(app: &App, token: Option<String>) {
    let Ok(handle) = app.handle() else { return };
    let Some(window) = handle.get_webview_window(crate::windows::MAIN) else { return };
    let _ = handle.run_on_main_thread(move || {
        let _ = window.show();
        let _ = window.unminimize();
        if let (Some(token), Ok(window)) = (token, window.gtk_window()) {
            window.set_startup_id(&token);
        }
        let _ = window.set_focus();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_in_messages_stays_text() {
        assert_eq!(escape("<b>1 & 2</b>"), "&lt;b&gt;1 &amp; 2&lt;/b&gt;");
    }
}
