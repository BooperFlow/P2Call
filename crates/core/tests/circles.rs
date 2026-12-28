//! Группы без базы: участники, каналы и ключи живут только на их устройствах. Узел здесь свой.
#![cfg(not(target_os = "android"))]

mod home;
mod relay;

use std::path::PathBuf;
use std::time::Duration;

use p2c_core::*;
use tokio::time::sleep;

use home::{App, talking};
use relay::Relay;

/// `RUST_LOG=p2c_core=debug` покажет, что происходит внутри.
fn trace() {
    let filter = tracing_subscriber::EnvFilter::from_default_env();
    let _ = tracing_subscriber::fmt().with_env_filter(filter).with_test_writer().try_init();
}

fn home(view: &BaseView) -> Option<&ServerView> {
    view.servers.first()
}

/// Закрытое приложение: данные остаются.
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

/// Все на месте: видят друг друга в списке участников и на связи.
async fn together(apps: &[&App]) {
    for app in apps {
        app.until("вся группа", |view| {
            home(view).is_some_and(|home| {
                home.members.len() == apps.len()
                    && home.here.len() == apps.len()
                    && home.channels.len() == 2
            })
        })
        .await;
    }
}

async fn say(app: &App, channel: &str, text: &str) {
    app.core.send(OPEN, &format!("ch:{channel}"), text).await.unwrap();
}

fn heard(app: &App, channel: &str, text: &str) -> bool {
    let page = app.core.history(OPEN, &format!("ch:{channel}"), None).unwrap();
    page.messages.iter().any(|one| matches!(&one.body, Body::Text { text: t } if t == text))
}

