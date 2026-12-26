//! Фото, файлы и автоудаление: через свой узел, поднятый здесь же.
#![cfg(not(target_os = "android"))]

mod home;
mod relay;

use std::path::Path;
use std::time::Duration;

use p2c_core::*;
use tokio::time::{Instant, sleep, timeout};
use uuid::Uuid;

use home::{App, befriend};
use relay::Relay;

/// Картинка в один цвет: настоящий PNG, но без сжатия, чтобы был побольше.
fn png(width: u32, height: u32) -> Vec<u8> {
    let head = [&width.to_be_bytes()[..], &height.to_be_bytes(), &[8, 2, 0, 0, 0]].concat();
    let points: Vec<u8> = (0..width * height * 3).map(|n| (n % 251) as u8).collect();
    let parts = [chunk(b"IHDR", &head), chunk(b"IDAT", &points), chunk(b"IEND", b"")];
    [&b"\x89PNG\r\n\x1a\n"[..], &parts.concat()].concat()
}

fn chunk(kind: &[u8], body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32).to_be_bytes()[..], kind, body, &[0; 4]].concat()
}

fn big_file(path: &Path, size: usize) -> Vec<u8> {
    let data: Vec<u8> = (0..size).map(|n| (n ^ (n >> 9) ^ (n >> 17)) as u8).collect();
    std::fs::write(path, &data).unwrap();
    data
}

impl App {
    /// Ждёт сообщение с файлом.
    async fn gets(&mut self) -> (Uuid, FileCard) {
        let wait = async {
            loop {
                if let Event::Message { message, .. } = self.events.recv().await.unwrap()
                    && let Body::File { file, .. } = message.body
                {
                    return (message.id, file);
                }
            }
        };
        timeout(Duration::from_secs(45), wait).await.expect("файл не пришёл")
    }

    async fn phase(&mut self, file: Uuid, wanted: impl Fn(&FileView) -> bool) -> FileView {
        let wait = async {
            loop {
                if let Event::File { id, file: view, .. } = self.events.recv().await.unwrap()
                    && id == file
                    && wanted(&view)
                {
                    return view;
                }
            }
        };
        timeout(Duration::from_secs(45), wait).await.expect("файл застрял")
    }

