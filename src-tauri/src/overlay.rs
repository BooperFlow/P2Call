//! Оверлей: кто в разговоре и кто говорит — поверх игр и других программ. Включают его в
//! настройках, а пока видно само окно P2Call, он прячется.
//!
//! Нажатия проходят сквозь него. Рисует его каждая система по-своему, а что рисовать, решается
//! здесь.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use p2c_core::{CallView, Corner, Phase, Profile, State};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::app::App;

#[cfg(target_os = "android")]
#[path = "overlay/android.rs"]
mod platform;
#[cfg(target_os = "linux")]
#[path = "overlay/linux.rs"]
mod platform;
#[cfg(any(windows, target_os = "macos"))]
#[path = "overlay/window.rs"]
mod platform;
#[cfg(target_os = "ios")]
#[path = "overlay/none.rs"]
mod platform;

pub use platform::allowed;

/// Больше строк закрыли бы игру.
const ROWS: usize = 8;
/// «Только кто говорит»: замолчавший исчезает не сразу, иначе строки мигали бы на каждом вдохе.
const LINGER: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Scene {
    pub corner: Corner,
    pub paint: Paint,
    pub rows: Vec<Row>,
    /// Сколько человек не поместилось.
    pub more: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Row {
    pub base: String,
    pub id: String,
    pub name: String,
    pub letter: String,
    /// Какой из восьми кружков.
    pub tint: usize,
    /// Когда выбрана аватарка; пусто — её нет.
    pub face: Option<i64>,
    pub muted: bool,
    pub live: bool,
    pub speaking: bool,
}

/// Цвета нынешней темы; их рассказывает главное окно.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Paint {
    pub back: String,
    pub text: String,
    pub ring: String,
    pub icon: String,
    pub letter: String,
    pub faces: Vec<String>,
}

impl Paint {
    /// Из цветов собирается разметка, поэтому ничего, кроме `#rrggbb`, в них быть не может.
    pub fn is_sound(&self) -> bool {
        let hex = |text: &String| {
            text.len() == 7
                && text.starts_with('#')
                && text[1..].bytes().all(|b| b.is_ascii_hexdigit())
        };
        [&self.back, &self.text, &self.ring, &self.icon, &self.letter].into_iter().all(hex)
            && self.faces.len() == 8
            && self.faces.iter().all(hex)
    }
}

impl Default for Paint {
    fn default() -> Self {
        let faces = [
            "#f0b45c", "#8fd3a4", "#a9c1f5", "#f2a59a", "#d7b9ee", "#d9d48a", "#8fd6d6", "#c9ccc4",
        ];
        Self {
            back: "#10241f".into(),
            text: "#ffffff".into(),
            ring: "#5fd39a".into(),
            icon: "#f2a59a".into(),
            letter: "#10241f".into(),
            faces: faces.map(str::to_owned).to_vec(),
        }
    }
}

#[derive(Default)]
struct Overlay {
    call: Option<(Profile, CallView)>,
    speaking: HashSet<String>,
    spoke: HashMap<String, Instant>,
    paint: Option<Paint>,
    shown: Option<Scene>,
}

static OVERLAY: Mutex<Option<Overlay>> = Mutex::new(None);

/// Разговор изменился.
pub fn on_state(app: &App, state: &State) {
    let call = state.call.clone().filter(|call| call.phase != Phase::Calling).and_then(|call| {
        let base = state.bases.iter().find(|base| base.id == call.base)?;
        Some((base.me.clone(), call))
    });
    with(|overlay| {
        if call.is_none() {
            overlay.speaking.clear();
            overlay.spoke.clear();
        }
        overlay.call = call;
    });
    refresh(app);
}

pub fn on_speaking(app: &App, devices: &[String]) {
    with(|overlay| {
        let now = Instant::now();
        for gone in overlay.speaking.iter().filter(|one| !devices.contains(one)) {
            overlay.spoke.insert(gone.clone(), now);
        }
        overlay.speaking = devices.iter().cloned().collect();
    });
    refresh(app);
}

pub fn paint(app: &App, paint: Paint) {
    with(|overlay| overlay.paint = Some(paint));
    refresh(app);
}

/// Что сейчас показано: об этом спрашивает страница оверлея, когда открылась.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn shown() -> Option<Scene> {
    with(|overlay| overlay.shown.clone())
}

