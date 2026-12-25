//! Переписка на этом устройстве: у каждого разговора свой файл, куда сообщения только
//! дописываются. Каждая запись запечатана отдельно и привязана к своему месту в файле.

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;

use anyhow::Result;
use p2c_crypto::Sealer;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::files;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: Uuid,
    /// Кто написал; у служебных записей — о ком они.
    pub from: String,
    /// Миллисекунды с 1970 года.
    pub at: i64,
    pub body: Body,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Body {
    Text {
        text: String,
    },
    /// Звонок: `seconds` пусто, если на него не ответили.
    Call {
        mine: bool,
        seconds: Option<u32>,
    },
    /// У собеседника появилось новое устройство.
    NewDevice,
    /// Письмо пришло, но не расшифровалось.
    Unreadable,
}

pub struct History {
    dir: PathBuf,
    sealer: Sealer,
    /// Открытые разговоры: начала записей и уже виденные номера.
    known: HashMap<String, Index>,
}

#[derive(Default)]
struct Index {
    starts: Vec<usize>,
    end: usize,
    ids: HashSet<Uuid>,
}

const HEADER: usize = 4 + 16;

/// Часть разговора и номер её первого сообщения: с нуля начинается сам разговор.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Page {
    pub start: usize,
    pub messages: Vec<Message>,
    /// Свои сообщения этого разговора, которых ещё никто не получил.
    pub waiting: Vec<Uuid>,
}

impl History {
    pub fn new(dir: PathBuf, sealer: Sealer) -> Result<Self> {
        files::folder(&dir)?;
        Ok(Self { dir, sealer, known: HashMap::new() })
    }

    fn path(&self, file: &str) -> PathBuf {
        self.dir.join(format!("{file}.log"))
    }

    fn label(file: &str, number: usize, id: Uuid) -> String {
        format!("history/{file}/{number}/{id}")
    }

    fn index(&mut self, file: &str) -> Result<&mut Index> {
        if !self.known.contains_key(file) {
            let data = files::read(&self.path(file))?.unwrap_or_default();
            let mut index = Index::default();
            while let Some((id, length)) = record(&data[index.end..]) {
                index.ids.insert(id);
                index.starts.push(index.end);
                index.end += HEADER + length;
            }
            self.known.insert(file.to_owned(), index);
        }
        Ok(self.known.get_mut(file).expect("только что вставлен"))
    }

    /// Дописывает сообщение. `false` — такое уже есть: письмо могло прийти дважды.
    pub fn add(&mut self, file: &str, message: &Message) -> Result<bool> {
        let path = self.path(file);
        let index = self.index(file)?;
        if index.ids.contains(&message.id) {
            return Ok(false);
        }
        let (number, end) = (index.starts.len(), index.end);
        let label = Self::label(file, number, message.id);
        let sealed = self.sealer.seal(&label, &serde_json::to_vec(message)?)?;
        let mut bytes = (sealed.len() as u32).to_le_bytes().to_vec();
        bytes.extend_from_slice(message.id.as_bytes());
        bytes.extend_from_slice(&sealed);

        let mut log = files::private(OpenOptions::new().write(true).create(true), &path)?;
        // Если прошлая запись оборвалась на полуслове, её остаток затирается.
        log.set_len(end as u64)?;
        log.seek(SeekFrom::End(0))?;
        log.write_all(&bytes)?;
        log.sync_data()?;

        let index = self.index(file)?;
        index.ids.insert(message.id);
        index.starts.push(end);
        index.end = end + bytes.len();
        Ok(true)
    }

    /// `count` сообщений перед номером `before`; без него — последние.
    pub fn page(&mut self, file: &str, before: Option<usize>, count: usize) -> Result<Page> {
        let data = files::read(&self.path(file))?.unwrap_or_default();
        let sealer = self.sealer.clone();
        let index = self.index(file)?;
        let end = before.unwrap_or(usize::MAX).min(index.starts.len());
        let start = end.saturating_sub(count);
        let mut messages = Vec::with_capacity(end - start);
        for (number, from) in index.starts[..end].iter().enumerate().skip(start) {
            let Some(rest) = data.get(*from..) else { break };
            let Some((id, length)) = record(rest) else { break };
            let sealed = &rest[HEADER..HEADER + length];
            let text = sealer.open(&Self::label(file, number, id), sealed)?;
            messages.push(serde_json::from_slice(&text)?);
        }
        Ok(Page { start, messages, waiting: Vec::new() })
    }

    pub fn forget(&mut self, file: &str) -> Result<()> {
        self.known.remove(file);
        match std::fs::remove_file(self.path(file)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }
}

/// Номер сообщения и длина его шифротекста, если запись уместилась целиком.
fn record(data: &[u8]) -> Option<(Uuid, usize)> {
    let length = u32::from_le_bytes(data.get(..4)?.try_into().ok()?) as usize;
    let id = Uuid::from_slice(data.get(4..HEADER)?).ok()?;
    data.get(HEADER..HEADER + length).map(|_| (id, length))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(number: usize) -> Message {
        let body = Body::Text { text: format!("сообщение {number}") };
        Message { id: Uuid::new_v4(), from: "a".into(), at: number as i64, body }
    }

    fn open(dir: &std::path::Path) -> History {
        History::new(dir.to_owned(), Sealer::new(&[3; 32])).unwrap()
    }

    #[test]
    fn pages_survive_restart_and_repeats_are_dropped() {
        let dir = files::tests::folder();
        let all: Vec<_> = (0..25).map(text).collect();
        let mut history = open(&dir);
        for message in &all {
            assert!(history.add("chat", message).unwrap());
        }
        assert!(!history.add("chat", &all[3]).unwrap());

        let mut history = open(&dir);
        assert!(!history.add("chat", &all[3]).unwrap(), "повтор после перезапуска");
        let last = history.page("chat", None, 10).unwrap();
        assert_eq!((last.start, &last.messages[..]), (15, &all[15..]));
        let first = history.page("chat", Some(last.start), 100).unwrap();
        assert_eq!((first.start, &first.messages[..]), (0, &all[..15]));
        assert!(history.page("other", None, 10).unwrap().messages.is_empty());

        let raw = std::fs::read(dir.join("chat.log")).unwrap();
        let needle = "сообщение".as_bytes();
        assert!(!raw.windows(needle.len()).any(|part| part == needle), "текст лежит открыто");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn torn_record_is_replaced_by_the_next_one() {
        let dir = files::tests::folder();
        let (one, two, three) = (text(1), text(2), text(3));
        let mut history = open(&dir);
        history.add("chat", &one).unwrap();
        history.add("chat", &two).unwrap();
        let path = dir.join("chat.log");
        let whole = std::fs::read(&path).unwrap();
        std::fs::write(&path, &whole[..whole.len() - 5]).unwrap();

        let mut history = open(&dir);
        assert_eq!(history.page("chat", None, 9).unwrap().messages, std::slice::from_ref(&one));
        history.add("chat", &three).unwrap();
        assert_eq!(open(&dir).page("chat", None, 9).unwrap().messages, [one, three]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
