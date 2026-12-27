//! Звонок по своей дороге и через свой медиасервер. Сервер настоящий:
//! `P2CALL_TURN=адрес:порт`, логин и пароль — `p2call` и `test-password`.
#![cfg(not(target_os = "android"))]

mod home;
mod relay;

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use p2c_core::*;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::time::{Instant, sleep};
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

use home::{App, befriend, talking};
use relay::Relay;

fn server(always: bool) -> Option<MediaServer> {
    let Ok(place) = std::env::var("P2CALL_TURN") else {
        eprintln!("пропущено: нет P2CALL_TURN");
        return None;
    };
    let text = format!("turn:p2call:test-password@{place}");
    Some(MediaServer::parse(&text, "", "", always).unwrap())
}

async fn call(one: &App, two: &App, to: &str) {
    one.core.voice().call(OPEN, to).await.unwrap();
    two.until_state("звонок", |state, _| state.incoming.is_some()).await;
    two.core.voice().accept().await.unwrap();
    let linked = |state: &State, _: &BaseView| talking(state);
    tokio::join!(one.until_state("разговор", linked), two.until_state("разговор", linked));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn everything_can_go_through_the_own_server() {
    let Some(always) = server(true) else { return };
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();
    let relay = Relay::start().await;
    let mut anna = App::new("Анна", &[&relay]).await;
    let mut boris = App::new("Борис", &[&relay]).await;
    let (anna_id, boris_id) = befriend(&anna, &boris).await;

    let wrong = MediaServer { password: "no".to_owned(), ..always.clone() };
    let error = anna.core.set_media(OPEN, Some(wrong)).await.unwrap_err();
    assert!(explain(&error).contains("логин или пароль"), "{error:#}");
    assert!(anna.view().media.is_none(), "неподошедший сервер не запоминаем");

    // У Анны всё идёт только через сервер, а Борис о нём и не знает.
    anna.core.set_media(OPEN, Some(always.clone())).await.unwrap();
    assert!(anna.view().media.is_some_and(|media| media.always && media.found));
    anna.say(&boris_id, "через сервер").await;
    boris.hears(&anna_id, "через сервер").await;
    call(&anna, &boris, &boris_id).await;
    anna.core.voice().hang_up().await;
    boris.until_state("конец", |state, _| state.call.is_none()).await;

    // Теперь через сервер ходят оба.
    boris.core.set_media(OPEN, Some(always)).await.unwrap();
    call(&boris, &anna, &anna_id).await;
    boris.say(&anna_id, "и я").await;
    anna.hears(&boris_id, "и я").await;
    boris.core.voice().hang_up().await;
    anna.until_state("конец", |state, _| state.call.is_none()).await;

    // После перезапуска сервер на месте, а отключённый забыт.
    boris.core.set_media(OPEN, None).await.unwrap();
    let (dir, name, options) = anna.quit().await;
    let mut anna = App::with(dir, &name, options);
    anna.until("сервер на месте", |view| {
        view.media.as_ref().is_some_and(|media| media.always && media.found)
    })
    .await;
    assert!(boris.view().media.is_none());
    boris.say(&anna_id, "после перезапуска").await;
    anna.hears(&boris_id, "после перезапуска").await;
    anna.close();
    boris.close();
}

/// Сервер отвечал при проверке, а потом пропал: напрямую тайком не идём.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn address_is_not_shown_when_the_server_is_gone() {
    let Some(always) = server(true) else { return };
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let boris = App::new("Борис", &[&relay]).await;
    let (_, boris_id) = befriend(&anna, &boris).await;
    anna.core.set_media(OPEN, Some(always)).await.unwrap();
    anna.core.break_media(OPEN).unwrap();
    anna.say(&boris_id, "жду сервер").await;
    sleep(Duration::from_secs(6)).await;
    assert_eq!(anna.waiting(&boris_id), 1, "ушло мимо сервера");
    anna.close();
    boris.close();
}

/// Обычный звонок без сервера: ничего не сломали.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ordinary_call_needs_no_server() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let boris = App::new("Борис", &[&relay]).await;
    let (_, boris_id) = befriend(&anna, &boris).await;
    call(&anna, &boris, &boris_id).await;
    anna.core.voice().hang_up().await;
    boris.until_state("конец", |state, _| state.call.is_none()).await;
    anna.close();
    boris.close();
}