async fn hears(app: &App, channel: &str, text: &str) {
    app.until(text, |_| heard(app, channel, text)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_group_lives_without_any_base() {
    trace();
    let relay = Relay::start().await;
    let anna = App::new("Анна Секретная", &[&relay]).await;
    let boris = App::new("Борис Тайный", &[&relay]).await;
    let vera = App::new("Вера Скрытая", &[&relay]).await;
    let id = anna.core.create_server(OPEN, "Тихий дом").await.unwrap();
    let link = home(&anna.view()).unwrap().invite.clone();
    assert_eq!(boris.core.join_server(OPEN, &link).await.unwrap(), id);
    assert_eq!(home(&boris.view()).unwrap().name, "Тихий дом", "название есть уже в ссылке");
    together(&[&anna, &boris]).await;
    // Вера не знакома ни с кем, а позвал её не владелец.
    let link = home(&boris.view()).unwrap().invite.clone();
    vera.core.join_server(OPEN, &link).await.unwrap();
    together(&[&anna, &boris, &vera]).await;
    for app in [&anna, &boris, &vera] {
        assert!(app.view().chats.is_empty(), "соседи по группе — ещё не друзья");
        let view = app.view();
        let home = home(&view).unwrap();
        assert!(home.owner == anna.id() && home.outside.is_empty() && home.shown == Some(true));
        assert!(matches!(home.guard, HallView::Sealed), "названия закрыты ключом");
    }

    let text = channel(&anna, ChannelKind::Text);
    say(&vera, &text, "всем привет").await;
    hears(&anna, &text, "всем привет").await;
    hears(&boris, &text, "всем привет").await;

    // Голос: двое, которые не знакомы, садятся в канал, а третий видит их в списке.
    let voice = channel(&anna, ChannelKind::Voice);
    boris.core.voice().join(OPEN, &id, &voice).await.unwrap();
    vera.core.voice().join(OPEN, &id, &voice).await.unwrap();
    boris.until_state("разговор", |state, _| talking(state)).await;
    vera.until_state("разговор", |state, _| talking(state)).await;
    let sitting = |view: &BaseView| {
        home(view).map_or(0, |home| home.channels.iter().map(|one| one.people.len()).sum())
    };
    anna.until("двое в канале", |view| sitting(view) == 2).await;
    boris.core.voice().hang_up().await;
    vera.core.voice().hang_up().await;
    anna.until("канал пуст", |view| sitting(view) == 0).await;

    // Владелец меняет группу, остальные узнают, но сами изменить её не могут.
    anna.core.rename_server(OPEN, &id, "Громкий дом").await.unwrap();
    let fresh = anna.core.create_channel(OPEN, &id, "кино", ChannelKind::Text).await.unwrap();
    assert!(boris.core.rename_server(OPEN, &id, "Мой дом").await.is_err());
    for app in [&boris, &vera] {
        app.until("новое название", |view| {
            home(view).is_some_and(|home| home.name == "Громкий дом" && home.channels.len() == 3)
        })
        .await;
    }
    say(&boris, &fresh, "что смотрим?").await;
    hears(&vera, &fresh, "что смотрим?").await;

    // Исключённый больше ничего не получит, а его ссылка не действует.
    let old = home(&boris.view()).unwrap().invite.clone();
    anna.core.kick(OPEN, &id, &boris.id()).await.unwrap();
    boris.until("группы больше нет", |view| view.servers.is_empty()).await;
    vera.until("двое", |view| home(view).is_some_and(|home| home.members.len() == 2)).await;
    say(&vera, &text, "Борису ни слова").await;
    hears(&anna, &text, "Борису ни слова").await;
    boris.core.join_server(OPEN, &old).await.unwrap();
    sleep(Duration::from_secs(3)).await;
    assert_eq!(home(&anna.view()).unwrap().members.len(), 2);
    assert!(home(&boris.view()).unwrap().channels.is_empty());

    // Вышедший исчезает у остальных.
    vera.core.leave_server(OPEN, &id).await.unwrap();
    anna.until("одна", |view| home(view).is_some_and(|home| home.members.len() == 1)).await;
    assert!(anna.core.leave_server(OPEN, &id).await.is_err(), "владелец не выходит");

    // Узел не видел ни имён, ни названий, ни номеров.
    let all = relay.seen.lock().text.join("\n");
    for secret in ["Анна", "Борис", "дом", "привет", &id, &text, &anna.id(), &vera.id()]
    {
        assert!(!all.contains(secret), "узел видел «{secret}»");
    }
    [anna, boris, vera].into_iter().for_each(App::close);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn news_reach_those_who_were_away() {
    trace();
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let boris = App::new("Борис", &[&relay]).await;
    let vera = App::new("Вера", &[&relay]).await;
    let id = anna.core.create_server(OPEN, "Дом").await.unwrap();
    let link = home(&anna.view()).unwrap().invite.clone();
    boris.core.join_server(OPEN, &link).await.unwrap();
    vera.core.join_server(OPEN, &link).await.unwrap();
    together(&[&anna, &boris, &vera]).await;
    let text = channel(&anna, ChannelKind::Text);

    // Вера вышла из сети, а в это время сменились и ключ, и название, и ей написали.
    let vera = leave(vera).await;
    say(&boris, &text, "пока Веры нет").await;
    hears(&anna, &text, "пока Веры нет").await;
    anna.core.rename_server(OPEN, &id, "Новый дом").await.unwrap();
    anna.core.renew_invite(OPEN, &id).await.unwrap();
    boris.until("новое название", |view| home(view).unwrap().name == "Новый дом").await;
    let ours = home(&anna.view()).unwrap().invite.clone();
    boris.until("новый ключ", |view| home(view).unwrap().invite == ours).await;
    // Хозяйка уходит: рассказать обо всём должен Борис.
    let anna = leave(anna).await;
    let vera = back(vera);
    vera.until("новости", |view| {
        home(view).is_some_and(|home| home.name == "Новый дом" && home.invite == ours)
    })
    .await;
    hears(&vera, &text, "пока Веры нет").await;
    say(&vera, &text, "я вернулась").await;
    hears(&boris, &text, "я вернулась").await;

    // Группу распустили, пока Веры и Бориса не было.
    let (boris, vera) = (leave(boris).await, leave(vera).await);
    let anna = back(anna);
    anna.core.delete_server(OPEN, &id).await.unwrap();
    assert!(anna.view().servers.is_empty());
    let boris = back(boris);
    boris.until("роспуск", |view| view.servers.is_empty()).await;
    let vera = back(vera);
    vera.until("роспуск", |view| view.servers.is_empty()).await;
    [anna, boris, vera].into_iter().for_each(App::close);
}

/// Новости группы рассказывают, а человек их не получил: пропал по дороге или вернулся из старой копии.
/// При новой встрече их надо повторить.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn news_are_told_again_to_those_who_lost_them() {
    trace();
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let boris = App::new("Борис", &[&relay]).await;
    let id = anna.core.create_server(OPEN, "Дом").await.unwrap();
    let link = home(&anna.view()).unwrap().invite.clone();
    boris.core.join_server(OPEN, &link).await.unwrap();
    together(&[&anna, &boris]).await;

    let boris = leave(boris).await;
    let old = home::folder();
    copy(&boris.0, &old);
    let boris = back(boris);
    together(&[&anna, &boris]).await;
    anna.core.rename_server(OPEN, &id, "Новый дом").await.unwrap();
    let renamed = |view: &BaseView| home(view).unwrap().name == "Новый дом";
    boris.until("новое название", renamed).await;

    let Away(dir, name, options) = leave(boris).await;
    std::fs::remove_dir_all(dir).unwrap();
    let boris = back(Away(old, name, options));
    assert!(!renamed(&boris.view()));
    boris.until("новое название ещё раз", renamed).await;
    [anna, boris].into_iter().for_each(App::close);
}

fn copy(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
        let place = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &place);
        } else {
            std::fs::copy(entry.path(), place).unwrap();
        }
    }
}