    async fn send_file(&self, to: &str, path: &Path) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let picked = vec![(path.to_string_lossy().into_owned(), name)];
        self.core.send_files(OPEN, &format!("dm:{to}"), picked).await.unwrap();
    }

    fn page(&self, with: &str) -> Page {
        self.core.history(OPEN, &format!("dm:{with}"), None).unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn photos_and_files_arrive_whole() {
    let relay = Relay::start().await;
    let mut anna = App::new("Анна", &[&relay]).await;
    let mut boris = App::new("Борис", &[&relay]).await;
    let (anna_id, boris_id) = befriend(&anna, &boris).await;

    // Фото приходит само и точь-в-точь таким, каким было.
    let photo = png(640, 480);
    let chat = format!("dm:{boris_id}");
    // Место съёмки остаётся у отправителя, а сама картинка не меняется.
    let mut shot = photo.clone();
    shot.splice(33..33, chunk(b"eXIf", b"55.7558N 37.6173E"));
    anna.core.send_picture(OPEN, &chat, "снимок.png", shot).await.unwrap();
    let (id, card) = boris.gets().await;
    assert_eq!((card.photo, card.size), (Some([640, 480]), photo.len() as u64));
    boris.phase(id, |view| view.phase == FilePhase::Here).await;
    assert!(boris.core.photo(OPEN, id).unwrap() == photo, "фото изменилось");
    assert!(anna.core.photo(OPEN, id).unwrap() == photo);
    let copy = boris.dir.join("копия.png");
    boris.core.save_file(OPEN, id, copy.to_string_lossy().into_owned()).await.unwrap();
    assert!(std::fs::read(&copy).unwrap() == photo);
    let stored = std::fs::read_dir(boris.dir.join("photos")).unwrap().next().unwrap().unwrap();
    let stored = std::fs::read(stored.path()).unwrap();
    assert!(!stored.windows(8).any(|part| part == &photo[..8]), "фото лежит открыто");

    // Файл ждёт, пока его попросят, и показывает скорость. В дороге можно остановиться.
    let source = anna.dir.join("архив.bin");
    let data = big_file(&source, 40_000_003);
    anna.send_file(&boris_id, &source).await;
    let (id, card) = boris.gets().await;
    assert_eq!((card.name.as_str(), card.photo), ("архив.bin", None));
    assert_eq!(boris.page(&anna_id).files[&id].phase, FilePhase::Offered);
    let place = boris.dir.join("получено.bin");
    let started = Instant::now();
    boris.core.save_file(OPEN, id, place.to_string_lossy().into_owned()).await.unwrap();
    let view = boris.phase(id, |view| view.done > 5_000_000).await;
    assert!(view.speed > 0 && view.phase == FilePhase::Loading, "{view:?}");
    let giving = anna.phase(id, |view| view.giving.is_some_and(|giving| giving.speed > 0)).await;
    assert!(giving.giving.unwrap().done > 0);
    boris.core.pause_file(OPEN, id).unwrap();
    boris.phase(id, |view| view.phase == FilePhase::Paused).await;
    assert!(!place.exists(), "недокачанный файл выглядит готовым");

    // Приложение закрыли, а потом продолжили с того же места.
    let boris = boris.quit().await;
    let mut boris = App::with(boris.0, &boris.1, boris.2);
    assert_eq!(boris.page(&anna_id).files[&id].phase, FilePhase::Paused);
    assert!(boris.core.resume_file(OPEN, id).unwrap());
    let view = boris.phase(id, |view| view.phase == FilePhase::Loading).await;
    assert!(view.done > 1_000_000, "начали с начала: {view:?}");
    let view = boris.phase(id, |view| view.phase == FilePhase::Here).await;
    assert!(view.saved);
    println!("40 МБ за {:?}, с остановкой и перезапуском", started.elapsed());
    assert!(std::fs::read(&place).unwrap() == data, "файл испорчен");

    // Файл, который изменили после отправки, другим не подсовываем.
    let changing = anna.dir.join("черновик.txt");
    std::fs::write(&changing, "первый").unwrap();
    anna.send_file(&boris_id, &changing).await;
    let (id, _) = boris.gets().await;
    std::fs::write(&changing, "второй, подлиннее").unwrap();
    let place = boris.dir.join("черновик.txt").to_string_lossy().into_owned();
    boris.core.save_file(OPEN, id, place).await.unwrap();
    boris.phase(id, |view| view.phase == FilePhase::Lost).await;

    // Пустой файл — тоже файл.
    let empty = anna.dir.join("пусто");
    std::fs::write(&empty, "").unwrap();
    anna.send_file(&boris_id, &empty).await;
    let (id, _) = boris.gets().await;
    let place = boris.dir.join("пусто");
    boris.core.save_file(OPEN, id, place.to_string_lossy().into_owned()).await.unwrap();
    boris.phase(id, |view| view.phase == FilePhase::Here).await;
    assert_eq!(std::fs::read(place).unwrap(), b"");
    [anna, boris].into_iter().for_each(App::close);
}

/// Кусок MP4: длина, имя и содержимое.
fn part(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32 + 8).to_be_bytes()[..], kind, body].concat()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_film_arrives_without_the_place_and_an_odd_one_only_by_consent() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let mut boris = App::new("Борис", &[&relay]).await;
    let (_, boris_id) = befriend(&anna, &boris).await;
    let film = |kind| {
        let place = part(b"udta", &part(b"\xa9xyz", b"+55.75+037.61/"));
        let inside = [part(kind, &[0; 20]), place].concat();
        [part(b"ftyp", b"isom\0\0\0\0"), part(b"moov", &inside), part(b"mdat", b"picture")].concat()
    };
    let (good, odd) = (anna.dir.join("good.mp4"), anna.dir.join("odd.mp4"));
    std::fs::write(&good, film(b"mvhd")).unwrap();
    std::fs::write(&odd, film(b"cmov")).unwrap();
    let got = async |boris: &mut App, wait: &str| {
        let (id, file) = boris.gets().await;
        assert_eq!(file.name, wait);
        let to = boris.dir.join(wait);
        boris.core.save_file(OPEN, id, to.to_string_lossy().into_owned()).await.unwrap();
        boris.phase(id, |view| view.phase == FilePhase::Here).await;
        std::fs::read(to).unwrap()
    };
    let has = |data: &[u8]| data.windows(6).any(|part| part == b"+55.75");
    anna.send_file(&boris_id, &good).await;
    let clean = got(&mut boris, "good.mp4").await;
    assert!(!has(&clean) && clean.ends_with(b"picture") && clean.len() == film(b"mvhd").len());
    assert!(has(&std::fs::read(&good).unwrap()), "свой файл менять нельзя");

    let chat = format!("dm:{boris_id}");
    let pick = || vec![(odd.to_string_lossy().into_owned(), "odd.mp4".to_owned())];
    let send = async || anna.core.send_files(OPEN, &chat, pick()).await.unwrap();
    assert_eq!(send().await, ["odd.mp4"]);
    anna.core.send_raw(OPEN, &chat, false).await.unwrap();
    anna.core.send_raw(OPEN, &chat, true).await.unwrap();
    assert_eq!(anna.page(&boris_id).messages.len(), 1, "от отправки отказались");
    send().await;
    anna.core.send_raw(OPEN, &chat, true).await.unwrap();
    assert!(got(&mut boris, "odd.mp4").await == film(b"cmov"));
    [anna, boris].into_iter().for_each(App::close);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn messages_disappear_on_both_sides() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let mut boris = App::new("Борис", &[&relay]).await;
    let (anna_id, boris_id) = befriend(&anna, &boris).await;
    let chat = format!("dm:{boris_id}");

    anna.say(&boris_id, "останется").await;
    boris.hears(&anna_id, "останется").await;
    assert!(anna.core.set_timer(OPEN, &chat, 3).await.is_err());
    anna.core.set_timer(OPEN, &chat, 10).await.unwrap();
    boris.until("срок известен обоим", |view| view.chats[0].timer == 10).await;
    boris.say(&anna_id, "исчезнет").await;
    anna.core.send_picture(OPEN, &chat, "тайна.png", png(50, 50)).await.unwrap();
    let (id, _) = boris.gets().await;
    boris.phase(id, |view| view.phase == FilePhase::Here).await;
    // Срок и сообщение без срока остаются, остальное пропадает у обоих.
    assert_eq!(boris.page(&anna_id).messages.len(), 4);
    let (anna_dir, name, options) = anna.quit().await;
    sleep(Duration::from_secs(11)).await;
    assert_eq!(boris.page(&anna_id).messages.len(), 2);
    assert!(boris.core.photo(OPEN, id).is_err());
    let files = |dir: &Path| std::fs::read_dir(dir.join("photos")).unwrap().count();
    assert_eq!(files(&boris.dir), 0);
    // Выключенное устройство удаляет просроченное, как только включится.
    assert_eq!(files(&anna_dir), 1);
    let anna = App::with(anna_dir, &name, options);
    sleep(Duration::from_millis(1500)).await;
    assert_eq!(anna.page(&boris_id).messages.len(), 2);
    assert_eq!(files(&anna.dir), 0);

    anna.core.set_timer(OPEN, &chat, 0).await.unwrap();
    boris.until("автоудаление выключено", |view| view.chats[0].timer == 0).await;
    boris.say(&anna_id, "снова навсегда").await;
    assert!(boris.page(&anna_id).messages.last().unwrap().until.is_none());
    [anna, boris].into_iter().for_each(App::close);
}

/// Номер файла знать мало: отдаём его только тому, кому отправили.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn file_is_given_only_to_its_addressee() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let mut boris = App::new("Борис", &[&relay]).await;
    let vera = App::new("Вера", &[&relay]).await;
    let (_, boris_id) = befriend(&anna, &boris).await;
    let (_, vera_id) = befriend(&anna, &vera).await;
    let path = anna.dir.join("договор.txt");
    big_file(&path, 5000);
    anna.send_file(&boris_id, &path).await;
    let (id, _) = boris.gets().await;
    assert!(anna.core.gives(OPEN, &boris_id, id));
    assert!(!anna.core.gives(OPEN, &vera_id, id), "друг, но файл не ему");
    assert!(!anna.core.gives(OPEN, "stranger", id));
    assert!(!anna.core.gives(OPEN, &boris_id, Uuid::new_v4()));
    std::fs::write(&path, "другое").unwrap();
    assert!(!anna.core.gives(OPEN, &boris_id, id), "файл подменили после отправки");
    anna.close();
    boris.close();
    vera.close();
}
