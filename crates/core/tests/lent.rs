//! Группа, которой владелец дал свой P2Call Media: письма ждут на сервере, а участники не видят
//! адресов друг друга. Сервер настоящий: `P2CALL_POST=адрес:порт`, логин и пароль — `p2call` и
//! `test-password`.
#![cfg(not(target_os = "android"))]

mod home;
mod relay;

use std::path::PathBuf;
use std::time::Duration;

use p2c_core::*;
use tokio::time::sleep;

use home::{App, talking};
use relay::Relay;

fn link() -> Option<String> {
    let filter = tracing_subscriber::EnvFilter::from_default_env();
    let _ = tracing_subscriber::fmt().with_env_filter(filter).with_test_writer().try_init();
    let Ok(place) = std::env::var("P2CALL_POST") else {
        eprintln!("пропущено: нет P2CALL_POST");
        return None;
    };
    Some(format!("turn:p2call:test-password@{place}"))
}

fn home(view: &BaseView) -> Option<&ServerView> {
    view.servers.first()
}

struct Away(PathBuf, String, (Vec<String>, u16));

async fn leave(app: App) -> Away {
    let (dir, name, options) = app.quit().await;
    Away(dir, name, options)
}

fn back(Away(dir, name, options): Away) -> App {
    App::with(dir, &name, options)
}

fn channel(app: &App, kind: ChannelKind) -> String {
    let view = app.view();
    let mut channels = home(&view).unwrap().channels.iter();
    channels.find(|one| one.channel.kind == kind).unwrap().channel.id.clone()
}

async fn say(app: &App, channel: &str, text: &str) {
    app.core.send(OPEN, &format!("ch:{channel}"), text).await.unwrap();
}

async fn hears(app: &App, channel: &str, text: &str) {
    let heard = |_: &BaseView| {
        let page = app.core.history(OPEN, &format!("ch:{channel}"), None).unwrap();
        let count = page
            .messages
            .iter()
            .filter(|one| matches!(&one.body, Body::Text { text: t } if t == text))
            .count();
        assert!(count < 2, "письмо пришло дважды");
        count == 1
    };
    app.until(text, heard).await;
}

async fn helped(app: &App, hide: bool) {
    app.until("сервер группы", |view| {
        home(view).is_some_and(|home| home.lent == Some(LentView { hide, found: true }))
    })
    .await;
}

