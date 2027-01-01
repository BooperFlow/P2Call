//! Жизнь без аккаунта: через свои узлы, поднятые здесь же, и через локальную сеть.
//!
//! К чужим узлам эти проверки не обращаются.
#![cfg(not(target_os = "android"))]

mod home;
mod relay;

use std::sync::atomic::Ordering;
use std::time::Duration;

use p2c_core::*;
use tokio::time::sleep;

use home::{App, asks, befriend, folder, left_alone, paused, port, ready, talking, waits};
use relay::Relay;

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
    let theirs = boris.ask().await;
    assert!(theirs.code == ask.code && theirs.came && !ask.came);
    anna.core.answer_meet(&ask.id, true).unwrap();
    sleep(Duration::from_millis(1500)).await;
    assert!(boris.view().chats.is_empty(), "гость ещё не сверил код");
    boris.core.answer_meet(&theirs.id, true).unwrap();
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
    // Сеть моргнула: приглашения теперь закрыты ещё и печатью, о которой договорились при встрече.
    sleep(Duration::from_secs(1)).await;
    anna.core.network_changed();
    boris.core.network_changed();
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
    // Стрим без картинки: слушателю о ней и не говорят, а сжатого видео он не ждёт.
    let stream = |sound: Option<&str>| {
        Some(StreamRequest { sound: sound.map(str::to_owned), ..Default::default() })
    };
    assert!(anna.core.voice().stream(stream(None)).await.is_err(), "стрим ни о чём");
    boris.core.voice().light(true, 100, false);
    anna.core.voice().stream(stream(Some("app:никто"))).await.unwrap();
    boris
        .until_state("стрим звука", |state, _| {
            let one = state.call.as_ref().map(|call| &call.people[0]);
            let key =
                one.filter(|one| one.live && one.only_sound).and_then(|one| one.stream.clone());
            key.is_some_and(|key| key.starts_with('v'))
        })
        .await;
    anna.until_state("слушатель", |state, _| {
        let call = state.call.as_ref();
        call.is_some_and(|call| call.only_sound && call.viewers == 1 && call.sending.is_none())
    })
    .await;
    anna.core.voice().stream(None).await.unwrap();
    boris
        .until_state("конец стрима", |state, _| {
            state.call.as_ref().is_some_and(|call| !call.people[0].live)
        })
        .await;
    anna.core.voice().hang_up().await;
    left_alone(&boris).await;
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
    assert!(anna.core.make_backup("мало", false).await.is_err());
    let file = anna.core.make_backup("надёжный пароль", false).await.unwrap();
    anna.core.backup_saved().unwrap();
    assert!(!anna.view().open.unwrap().unsaved);
    let phone = App::open(folder(), "Анна", &[&relay], port());
    assert!(phone.core.restore_backup(file.clone(), "другой пароль").await.is_err());
    assert_eq!(phone.core.state().stage, Stage::Connect, "неудача ничего не меняет");
    let back = phone.core.restore_backup(file.clone(), "надёжный пароль").await.unwrap();
    assert_eq!(back, Restored { friends: 1, ..Restored::default() });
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

/// Картинка, которую примут за фото.
fn dot() -> Vec<u8> {
    let part = |kind: &[u8], body: &[u8]| {
        [&(body.len() as u32).to_be_bytes()[..], kind, body, &[0; 4]].concat()
    };
    let head = part(b"IHDR", &[0, 0, 0, 9, 0, 0, 0, 9, 8, 2, 0, 0, 0]);
    let body = part(b"IDAT", &[7; 243]);
    [&b"\x89PNG\r\n\x1a\n"[..], &head, &body, &part(b"IEND", b"")].concat()
}

