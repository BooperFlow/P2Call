//! Аватарки: доходят напрямую и только до знакомых.
#![cfg(not(target_os = "android"))]

mod home;
mod relay;

use std::time::Duration;

use p2c_core::*;
use tokio::time::{sleep, timeout};

use home::{App, befriend};
use relay::Relay;

/// Настоящий заголовок PNG и что-то неповторимое внутри.
fn portrait(mark: u8, size: usize) -> Vec<u8> {
    let mut data =
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x01\0\0\0\x01\0\x08\x02\0\0\0\0\0\0\0".to_vec();
    data.extend((0..size).map(|n| (n % 251) as u8 ^ mark));
    data
}

impl App {
    fn look_of(&self, user: &str) -> Look {
        let state = self.core.state();
        let base = state.bases.iter().find(|base| base.id == OPEN).unwrap();
        base.chats.iter().find(|chat| chat.person.id == user).unwrap().person.look.clone()
    }

    async fn sees(&self, user: &str, wanted: impl Fn(&Look) -> bool) -> Look {
        let wait = async {
            loop {
                let look = self.look_of(user);
                if wanted(&look) {
                    return look;
                }
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(Duration::from_secs(30), wait).await.expect("внешность не дошла")
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn face_reaches_friends_directly() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let boris = App::new("Борис", &[&relay]).await;
    let (anna_id, boris_id) = befriend(&anna, &boris).await;

    // Писем нет, но аватарка всё равно доходит: соединение ради неё откроется само.
    let face = portrait(0, 23_000);
    anna.core.set_face(OPEN, Some(face.clone())).unwrap();
    assert!(boris.sees(&anna_id, |look| look.face).await.face);
    assert!(boris.core.face(OPEN, &anna_id).unwrap() == face, "картинка изменилась");
    assert!(boris.core.face(OPEN, &boris_id).is_err());

    // Лежит запечатанной.
    let stored = std::fs::read_dir(boris.dir.join("faces")).unwrap();
    let stored: Vec<_> = stored.map(|file| std::fs::read(file.unwrap().path()).unwrap()).collect();
    assert_eq!(stored.len(), 1);
    assert!(!stored[0].windows(8).any(|part| part == &face[..8]), "аватарка лежит открыто");

    // Соединение уже есть: перемены видны сразу, а прежняя картинка не копится.
    anna.core.set_look(OPEN, Some(3), " Сплю\n".to_owned()).unwrap();
    let look = boris.sees(&anna_id, |look| look.tint == Some(3)).await;
    assert_eq!((look.about.as_str(), look.face), ("Сплю", true));
    let other = portrait(9, 1000);
    anna.core.set_face(OPEN, Some(other.clone())).unwrap();
    let later = look.at;
    boris.sees(&anna_id, |look| look.at > later).await;
    assert!(boris.core.face(OPEN, &anna_id).unwrap() == other);
    assert_eq!(std::fs::read_dir(boris.dir.join("faces")).unwrap().count(), 1);

    // И в обратную сторону тоже.
    boris.core.set_face(OPEN, Some(face.clone())).unwrap();
    anna.sees(&boris_id, |look| look.face).await;
    assert!(anna.core.face(OPEN, &boris_id).unwrap() == face);

    anna.core.set_face(OPEN, None).unwrap();
    boris.sees(&anna_id, |look| !look.face).await;
    assert!(boris.core.face(OPEN, &anna_id).is_err());

    for bad in [b"<svg/>".to_vec(), portrait(0, 30_000), Vec::new()] {
        assert!(anna.core.set_face(OPEN, Some(bad)).is_err());
    }
    anna.close();
    boris.close();
}

/// Друг был не в сети: увидит, когда вернётся.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn face_waits_for_an_absent_friend() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let boris = App::new("Борис", &[&relay]).await;
    let (anna_id, _) = befriend(&anna, &boris).await;
    let (dir, name, options) = boris.quit().await;
    anna.core.set_face(OPEN, Some(portrait(1, 3000))).unwrap();
    sleep(Duration::from_secs(2)).await;
    let boris = App::with(dir, &name, options);
    boris.sees(&anna_id, |look| look.face).await;
    anna.close();
    boris.close();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn settings_do_not_undo_the_list() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    // Настройки открыли, потом разложили список, потом сохранили то, что было в окошке.
    let opened = anna.core.settings();
    let nav = Nav {
        folded: ["~/people".to_owned()].into(),
        pinned: vec!["~/dm:1".to_owned()],
        quiet: ["key".to_owned()].into(),
    };
    anna.core.set_nav(nav.clone()).unwrap();
    anna.core.set_settings(Settings { notify: false, ..opened }).unwrap();
    let now = anna.core.settings();
    assert_eq!((now.nav, now.notify), (nav, false));
    let many = Nav { pinned: vec![String::new(); 9000], ..Default::default() };
    anna.core.set_nav(many).unwrap();
    assert_eq!(anna.core.settings().nav.pinned.len(), 500);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wallpaper_is_sealed_and_leaves_with_its_design() {
    let relay = Relay::start().await;
    let anna = App::new("Анна", &[&relay]).await;
    let core = &anna.core;
    let count = || std::fs::read_dir(anna.dir.join("walls")).unwrap().count();
    let paper = |id| Paper { kind: "picture".into(), picture: Some(id), ..Default::default() };
    let image = portrait(3, 90_000);
    let abandoned = core.add_wall(&image).unwrap();
    let common = core.add_wall(&image).unwrap();
    assert!(core.wall(abandoned).is_err(), "выбрали и бросили");
    core.set_design(Design { paper: Some(paper(common)), ..Default::default() }).unwrap();
    let own = core.add_wall(&portrait(4, 90_000)).unwrap();
    let papers = [("~/dm:1".to_owned(), paper(own))].into();
    let design = Design { paper: Some(paper(common)), papers, ..Default::default() };
    core.set_design(design.clone()).unwrap();
    assert!(core.wall(common).unwrap() == image && count() == 2);
    for file in std::fs::read_dir(anna.dir.join("walls")).unwrap() {
        let stored = std::fs::read(file.unwrap().path()).unwrap();
        assert!(!stored.windows(4).any(|part| part == b"IHDR"), "картинка лежит открыто");
    }
    // Сохранённые настройки оформления не трогают.
    core.set_settings(Settings::default()).unwrap();
    assert_eq!(core.settings().design, design);
    core.set_design(Design::default()).unwrap();
    assert_eq!(count(), 0);
    assert!(core.add_wall(b"<svg/>").is_err());
}