/// Соседи по группе знакомятся без ссылок, и дружба переживает саму группу. А копия возвращает и
/// группу: владелец на новом устройстве остаётся владельцем.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn neighbours_become_friends_and_a_backup_keeps_the_group() {
    trace();
    let relay = Relay::start().await;
    let mut anna = App::new("Анна", &[&relay]).await;
    let mut boris = App::new("Борис", &[&relay]).await;
    let id = anna.core.create_server(OPEN, "Дом").await.unwrap();
    let link = home(&anna.view()).unwrap().invite.clone();
    boris.core.join_server(OPEN, &link).await.unwrap();
    together(&[&anna, &boris]).await;
    let (anna_id, boris_id) = (anna.id(), boris.id());

    // Адреса друг друга в группе уже видны, поэтому переписка начинается сразу.
    anna.core.open_chat(OPEN, &boris_id).await.unwrap();
    anna.say(&boris_id, "давай дружить").await;
    boris.hears(&anna_id, "давай дружить").await;
    assert!(boris.view().chats.iter().any(|chat| chat.person.id == anna_id && !chat.asks));
    boris.say(&anna_id, "давай").await;
    anna.hears(&boris_id, "давай").await;

    let file = anna.core.make_backup("надёжный пароль", false).await.unwrap();
    sleep(Duration::from_secs(1)).await;
    boris.core.leave_server(OPEN, &id).await.unwrap();
    anna.until("одна", |view| home(view).is_some_and(|home| home.members.len() == 1)).await;
    // Общей группы больше нет, соединение рвём, а друзья находят друг друга.
    let boris = leave(boris).await;
    anna.say(&boris_id, "ты здесь?").await;
    let mut boris = back(boris);
    boris.hears(&anna_id, "ты здесь?").await;

    let phone = App::open(home::folder(), "Анна", &[&relay], home::port());
    phone.core.restore_backup(file, "надёжный пароль").await.unwrap();
    phone.until("группа из копии", |view| home(view).is_some_and(|home| home.mine)).await;
    phone.core.rename_server(OPEN, &id, "Прежний дом").await.unwrap();
    let vera = App::new("Вера", &[&relay]).await;
    let link = home(&phone.view()).unwrap().invite.clone();
    vera.core.join_server(OPEN, &link).await.unwrap();
    vera.until("группа", |view| {
        home(view).is_some_and(|home| home.name == "Прежний дом" && home.channels.len() == 2)
    })
    .await;
    [anna, boris, phone, vera].into_iter().for_each(App::close);
}

/// Прежние сообщения новичок видит, только если так решил владелец, и отдать их может любой.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn newcomers_get_the_past_only_when_the_owner_allows() {
    trace();
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let boris = App::new("Борис", &[&relay]).await;
    let id = anna.core.create_server(OPEN, "Дом").await.unwrap();
    let link = home(&anna.view()).unwrap().invite.clone();
    boris.core.join_server(OPEN, &link).await.unwrap();
    together(&[&anna, &boris]).await;
    let text = channel(&anna, ChannelKind::Text);
    // Больше, чем помещается в одну часть.
    let long = "о".repeat(3000);
    for number in 0..12 {
        say(&anna, &text, &format!("{number}: {long}")).await;
    }
    hears(&boris, &text, &format!("11: {long}")).await;
    say(&boris, &text, "последнее").await;
    hears(&anna, &text, "последнее").await;

    let vera = App::new("Вера", &[&relay]).await;
    vera.core.join_server(OPEN, &link).await.unwrap();
    together(&[&anna, &boris, &vera]).await;
    sleep(Duration::from_secs(2)).await;
    assert!(!heard(&vera, &text, "последнее"), "без разрешения прежнего не отдают");

    assert!(boris.core.share_past(&id, true).is_err(), "решает владелец");
    anna.core.share_past(&id, true).unwrap();
    boris.until("разрешено", |view| home(view).unwrap().past).await;
    // Владельца нет: прежнее отдаёт другой участник.
    let anna = leave(anna).await;
    let gleb = App::new("Глеб", &[&relay]).await;
    gleb.core.join_server(OPEN, &link).await.unwrap();
    for app in [&gleb, &vera] {
        hears(app, &text, "последнее").await;
        hears(app, &text, &format!("0: {long}")).await;
        let page = app.core.history(OPEN, &format!("ch:{text}"), None).unwrap();
        let starts = page.messages.iter().map(|one| match &one.body {
            Body::Text { text } => text.chars().take(2).collect(),
            other => format!("{other:?}"),
        });
        let starts: Vec<String> = starts.collect();
        let numbers = (0..12).map(|number| format!("{number}:").chars().take(2).collect());
        let wanted: Vec<String> = numbers.chain(["по".to_owned()]).collect();
        assert_eq!(starts, wanted, "{}: по порядку и без повторов", app.name);
    }
    drop(anna);
    [boris, vera, gleb].into_iter().for_each(App::close);
}
