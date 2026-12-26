//! Попутчики: письмо доходит, даже если отправитель и получатель разминулись.

mod home;
mod relay;

use std::time::Duration;

use home::{App, befriend};
use p2c_core::*;
use relay::Relay;
use tokio::time::sleep;

fn carries(app: &App, on: bool) {
    app.core.set_settings(Settings { carry: on, ..app.core.settings() }).unwrap();
}

/// Лежит ли у попутчика что-нибудь чужое.
fn load_size(app: &App) -> u64 {
    let files = std::fs::read_dir(app.dir.join("carry")).into_iter().flatten();
    files.map(|file| file.unwrap().metadata().unwrap().len()).sum()
}

async fn loaded(app: &App, more: u64) {
    for _ in 0..200 {
        if load_size(app) > more {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("{}: попутчик ничего не взял", app.name);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_friend_carries_the_letter_when_the_two_never_meet() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let boris = App::new("Борис", &[&relay]).await;
    let mut vera = App::new("Вера", &[&relay]).await;
    let (anna_id, boris_id) = befriend(&anna, &boris).await;
    let (anna_vera, _) = befriend(&anna, &vera).await;
    befriend(&vera, &boris).await;
    // Все трое поговорили, и у каждых двоих есть общий секрет.
    let vera_id = anna.friend("Вера").await;
    anna.say(&vera_id, "ты тут?").await;
    vera.hears(&anna_vera, "ты тут?").await;
    sleep(Duration::from_secs(2)).await;

    let (dir, name, options) = boris.quit().await;
    anna.say(&boris_id, "тайное слово").await;
    loaded(&vera, 0).await;
    // Правка уже отданного письма уходит следом.
    let before = load_size(&vera);
    let page = anna.core.history(OPEN, &format!("dm:{boris_id}"), None).unwrap();
    let id = page.messages.last().unwrap().id;
    let chat = format!("dm:{boris_id}");
    anna.core.edit(OPEN, &chat, id, "тайное слово: жираф").await.unwrap();
    loaded(&vera, before).await;
    let anna = anna.quit().await;

    // Вера перезапустила приложение, письмо осталось у неё, но прочесть его она не может.
    let (vera_dir, vera_name, vera_options) = vera.quit().await;
    let vera = App::with(vera_dir, &vera_name, vera_options);
    let unread: u32 = vera.view().chats.iter().map(|chat| chat.unread).sum();
    assert_eq!(unread, 1, "кроме «ты тут?» Вера ничего не видит");

    // Анны нет, а Борис всё равно получает и письмо, и правку.
    let boris = App::with(dir, &name, options);
    let chat = format!("dm:{anna_id}");
    let text = |app: &App| {
        let page = app.core.history(OPEN, &chat, None).unwrap();
        let last = page.messages.last().map(|message| message.body.clone());
        (page.messages.len(), last)
    };
    for step in 0.. {
        if let (1, Some(Body::Text { text })) = text(&boris)
            && text == "тайное слово: жираф"
        {
            break;
        }
        assert!(step < 600, "письмо не доехало: {:?}", text(&boris));
        sleep(Duration::from_millis(100)).await;
    }

    // Расписка уходит следом за последним письмом.
    sleep(Duration::from_secs(3)).await;
    // Борис уходит, Анна возвращается и узнаёт от Веры, что письмо дошло.
    let boris = boris.quit().await;
    let (dir, name, options) = anna;
    let anna = App::with(dir, &name, options);
    for step in 0.. {
        if anna.waiting(&boris_id) == 0 {
            break;
        }
        assert!(step < 600, "расписка не вернулась");
        sleep(Duration::from_millis(100)).await;
    }

    // Дважды одно и то же не приходит.
    let (dir, name, options) = boris;
    let boris = App::with(dir, &name, options);
    sleep(Duration::from_secs(4)).await;
    assert_eq!(text(&boris).0, 1);
    [anna, boris, vera].into_iter().for_each(App::close);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn who_does_not_know_the_reader_or_refuses_carries_nothing() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let boris = App::new("Борис", &[&relay]).await;
    let vera = App::new("Вера", &[&relay]).await;
    let gleb = App::new("Глеб", &[&relay]).await;
    let (_, boris_id) = befriend(&anna, &boris).await;
    // Вера с Борисом не знакома, а Глеб знаком, но возить чужое не хочет.
    befriend(&anna, &vera).await;
    befriend(&anna, &gleb).await;
    befriend(&gleb, &boris).await;
    carries(&gleb, false);
    for friend in ["Вера", "Глеб"] {
        let id = anna.friend(friend).await;
        anna.say(&id, "привет").await;
    }
    sleep(Duration::from_secs(3)).await;
    boris.close();
    anna.say(&boris_id, "слово").await;
    sleep(Duration::from_secs(12)).await;
    assert_eq!((load_size(&vera), load_size(&gleb)), (0, 0));

    // Передумал — берёт; передумал снова — забывает.
    carries(&gleb, true);
    let anna = anna.quit().await;
    let anna = App::with(anna.0, &anna.1, anna.2);
    loaded(&gleb, 0).await;
    let full = load_size(&gleb);
    carries(&gleb, false);
    assert!(load_size(&gleb) < full);
    [anna, vera, gleb].into_iter().for_each(App::close);
}