/// Показывает оверлей, меняет его или прячет — смотря по разговору, настройкам и окну.
pub fn refresh(app: &App) {
    let options = app.core.settings().overlay;
    let hidden = !options.on || app.core.is_covered() || app.is_visible();
    with(|overlay| {
        let now = Instant::now();
        let recent: HashSet<&str> = overlay
            .spoke
            .iter()
            .filter(|(_, at)| now.duration_since(**at) < LINGER)
            .map(|(device, _)| device.as_str())
            .collect();
        let scene = overlay.call.as_ref().filter(|_| !hidden).and_then(|(me, call)| {
            let (rows, more) = rows(me, call, &overlay.speaking, &recent, options.talking);
            let paint = overlay.paint.clone().unwrap_or_default();
            (!rows.is_empty()).then_some(Scene { corner: options.corner, paint, rows, more })
        });
        if options.talking && scene.is_some() && !recent.is_empty() {
            tauri::async_runtime::spawn(async {
                tokio::time::sleep(LINGER).await;
                if let Some(app) = App::get() {
                    refresh(app);
                }
            });
        }
        overlay.spoke.retain(|_, at| now.duration_since(*at) < LINGER);
        if scene != overlay.shown {
            platform::show(app, scene.clone());
            overlay.shown = scene;
        }
    });
}

fn with<T>(change: impl FnOnce(&mut Overlay) -> T) -> T {
    change(OVERLAY.lock().get_or_insert_default())
}

fn rows(
    me: &Profile,
    call: &CallView,
    speaking: &HashSet<String>,
    recent: &HashSet<&str>,
    talking: bool,
) -> (Vec<Row>, usize) {
    let mine = std::iter::once(("me", me, call.muted, call.stream));
    let others =
        call.people.iter().map(|one| (one.device.as_str(), &one.person, one.muted, one.live));
    let mut all: Vec<Row> = mine
        .chain(others)
        .filter(|(device, ..)| !talking || speaking.contains(*device) || recent.contains(device))
        .map(|(device, person, muted, live)| Row {
            base: call.base.clone(),
            id: person.id.clone(),
            name: person.name.clone(),
            letter: person.name.chars().next().unwrap_or('?').to_uppercase().collect(),
            tint: tint(person),
            face: person.look.face.then_some(person.look.at),
            muted,
            live,
            speaking: speaking.contains(device),
        })
        .collect();
    let more = all.len().saturating_sub(ROWS);
    if more > 0 {
        // Кто говорит, нужен на виду; остальные идут как шли.
        all.sort_by_key(|row| !row.speaking);
        all.truncate(ROWS);
    }
    (all, more)
}

/// Тот же цвет кружка, что и на странице: см. `tintOf` в `faces.js`.
fn tint(person: &Profile) -> usize {
    if let Some(tint) = person.look.tint {
        return usize::from(tint) % 8;
    }
    let sum = person.id.encode_utf16().fold(7, |sum, letter| (sum * 31 + u32::from(letter)) % 9973);
    sum as usize % 6
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(name: &str) -> Profile {
        Profile { id: name.to_lowercase(), name: name.into(), ..Profile::default() }
    }

    fn call(names: &[&str]) -> CallView {
        let people = names
            .iter()
            .map(|name| p2c_core::CallPerson {
                device: format!("d-{name}"),
                person: person(name),
                ..Default::default()
            })
            .collect();
        CallView { people, ..CallView::default() }
    }

    #[test]
    fn only_those_who_speak() {
        let call = call(&["Аня", "борис"]);
        let speaking = HashSet::from(["d-борис".to_owned()]);
        let (all, more) = rows(&person("Я"), &call, &speaking, &HashSet::new(), false);
        assert_eq!(all.iter().map(|row| row.letter.as_str()).collect::<Vec<_>>(), ["Я", "А", "Б"]);
        assert_eq!((more, all[2].speaking, all[1].speaking), (0, true, false));

        let recent = HashSet::from(["me"]);
        let (few, _) = rows(&person("Я"), &call, &speaking, &recent, true);
        assert_eq!(few.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(), ["Я", "борис"]);
        assert!(!few[0].speaking, "замолчавший ещё виден, но уже не подсвечен");
    }

    #[test]
    fn a_crowd_does_not_cover_the_game() {
        let names: Vec<String> = (0..20).map(|number| format!("n{number}")).collect();
        let call = call(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let speaking = HashSet::from(["d-n19".to_owned()]);
        let (few, more) = rows(&person("Я"), &call, &speaking, &HashSet::new(), false);
        assert_eq!((few.len(), more, few[0].name.as_str()), (8, 13, "n19"));
        assert_eq!(few[1].name, "Я");
    }

    #[test]
    fn colours_are_only_colours() {
        assert!(Paint::default().is_sound());
        for bad in ["red", "#12345", "#12345g", "#fff;}*{", "#1234567"] {
            assert!(!Paint { back: bad.into(), ..Paint::default() }.is_sound(), "{bad}");
        }
        assert!(!Paint { faces: vec![], ..Paint::default() }.is_sound());
    }
}