/// Файл с перепиской: на новом устройстве всё стоит по порядку, и новое продолжает старое.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_brings_the_whole_history() {
    let relay = Relay::start().await;
    let mut anna = App::new("Анна", &[&relay]).await;
    let mut boris = App::new("Борис", &[&relay]).await;
    let (anna_id, boris_id) = befriend(&anna, &boris).await;
    anna.say(&boris_id, "раз").await;
    boris.hears(&anna_id, "раз").await;
    boris.say(&anna_id, "два").await;
    anna.hears(&boris_id, "два").await;
    let (to_anna, to_boris) = (format!("dm:{anna_id}"), format!("dm:{boris_id}"));
    boris.core.send_picture(OPEN, &to_anna, "точка.png", dot()).await.unwrap();
    let photo = |app: &App, chat: &str| {
        let all = app.core.history(OPEN, chat, None).unwrap().messages;
        let id = all.iter().find(|m| matches!(m.body, Body::File { .. }))?.id;
        app.core.photo(OPEN, id).ok()
    };
    anna.until("фото", |_| photo(&anna, &to_boris).is_some()).await;

    let friends = anna.core.make_backup("надёжный пароль", false).await.unwrap();
    let file = anna.core.make_backup("надёжный пароль", true).await.unwrap();
    assert!(!file.windows(6).any(|part| part == "два".as_bytes()), "переписка лежит открыто");
    let mut phone = App::open(folder(), "Анна", &[&relay], port());
    assert!(phone.core.restore_backup(file.clone(), "другой пароль").await.is_err());
    let back = phone.core.restore_backup(file.clone(), "надёжный пароль").await.unwrap();
    let count = anna.core.history(OPEN, &to_boris, None).unwrap().messages.len();
    assert_eq!(back, Restored { friends: 1, messages: count, missed: vec![] });
    let seen = |app: &App| app.core.history(OPEN, &to_boris, None).unwrap().messages;
    assert_eq!(seen(&phone), seen(&anna));
    assert_eq!(photo(&phone, &to_boris), photo(&anna, &to_boris));

    phone.until("связь", |view| view.online && !paused(view)).await;
    phone.say(&boris_id, "с нового").await;
    boris.hears(&anna_id, "с нового").await;
    boris.say(&anna_id, "вижу").await;
    phone.hears(&boris_id, "вижу").await;
    // Второй раз тот же файл ничего не добавит и ничего не испортит.
    let again = phone.core.restore_backup(file, "надёжный пароль").await.unwrap();
    assert_eq!((again.friends, again.messages), (1, 0));
    assert_eq!(seen(&phone).len(), count + 2);
    // Прежняя копия без переписки тоже годится.
    phone.core.restore_backup(friends, "надёжный пароль").await.unwrap();
    assert_eq!(seen(&phone).len(), count + 2);
    assert!(phone.core.take_history(OPEN).is_err(), "других своих устройств здесь не бывает");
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

/// Вышедшего ждут: он возвращается сам, звонит заново или узнаёт, что ждать перестали.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_one_who_left_can_come_back() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let mut boris = App::new("Борис", &[&relay]).await;
    let (anna_id, boris_id) = befriend(&anna, &boris).await;
    let invited = |state: &State, _: &BaseView| {
        let away = state.elsewhere.as_ref();
        state.call.is_none() && away.is_some_and(|away| away.invite)
    };
    let together = async |anna: &App, boris: &App| {
        anna.until_state("разговор", |state, _| talking(state)).await;
        boris.until_state("разговор", |state, _| talking(state)).await;
    };
    anna.core.voice().call(OPEN, &boris_id).await.unwrap();
    boris.until_state("вызов", |state, _| state.incoming.is_some()).await;
    boris.core.voice().accept().await.unwrap();
    together(&anna, &boris).await;
    let since = anna.core.state().call.unwrap().since;

    // Вернулся по приглашению, и у оставшегося это тот же разговор.
    boris.core.voice().hang_up().await;
    anna.until_state("ждёт", |state, _| waits(state)).await;
    boris.until_state("приглашение", invited).await;
    assert_eq!(boris.core.state().elsewhere.unwrap().user, Some(anna_id.clone()));
    boris.core.voice().resume(OPEN).await.unwrap();
    together(&anna, &boris).await;
    assert_eq!(anna.core.state().call.unwrap().since, since);

    // Кнопка «Позвонить» тоже возвращает, и звонка у ждущего нет.
    boris.core.voice().hang_up().await;
    boris.until_state("приглашение", invited).await;
    boris.core.voice().call(OPEN, &anna_id).await.unwrap();
    together(&anna, &boris).await;

    // Приложение закрыли и открыли снова: звать продолжают.
    boris.core.voice().hang_up().await;
    anna.until_state("ждёт", |state, _| waits(state)).await;
    let (dir, name, options) = boris.quit().await;
    boris = App::with(dir, &name, options);
    boris.until_state("приглашение после перезапуска", invited).await;
    assert!(boris.core.state().incoming.is_none());

    // Ждать перестали, и возвращаться больше некуда.
    anna.core.voice().hang_up().await;
    boris.until_state("не ждут", |state, _| state.elsewhere.is_none()).await;
    assert!(boris.core.voice().resume(OPEN).await.is_err());
    [anna, boris].into_iter().for_each(App::close);
}

