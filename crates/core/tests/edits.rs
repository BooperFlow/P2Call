//! Правка и удаление сообщений между двумя настоящими приложениями, через свой узел.
#![cfg(not(target_os = "android"))]

mod home;
mod relay;

use std::time::Duration;

use p2c_core::*;
use tokio::time::sleep;
use uuid::Uuid;

use home::{App, befriend};
use relay::Relay;

/// Что видно в переписке: номер, текст и исправлено ли.
fn seen(app: &App, friend: &str) -> Vec<(Uuid, String, bool)> {
    let page = app.core.history(OPEN, &format!("dm:{friend}"), None).unwrap();
    let texts = page.messages.into_iter().map(|message| match message.body {
        Body::Text { text } => (message.id, text, message.edited.is_some()),
        odd => panic!("{odd:?}"),
    });
    texts.collect()
}

fn words(app: &App, friend: &str) -> Vec<(String, bool)> {
    seen(app, friend).into_iter().map(|(_, text, edited)| (text, edited)).collect()
}

fn list(all: &[(&str, bool)]) -> Vec<(String, bool)> {
    all.iter().map(|(text, edited)| ((*text).to_owned(), *edited)).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn edited_and_erased_messages_change_for_both() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let mut boris = App::new("Борис", &[&relay]).await;
    let (anna_id, boris_id) = befriend(&anna, &boris).await;
    let (to_boris, to_anna) = (format!("dm:{boris_id}"), format!("dm:{anna_id}"));

    anna.say(&boris_id, "првиет").await;
    anna.say(&boris_id, "лишнее").await;
    boris.hears(&anna_id, "лишнее").await;
    let ids: Vec<Uuid> = seen(&anna, &boris_id).into_iter().map(|(id, ..)| id).collect();
    let unread = |count| move |view: &BaseView| view.chats.iter().any(|c| c.unread == count);
    boris.until("два новых", unread(2)).await;

    anna.core.edit(OPEN, &to_boris, ids[0], " привет ").await.unwrap();
    anna.core.erase(OPEN, &to_boris, ids[1]).await.unwrap();
    let left = list(&[("привет", true)]);
    assert_eq!(words(&anna, &boris_id), left);
    boris.until("правка дошла", |_| words(&boris, &anna_id) == left).await;
    boris.until("удалённое не считается новым", unread(1)).await;

    // Чужое не изменить и не удалить у всех, но убрать у себя можно.
    assert!(boris.core.edit(OPEN, &to_anna, ids[0], "подмена").await.is_err());
    assert!(boris.core.erase(OPEN, &to_anna, ids[0]).await.is_err());
    assert!(anna.core.edit(OPEN, &to_boris, ids[0], "  ").await.is_err());
    assert!(anna.core.edit(OPEN, &to_boris, ids[1], "вернись").await.is_err());
    boris.core.hide(OPEN, &to_anna, ids[0]).unwrap();
    assert!(words(&boris, &anna_id).is_empty());
    sleep(Duration::from_secs(1)).await;
    assert_eq!(words(&anna, &boris_id), left);
    [anna, boris].into_iter().for_each(App::close);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_absent_friend_gets_only_what_is_left() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let mut boris = App::new("Борис", &[&relay]).await;
    let (anna_id, boris_id) = befriend(&anna, &boris).await;
    let to_boris = format!("dm:{boris_id}");
    anna.say(&boris_id, "старое").await;
    boris.hears(&anna_id, "старое").await;
    anna.until("получено", |_| anna.waiting(&boris_id) == 0).await;

    let (dir, name, options) = boris.quit().await;
    anna.say(&boris_id, "опечатко").await;
    anna.say(&boris_id, "передумаю").await;
    let ids: Vec<Uuid> = seen(&anna, &boris_id).into_iter().map(|(id, ..)| id).collect();
    // Неотправленное правится на месте: ждать остаётся одно письмо.
    anna.core.edit(OPEN, &to_boris, ids[1], "опечатка?").await.unwrap();
    anna.core.edit(OPEN, &to_boris, ids[1], "опечатка").await.unwrap();
    anna.core.erase(OPEN, &to_boris, ids[2]).await.unwrap();
    assert_eq!(anna.waiting(&boris_id), 1);
    // А из правок полученного ждёт только последняя, и перезапуск ей не мешает.
    for text in ["старое 1", "старое 2", "новое"] {
        anna.core.edit(OPEN, &to_boris, ids[0], text).await.unwrap();
    }
    assert_eq!(anna.waiting(&boris_id), 2);
    let (anna_dir, anna_name, anna_options) = anna.quit().await;
    let anna = App::with(anna_dir, &anna_name, anna_options);

    let boris = App::with(dir, &name, options);
    let left = list(&[("новое", true), ("опечатка", false)]);
    boris.until("всё дошло", |_| words(&boris, &anna_id) == left).await;
    anna.until("ждать нечего", |_| anna.waiting(&boris_id) == 0).await;
    assert_eq!(words(&boris, &anna_id), left);
    assert_eq!(words(&anna, &boris_id), list(&[("новое", true), ("опечатка", true)]));
    [anna, boris].into_iter().for_each(App::close);
}