/// Знакомство состоялось, соединение есть: дальше узел или база не нужны.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn call_goes_past_the_node() {
    let mut relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let mut boris = App::new("Борис", &[&relay]).await;
    let (anna_id, boris_id) = befriend(&anna, &boris).await;
    anna.say(&boris_id, "привет").await;
    boris.hears(&anna_id, "привет").await;
    relay.stop().await;
    sleep(Duration::from_secs(1)).await;
    call(&anna, &boris, &boris_id).await;
    boris.core.voice().hang_up().await;
    anna.until_state("конец", |state, _| state.call.is_none()).await;
    anna.close();
    boris.close();
}

/// Спрятали адрес от друга — напрямую с ним больше не соединяемся, пока не передумаем.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hidden_address_is_never_given_away() {
    let relay = Relay::start().await;
    let mut anna = App::new("Анна", &[&relay]).await;
    let mut boris = App::new("Борис", &[&relay]).await;
    let (anna_id, boris_id) = befriend(&anna, &boris).await;
    anna.say(&boris_id, "напрямую").await;
    boris.hears(&anna_id, "напрямую").await;

    let read = |app: &App, from: &str, text: &str| {
        let messages = app.core.history(OPEN, &format!("dm:{from}"), None).unwrap().messages;
        messages.iter().any(|m| matches!(&m.body, Body::Text { text: known } if known == text))
    };
    anna.core.hide_address(OPEN, &boris_id, true).unwrap();
    assert!(anna.view().chats[0].hidden && !anna.view().detour);
    anna.say(&boris_id, "меня не видно").await;
    boris.say(&anna_id, "и сам не достучусь").await;
    sleep(Duration::from_secs(6)).await;
    assert!(!read(&boris, &anna_id, "меня не видно"));
    assert!(!read(&anna, &boris_id, "и сам не достучусь"));

    // Через посредника — пожалуйста: он и нужен для таких случаев.
    if let Some(server) = server(false) {
        anna.core.set_media(OPEN, Some(server)).await.unwrap();
        assert!(anna.view().detour);
    } else {
        anna.core.hide_address(OPEN, &boris_id, false).unwrap();
    }
    boris.hears(&anna_id, "меня не видно").await;
    anna.hears(&boris_id, "и сам не достучусь").await;
}

/// Публичный узел, который помнит только записку медиасервера.
async fn board(note: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let note = note.clone();
            tokio::spawn(async move {
                let Ok(mut socket) = accept_async(stream).await else { return };
                while let Some(Ok(Message::Text(text))) = socket.next().await {
                    let asked: Value = serde_json::from_str(&text).unwrap();
                    if asked[0] != "REQ" {
                        continue;
                    }
                    if asked[2]["authors"].is_array() {
                        let event = json!(["EVENT", asked[1], { "content": note }]);
                        let _ = socket.send(Message::text(event.to_string())).await;
                    }
                    let end = json!(["EOSE", asked[1]]).to_string();
                    let _ = socket.send(Message::text(end)).await;
                }
            });
        }
    });
    url
}

/// Ссылка одна на все случаи: по адресу из неё сервер не отвечает, внешний адрес изнутри не
/// открывается, а домашний приложение находит само. И снова находит, когда сеть сменилась.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_link_leads_to_the_server_from_anywhere() {
    let Some(real) = server(true) else { return };
    let beacon = p2c_net::Beacon::new(&real.user, &real.password).unwrap();
    let outside = "192.0.2.7:3478".parse().unwrap();
    let board = board(beacon.note(outside, real.host.parse().unwrap()).unwrap()).await;
    let relay = Relay::start().await;
    let nodes = vec![relay.url(), board];
    let mut apps = Vec::new();
    for name in ["Анна", "Борис"] {
        let app = App::with(home::folder(), name, (nodes.clone(), home::port()));
        app.core.start_open(name).unwrap();
        app.until("связь", |view| view.online).await;
        apps.push(app);
    }
    let (mut boris, anna) = (apps.pop().unwrap(), apps.pop().unwrap());
    let (anna_id, boris_id) = befriend(&anna, &boris).await;

    let link = MediaServer { host: "192.0.2.1:3478".to_owned(), ..real.clone() };
    let start = Instant::now();
    if let Err(error) = anna.core.set_media(OPEN, Some(link)).await {
        assert!(std::env::var("P2CALL_MEDIA").is_err(), "сервер не нашёлся: {error:#}");
        eprintln!("пропущено: это не P2Call Media");
        return;
    }
    println!("сервер нашёлся за {:?}", start.elapsed());
    anna.say(&boris_id, "нашлась").await;
    boris.hears(&anna_id, "нашлась").await;

    anna.core.network_changed();
    anna.say(&boris_id, "и в другой сети").await;
    boris.hears(&anna_id, "и в другой сети").await;
    call(&anna, &boris, &boris_id).await;
    anna.close();
    boris.close();
}