async fn members(app: &App, count: usize) {
    app.until("участники", |view| {
        home(view).is_some_and(|home| home.members.len() == count && home.channels.len() == 2)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn letters_wait_on_the_server_of_the_group() {
    let Some(link) = link() else { return };
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let boris = App::new("Борис", &[&relay]).await;
    let vera = App::new("Вера", &[&relay]).await;
    let id = anna.core.create_server(OPEN, "Дом").await.unwrap();
    let wrong = link.replace("test-password", "no");
    let error = anna.core.lend_media(&id, Some(&wrong), true).await.unwrap_err();
    assert!(home(&anna.view()).unwrap().lent.is_none(), "{error:#}");
    anna.core.lend_media(&id, Some(&link), true).await.unwrap();
    helped(&anna, true).await;

    // Новички узнают о сервере из ссылки, раньше, чем кого-нибудь встретят.
    let invite = home(&anna.view()).unwrap().invite.clone();
    for one in [&boris, &vera] {
        one.core.join_server(OPEN, &invite).await.unwrap();
        assert_eq!(home(&one.view()).unwrap().shown, Some(false), "адреса спрятаны сразу");
        helped(one, true).await;
    }
    for one in [&anna, &boris, &vera] {
        members(one, 3).await;
        assert_eq!(home(&one.view()).unwrap().shown, Some(false));
    }
    assert!(boris.core.lend_media(&id, None, false).await.is_err(), "решает владелец");
    let text = channel(&anna, ChannelKind::Text);
    say(&vera, &text, "через сервер").await;
    hears(&anna, &text, "через сервер").await;
    hears(&boris, &text, "через сервер").await;

    // Борис пишет и уходит, а Вера и Анна возвращаются, когда его уже нет.
    let (anna, vera) = (leave(anna).await, leave(vera).await);
    say(&boris, &text, "меня уже не будет").await;
    boris.until("письма на сервере", |_| boris.core.posted() == (2, 0)).await;
    let boris = leave(boris).await;
    let vera = back(vera);
    hears(&vera, &text, "меня уже не будет").await;
    // Глеба Борис в сети никогда не видел: общего секрета у них нет.
    let gleb = App::new("Глеб", &[&relay]).await;
    gleb.core.join_server(OPEN, &invite).await.unwrap();
    members(&gleb, 4).await;
    members(&vera, 4).await;
    say(&gleb, &text, "я новенький").await;
    hears(&vera, &text, "я новенький").await;
    gleb.until("письма на сервере", |_| gleb.core.posted() == (2, 0)).await;
    let (gleb, vera) = (leave(gleb).await, leave(vera).await);
    let boris = back(boris);
    hears(&boris, &text, "я новенький").await;
    // Отправитель узнаёт, что письмо дошло, и без получателя.
    let anna = back(anna);
    hears(&anna, &text, "меня уже не будет").await;
    hears(&anna, &text, "я новенький").await;
    boris.until("всё дошло", |_| boris.core.posted().0 == 0).await;
    let gleb = back(gleb);
    gleb.until("всё дошло", |_| gleb.core.posted().0 == 0).await;
    [anna, boris, back(vera), gleb].into_iter().for_each(App::close);
}

/// Разговор и стрим в такой группе идут через её сервер, а владелец может его и забрать.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_talk_goes_through_the_server_of_the_group() {
    let Some(link) = link() else { return };
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let boris = App::new("Борис", &[&relay]).await;
    let vera = App::new("Вера", &[&relay]).await;
    let id = anna.core.create_server(OPEN, "Дом").await.unwrap();
    let invite = home(&anna.view()).unwrap().invite.clone();
    boris.core.join_server(OPEN, &invite).await.unwrap();
    vera.core.join_server(OPEN, &invite).await.unwrap();
    for one in [&anna, &boris, &vera] {
        members(one, 3).await;
        assert_eq!(home(&one.view()).unwrap().shown, Some(true));
    }
    // Группа уже живёт, и адреса прячут на ходу.
    anna.core.lend_media(&id, Some(&link), true).await.unwrap();
    for one in [&anna, &boris, &vera] {
        helped(one, true).await;
        assert_eq!(home(&one.view()).unwrap().shown, Some(false));
    }
    let voice = channel(&anna, ChannelKind::Voice);
    for one in [&anna, &boris, &vera] {
        one.core.voice().join(OPEN, &id, &voice).await.unwrap();
    }
    for one in [&anna, &boris, &vera] {
        one.until_state("разговор", |state, _| {
            talking(state) && state.call.as_ref().is_some_and(|call| call.people.len() == 2)
        })
        .await;
    }
    sleep(Duration::from_secs(2)).await;
    for one in [&anna, &boris, &vera] {
        one.core.voice().hang_up().await;
    }
    // Прятать больше не надо, а потом сервер и вовсе забрали.
    anna.core.lend_media(&id, Some(""), false).await.unwrap();
    for one in [&boris, &vera] {
        helped(one, false).await;
        assert_eq!(home(&one.view()).unwrap().shown, Some(true));
    }
    anna.core.lend_media(&id, None, false).await.unwrap();
    for one in [&boris, &vera] {
        one.until("без сервера", |view| home(view).unwrap().lent.is_none()).await;
    }
    let text = channel(&anna, ChannelKind::Text);
    say(&vera, &text, "снова напрямую").await;
    hears(&boris, &text, "снова напрямую").await;
    [anna, boris, vera].into_iter().for_each(App::close);
}
