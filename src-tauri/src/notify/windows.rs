//! Уведомления центра уведомлений Windows.

use std::collections::HashMap;

use anyhow::Result;
use parking_lot::Mutex;
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{
    ToastActivatedEventArgs, ToastNotification, ToastNotificationManager,
};
use windows::core::{HSTRING, IInspectable, Interface, Ref};

use super::Note;
use crate::app::{App, Choice};
use crate::words::say;

/// Под этим именем установщик записывает ярлык; по нему Windows узнаёт приложение.
const APP: &str = "app.p2call";
const GROUP: &str = "messages";

/// Уведомление живёт, пока жив объект: иначе нажатие на него до нас не дойдёт.
static SHOWN: Mutex<Option<HashMap<String, ToastNotification>>> = Mutex::new(None);

pub fn start() {}

fn escape(text: &str) -> String {
    // Управляющие символы в XML запрещены, и из-за них Windows отвергла бы всё уведомление.
    text.chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn describe(note: &Note) -> String {
    let (head, tail) = match note.ring {
        true => (
            r#"<toast scenario="incomingCall">"#,
            format!(
                concat!(
                    r#"<actions><action content="{}" arguments="accept"/>"#,
                    r#"<action content="{}" arguments="decline"/></actions>"#,
                ),
                escape(&say("Ответить")),
                escape(&say("Отклонить")),
            ),
        ),
        false => ("<toast>", String::new()),
    };
    format!(
        concat!(
            r#"{}<visual><binding template="ToastGeneric"><text>{}</text><text>{}</text>"#,
            // Звучит само приложение: уведомления в Windows бывают выключены.
            r#"</binding></visual>{}<audio silent="true"/></toast>"#
        ),
        head,
        escape(&note.title),
        escape(&note.text),
        tail,
    )
}

/// Имя уведомления не длиннее 64 символов. Разговор назван в конце, а начало — адрес базы.
fn tag(key: &str) -> HSTRING {
    let extra = key.chars().count().saturating_sub(64);
    HSTRING::from(key.chars().skip(extra).collect::<String>())
}

pub async fn show(note: &Note) -> Result<()> {
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(describe(note)))?;
    let toast = ToastNotification::CreateToastNotification(&document)?;
    toast.SetTag(&tag(&note.key))?;
    toast.SetGroup(&HSTRING::from(GROUP))?;
    let key = note.key.clone();
    toast.Activated(&TypedEventHandler::new(move |_, args: Ref<IInspectable>| {
        let args = args.as_ref().and_then(|args| args.cast::<ToastActivatedEventArgs>().ok());
        let chosen = args.and_then(|args| args.Arguments().ok()).unwrap_or_default();
        let choice = match chosen.to_string().as_str() {
            "accept" => Choice::Accept,
            "decline" => Choice::Decline,
            _ => Choice::Open,
        };
        if let Some(app) = App::get() {
            if choice != Choice::Decline
                && let Ok(handle) = app.handle()
            {
                crate::tray::reveal(&handle);
            }
            app.chosen(key.clone(), choice);
        }
        Ok(())
    }))?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP))?.Show(&toast)?;
    SHOWN.lock().get_or_insert_default().insert(note.key.clone(), toast);
    Ok(())
}

pub async fn hide(key: &str) -> Result<()> {
    let known = SHOWN.lock().as_mut().and_then(|shown| shown.remove(key));
    if known.is_some() {
        ToastNotificationManager::History()?.RemoveGroupedTagWithId(
            &tag(key),
            &HSTRING::from(GROUP),
            &HSTRING::from(APP),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_text_keeps_the_markup_valid() {
        for ring in [false, true] {
            let note = Note {
                key: "dm:1".into(),
                title: "</text>".into(),
                text: "<audio src=\"x\"/> & \u{1}\nвторая строка".into(),
                ring,
            };
            let document = XmlDocument::new().unwrap();
            document.LoadXml(&HSTRING::from(describe(&note))).unwrap();
            let count = |name: &str| {
                document.GetElementsByTagName(&HSTRING::from(name)).unwrap().Length().unwrap()
            };
            assert_eq!((count("text"), count("audio")), (2, 1));
            assert_eq!(count("action"), if ring { 2 } else { 0 });
        }
    }
}
