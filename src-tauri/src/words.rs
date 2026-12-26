//! Язык того, что говорит сама программа: ошибок, уведомлений, меню у часов.
//!
//! Ключ перевода — русская фраза из кода. Ядро о языках не знает: переводим на выходе из него.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Result, bail};
use parking_lot::RwLock;

const TABLES: [(&str, &str); 7] = [
    ("en", include_str!("../words/en.json")),
    ("uk", include_str!("../words/uk.json")),
    ("be", include_str!("../words/be.json")),
    ("pl", include_str!("../words/pl.json")),
    ("de", include_str!("../words/de.json")),
    ("fr", include_str!("../words/fr.json")),
    ("it", include_str!("../words/it.json")),
];
const RUSSIAN: &str = "ru";

#[derive(Default)]
struct Words {
    /// Пусто — человек ещё не выбирал, и язык подскажет страница.
    language: Option<&'static str>,
    exact: HashMap<String, String>,
    /// Фразы с подстановками: куски между ними и перевод.
    patterns: Vec<(Vec<String>, String)>,
}

static WORDS: RwLock<Option<Words>> = RwLock::new(None);
static PLACE: OnceLock<PathBuf> = OnceLock::new();

/// Читает выбор человека. У тех, кто пользовался приложением до переводов, остаётся русский.
pub fn start(dir: &Path) {
    let place = PLACE.get_or_init(|| dir.join("language"));
    let chosen = match std::fs::read_to_string(place) {
        Ok(text) => known(text.trim()),
        Err(_) if dir.join("history").exists() => {
            let _ = std::fs::write(place, RUSSIAN);
            Some(RUSSIAN)
        }
        Err(_) => None,
    };
    *WORDS.write() = Some(read(chosen));
}

fn known(language: &str) -> Option<&'static str> {
    let mut all = TABLES.iter().map(|(name, _)| *name).chain([RUSSIAN]);
    all.find(|name| *name == language)
}

fn read(language: Option<&'static str>) -> Words {
    let table = TABLES.iter().find(|(name, _)| Some(*name) == language);
    let table: HashMap<String, String> =
        table.and_then(|(_, text)| serde_json::from_str(text).ok()).unwrap_or_default();
    let (patterns, exact): (Vec<_>, Vec<_>) =
        table.into_iter().partition(|(key, _)| key.contains("{0}"));
    let mut patterns: Vec<_> = patterns.into_iter().map(|(key, to)| (split(&key), to)).collect();
    // Из подходящих фраз верна самая подробная.
    patterns.sort_by_key(|(parts, _)| {
        std::cmp::Reverse((parts.iter().map(String::len).sum::<usize>(), parts.clone()))
    });
    Words { language, exact: exact.into_iter().collect(), patterns }
}

/// «Экран {0}, {1}» → «Экран », «, », «».
fn split(key: &str) -> Vec<String> {
    let mut rest = key.to_owned();
    let mut parts = Vec::new();
    while let Some((before, after)) = rest.split_once(&format!("{{{}}}", parts.len())) {
        let after = after.to_owned();
        parts.push(before.to_owned());
        rest = after;
    }
    parts.push(rest);
    parts
}

pub fn language() -> Option<&'static str> {
    WORDS.read().as_ref().and_then(|words| words.language)
}

pub fn choose(language: &str) -> Result<()> {
    let Some(language) = known(language) else { bail!("Такого языка нет") };
    if let Some(place) = PLACE.get() {
        std::fs::write(place, language)?;
    }
    *WORDS.write() = Some(read(Some(language)));
    Ok(())
}

/// Перевод фразы программы. Незнакомая остаётся как есть.
pub fn say(text: &str) -> String {
    WORDS.read().as_ref().map_or_else(|| text.to_owned(), |words| words.say(text))
}

impl Words {
    fn say(&self, text: &str) -> String {
        if self.exact.is_empty() {
            return text.to_owned();
        }
        if let Some(found) = self.exact.get(text) {
            return found.clone();
        }
        for (parts, to) in &self.patterns {
            if let Some(got) = fit(text, parts) {
                let mut said = to.clone();
                for (index, one) in got.iter().enumerate() {
                    // Подставленное бывает и своей же фразой: «не вышло: нет связи».
                    let one = self.exact.get(*one).map_or(*one, String::as_str);
                    said = said.replacen(&format!("{{{index}}}"), one, 1);
                }
                return said;
            }
        }
        // «Медиасервер не подошёл: медиасервер не отвечает».
        match text.split_once(": ") {
            Some((head, tail)) => format!("{}: {}", self.say(head), self.say(tail)),
            None => text.to_owned(),
        }
    }
}

/// Что стоит на местах подстановок, если фраза подходит.
fn fit<'a>(text: &'a str, parts: &[String]) -> Option<Vec<&'a str>> {
    let (first, rest) = parts.split_first()?;
    let mut text = text.strip_prefix(first.as_str())?;
    let mut got = Vec::new();
    for (index, part) in rest.iter().enumerate() {
        let last = index + 1 == rest.len();
        let at =
            if last { text.strip_suffix(part.as_str())?.len() } else { text.find(part.as_str())? };
        got.push(&text[..at]);
        text = &text[at + part.len()..];
    }
    Some(got)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrases_are_found_whole_by_pattern_and_by_parts() {
        let words = read(Some("en"));
        assert_eq!(words.say("Пропущенный звонок"), "Missed call");
        assert_eq!(words.say("Экран 2, 1920×1080"), "Screen 2, 1920×1080");
        assert_eq!(words.say("Экран 1, 1920×1080, основной"), "Screen 1, 1920×1080, main");
        assert_eq!(words.say("что-то своё"), "что-то своё");
        let both = words.say("Медиасервер не подошёл: медиасервер не отвечает");
        assert!(!both.chars().any(|c| ('а'..='я').contains(&c)), "{both}");
        // Имя файла — не фраза программы, даже если в нём скобки.
        assert_eq!(words.say("Файл {1}.txt"), "File {1}.txt");
        assert_eq!(read(Some("ru")).say("Пропущенный звонок"), "Пропущенный звонок");
    }

    #[test]
    fn every_language_has_every_phrase() {
        let table = |text| serde_json::from_str::<HashMap<String, String>>(text).unwrap();
        let first = table(TABLES[0].1);
        for (language, text) in TABLES {
            let words = table(text);
            assert_eq!(words.len(), first.len(), "{language}");
            for (key, to) in &words {
                assert!(first.contains_key(key), "{language}: лишнее «{key}»");
                assert!(!to.trim().is_empty(), "{language}: пусто «{key}»");
                let holes = |text: &str| {
                    (0..9).filter(|n| text.contains(&format!("{{{n}}}"))).collect::<Vec<_>>()
                };
                assert_eq!(holes(key), holes(to), "{language}: «{key}»");
            }
        }
    }
}
