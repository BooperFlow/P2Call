//! Цепочка: люди, которые не знают ни отправителя, ни получателя, передают письмо и просьбу
//! соединиться.

mod home;
mod relay;

use std::time::{Duration, Instant};

use home::{App, befriend};
use p2c_core::*;
use relay::Relay;
use tokio::time::sleep;

fn texts(app: &App, from: &str) -> Vec<String> {
    let page = app.core.history(OPEN, &format!("dm:{from}"), None).unwrap();
    let text = |message: &Message| match &message.body {
        Body::Text { text } => Some(text.clone()),
        _ => None,
    };
    page.messages.iter().filter_map(text).collect()
}

async fn wait(what: &str, seconds: u64, check: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(seconds);
    while !check() {
        assert!(Instant::now() < end, "не дождались: {what}");
        sleep(Duration::from_millis(100)).await;
    }
}

struct Chain {
    relay: Relay,
    anna: App,
    boris: App,
    vera: App,
    gleb: App,
    anna_id: String,
    gleb_id: String,
}

/// Анна знает Бориса, Борис — Веру, Вера — Глеба. Анна и Глеб дружат, а Борис с Глебом и Вера с
/// Анной не знакомы. Соединения открыты только между соседями.
async fn chain() -> Chain {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let mut boris = App::new("Борис", &[&relay]).await;
    let mut vera = App::new("Вера", &[&relay]).await;
    let mut gleb = App::new("Глеб", &[&relay]).await;
    let (anna_id, gleb_id) = befriend(&anna, &gleb).await;
    // Общий секрет появляется при первом разговоре.
    anna.say(&gleb_id, "раз").await;
    gleb.hears(&anna_id, "раз").await;
    let (dir, name, options) = anna.quit().await;
    let anna = App::with(dir, &name, options);
    let (a, b) = befriend(&anna, &boris).await;
    anna.say(&b, "привет").await;
    boris.hears(&a, "привет").await;
    let (b, v) = befriend(&boris, &vera).await;
    boris.say(&v, "привет").await;
    vera.hears(&b, "привет").await;
    let (v, g) = befriend(&vera, &gleb).await;
    vera.say(&g, "привет").await;
    gleb.hears(&v, "привет").await;
    Chain { relay, anna, boris, vera, gleb, anna_id, gleb_id }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_letter_travels_through_people_who_know_neither_side() {
    let Chain { relay, anna, boris, vera, gleb, anna_id, gleb_id } = chain().await;
    let (dir, name, options) = gleb.quit().await;
    let before = anna.core.bottles();
    anna.say(&gleb_id, "по цепочке").await;
    let fresh = || anna.core.bottles().into_iter().find(|id| !before.contains(id));
    // Если Глеб не успел попрощаться, соединение считается живым ещё двадцать секунд.
    wait("бутылка у Анны", 60, || {
        assert_eq!(anna.waiting(&gleb_id), 1, "Глеб ещё не выключился и получил письмо сам");
        fresh().is_some()
    })
    .await;
    let bottle = fresh().unwrap();
    // Вера Анну не знает, но бутылка до неё доплыла.
    wait("бутылка у Веры", 30, || vera.core.bottles().contains(&bottle)).await;
    let anna = anna.quit().await;
    let boris = boris.quit().await;
    // Файл у Веры зашифрован, а в переписке ничего лишнего.
    assert!(vera.view().chats.iter().all(|chat| chat.person.name != "Анна"));

    let gleb = App::with(dir, &name, options);
    wait("письмо у Глеба", 60, || {
        texts(&gleb, &anna_id).contains(&"по цепочке".into())
    })
    .await;
    assert_eq!(gleb.waiting(&anna_id), 0);
    // О письме он скажет не сразу, чтобы никто не понял, кому оно. Анна узнаёт об этом, когда
    // Глеба уже нет.
    sleep(Duration::from_secs(6)).await;
    let gleb = gleb.quit().await;
    let boris = App::with(boris.0, &boris.1, boris.2);
    let anna = App::with(anna.0, &anna.1, anna.2);
    let id = boris.friend("Вера").await;
    boris.say(&id, "я тут").await;
    let id = anna.friend("Борис").await;
    anna.say(&id, "я тут").await;
    wait("расписка у Анны", 60, || anna.waiting(&gleb_id) == 0).await;

    // Второй раз то же письмо не появляется.
    let gleb = App::with(gleb.0, &gleb.1, gleb.2);
    sleep(Duration::from_secs(3)).await;
    let got = texts(&gleb, &anna_id);
    assert_eq!(got.iter().filter(|text| *text == "по цепочке").count(), 1);
    [anna, boris, vera, gleb].into_iter().for_each(App::close);
    drop(relay);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_meet_through_the_chain_when_every_node_is_gone() {
    let Chain { mut relay, anna, boris, vera, gleb, anna_id, gleb_id } = chain().await;
    // Узлов больше нет: просьбе соединиться остаётся только дорога через Бориса и Веру.
    relay.stop().await;
    sleep(Duration::from_secs(1)).await;
    anna.say(&gleb_id, "напрямую").await;
    wait("письмо у Глеба", 60, || texts(&gleb, &anna_id).contains(&"напрямую".into())).await;
    wait("ответ дошёл", 30, || anna.waiting(&gleb_id) == 0).await;
    // Соединение прямое: посредники уходят, а разговор продолжается.
    boris.close();
    vera.close();
    sleep(Duration::from_secs(1)).await;
    gleb.say(&anna_id, "и без них").await;
    wait("ответ у Анны", 30, || texts(&anna, &gleb_id).contains(&"и без них".into())).await;
    [anna, gleb].into_iter().for_each(App::close);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn people_with_the_same_name_are_different_people() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let (one, two) = (App::new("Саша", &[&relay]).await, App::new("Саша", &[&relay]).await);
    let mut ids = Vec::new();
    for sasha in [&one, &two] {
        let link = anna.core.make_link().unwrap();
        sasha.core.use_link(&link.text).unwrap();
        anna.core.answer_meet(&anna.ask().await.id, true).unwrap();
        sasha.core.answer_meet(&sasha.ask().await.id, true).unwrap();
        sasha.friend("Анна").await;
        ids.push(sasha.id());
    }
    assert_ne!(ids[0], ids[1]);
    anna.until("оба Саши", |view| {
        ids.iter().all(|id| view.chats.iter().any(|c| c.person.id == *id))
    })
    .await;
    anna.say(&ids[0], "первому").await;
    anna.say(&ids[1], "второму").await;
    let from = anna.id();
    wait("каждому своё", 45, || {
        texts(&one, &from) == ["первому"] && texts(&two, &from) == ["второму"]
    })
    .await;
    one.say(&from, "это первый").await;
    wait("ответ", 45, || texts(&anna, &ids[0]).contains(&"это первый".into())).await;
    assert_eq!(texts(&anna, &ids[1]), ["второму"]);
    [anna, one, two].into_iter().for_each(App::close);
}