/// Вызов отзвенел, но ответить на него ещё можно.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_waits_after_it_stops_ringing() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let boris = App::new("Борис", &[&relay]).await;
    let (_, boris_id) = befriend(&anna, &boris).await;
    anna.core.voice().call(OPEN, &boris_id).await.unwrap();
    boris.until_state("вызов", |state, _| state.incoming.is_some()).await;
    sleep(Duration::from_secs(40)).await;
    assert!(boris.core.state().incoming.is_some(), "звенеть ещё рано переставать");
    boris
        .until_state("отзвенел", |state, _| {
            state.incoming.is_none() && state.elsewhere.as_ref().is_some_and(|away| away.invite)
        })
        .await;
    anna.until_state("ждёт молча", |state, _| {
        state.call.as_ref().is_some_and(|call| call.phase == Phase::Waiting && call.unanswered())
    })
    .await;
    // Повторы вызова больше не звенят.
    sleep(Duration::from_secs(5)).await;
    assert!(boris.core.state().incoming.is_none());
    boris.core.voice().resume(OPEN).await.unwrap();
    anna.until_state("разговор", |state, _| talking(state)).await;
    boris.until_state("разговор", |state, _| talking(state)).await;
    anna.core.voice().hang_up().await;
    left_alone(&boris).await;
    [anna, boris].into_iter().for_each(App::close);
}

/// У обоих динамический адрес, и он сменился у обоих сразу, прямо посреди разговора.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn both_get_new_addresses_and_keep_in_touch() {
    let relay = Relay::start().await;
    let mut anna = App::new("Анна", &[&relay]).await;
    let mut boris = App::new("Борис", &[&relay]).await;
    let (anna_id, boris_id) = befriend(&anna, &boris).await;
    anna.say(&boris_id, "до").await;
    boris.hears(&anna_id, "до").await;
    anna.core.voice().call(OPEN, &boris_id).await.unwrap();
    boris.until_state("звонок", |state, _| state.incoming.is_some()).await;
    boris.core.voice().accept().await.unwrap();
    let linked = |state: &State, _: &BaseView| talking(state);
    tokio::join!(anna.until_state("разговор", linked), boris.until_state("разговор", linked));

    for round in ["раз", "два"] {
        let started = std::time::Instant::now();
        anna.core.network_changed();
        boris.core.network_changed();
        let (from_anna, from_boris) = (format!("{round}, Анна"), format!("{round}, Борис"));
        anna.say(&boris_id, &from_anna).await;
        boris.say(&anna_id, &from_boris).await;
        boris.hears(&anna_id, &from_anna).await;
        anna.hears(&boris_id, &from_boris).await;
        println!("договорились заново за {:?}", started.elapsed());
        assert!(started.elapsed() < Duration::from_secs(12));
    }
    tokio::join!(anna.until_state("разговор", linked), boris.until_state("разговор", linked));
    anna.core.voice().hang_up().await;
    left_alone(&boris).await;
}

/// Экран узнаёт об ответе сразу: иначе вопрос висел бы, будто кнопка не нажалась.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_about_strangers_reaches_the_screen() {
    let mut anna = App::new("Анна", &[]).await;
    for on in [true, false] {
        // Ждём, пока уляжется всё прежнее.
        while tokio::time::timeout(Duration::from_secs(1), anna.events.recv()).await.is_ok() {}
        anna.core.let_strangers(on).unwrap();
        assert_eq!(anna.core.settings().strangers, Some(on));
        let news = tokio::time::timeout(Duration::from_secs(2), anna.events.recv()).await;
        assert!(matches!(news, Ok(Some(Event::State(_)))), "экран не узнал об ответе");
    }
    anna.close();
}
