//! Переписка на этом устройстве: у каждого разговора свой файл, куда сообщения только
//! дописываются. Каждая запись запечатана отдельно и привязана к своему месту в файле.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;

use anyhow::Result;
use p2c_crypto::Sealer;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::files;
use crate::model::FileView;
use crate::shelf::FileCard;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: Uuid,
    /// Кто написал; у служебных записей — о ком они.
    pub from: String,
    /// Миллисекунды с 1970 года.
    pub at: i64,
    pub body: Body,
    /// Написано на другом своём устройстве, а сюда дошло не сразу.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub late: bool,
    /// Когда сообщение удалится само.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
}

impl Message {
    pub fn new(id: Uuid, from: impl Into<String>, at: i64, body: Body) -> Self {
        Self { id, from: from.into(), at, body, late: false, until: None }
    }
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
    /// Фото или файл; `device` — устройство, у которого его просить.
    File {
        file: FileCard,
        device: String,
    },
    /// Выбран срок, после которого сообщения удаляются; ноль — хранить всегда.
    Timer {
        seconds: u32,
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
    /// Записи в том порядке, в каком их читают.
    order: Vec<Entry>,
}

struct Entry {
    number: usize,
    at: i64,
    late: bool,
}

impl Index {
    /// Ставит запись на её место. `false` — оно не последнее.
    ///
    /// Сообщения идут в том порядке, в каком пришли: часы собеседника могут врать, и по ним ответ
    /// оказался бы выше вопроса. По времени встаёт только своё, догнавшее нас с другого устройства.
    fn put(&mut self, entry: Entry) -> bool {
        let after = |known: &Entry| known.at > entry.at && (known.late || entry.late);
        let place = self.order.iter().rposition(|known| !after(known)).map_or(0, |last| last + 1);
        let last = place == self.order.len();
        self.order.insert(place, entry);
        last
    }
}

/// Что стало с сообщением.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Added {
    Last,
    /// Встало выше тех, что уже были.
    Between,
    /// Такое уже есть: письмо могло прийти дважды.
    Repeat,
}

const HEADER: usize = 4 + 16;

/// Часть разговора и номер её первого сообщения: с нуля начинается сам разговор.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Page {
    pub start: usize,
    pub messages: Vec<Message>,
    /// Свои сообщения этого разговора, которых ещё никто не получил.
    pub waiting: Vec<Uuid>,
    /// Что с файлами из этих сообщений.
    pub files: BTreeMap<Uuid, FileView>,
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
                let number = index.starts.len();
                let sealed = &data[index.end + HEADER..][..length];
                let text = self.sealer.open(&Self::label(file, number, id), sealed).ok();
                let known = text.and_then(|text| serde_json::from_slice::<Message>(&text).ok());
                // Повреждённая запись остаётся там, где лежит: о ней скажут, когда до неё дойдут.
                let (at, late) = known.map_or((i64::MIN, false), |known| (known.at, known.late));
                index.put(Entry { number, at, late });
                index.ids.insert(id);
                index.starts.push(index.end);
                index.end += HEADER + length;
            }
            self.known.insert(file.to_owned(), index);
        }
        Ok(self.known.get_mut(file).expect("только что вставлен"))
    }

    pub fn add(&mut self, file: &str, message: &Message) -> Result<Added> {
        let path = self.path(file);
        let index = self.index(file)?;
        if index.ids.contains(&message.id) {
            return Ok(Added::Repeat);
        }
        let (number, end) = (index.starts.len(), index.end);
        let label = Self::label(file, number, message.id);
        let sealed = self.sealer.seal(&label, &serde_json::to_vec(message)?)?;
        let mut bytes = Vec::new();
        write_record(&mut bytes, message.id, &sealed);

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
        let last = index.put(Entry { number, at: message.at, late: message.late });
        Ok(if last { Added::Last } else { Added::Between })
    }

    /// `count` сообщений перед номером `before`; без него — последние.
    pub fn page(&mut self, file: &str, before: Option<usize>, count: usize) -> Result<Page> {
        let data = files::read(&self.path(file))?.unwrap_or_default();
        let sealer = self.sealer.clone();
        let index = self.index(file)?;
        let end = before.unwrap_or(usize::MAX).min(index.order.len());
        let start = end.saturating_sub(count);
        let mut messages = Vec::with_capacity(end - start);
        for Entry { number, .. } in &index.order[start..end] {
            let Some(rest) = data.get(index.starts[*number]..) else { break };
            let Some((id, length)) = record(rest) else { break };
            let sealed = &rest[HEADER..HEADER + length];
            let text = sealer.open(&Self::label(file, *number, id), sealed)?;
            messages.push(serde_json::from_slice(&text)?);
        }
        Ok(Page { start, messages, waiting: Vec::new(), files: BTreeMap::new() })
    }

    /// Удаляет сообщения, у которых вышел срок. Возвращает их и время, когда истечёт следующее.
    ///
    /// Место записи — часть её печати, поэтому оставшиеся запечатываются заново в новый файл, и
    /// он разом занимает место прежнего.
    pub fn sweep(&mut self, file: &str, now: i64) -> Result<(Vec<Uuid>, Option<i64>)> {
        let path = self.path(file);
        let data = files::read(&path)?.unwrap_or_default();
        let (mut fresh, mut gone, mut next) = (Vec::with_capacity(data.len()), Vec::new(), None);
        let (mut place, mut old, mut new) = (0, 0, 0);
        while let Some((id, length)) = record(&data[place..]) {
            let sealed = &data[place + HEADER..][..length];
            let text = self.sealer.open(&Self::label(file, old, id), sealed).ok();
            let until =
                text.as_ref().and_then(|t| serde_json::from_slice::<Message>(t).ok()?.until);
            (place, old) = (place + HEADER + length, old + 1);
            if until.is_some_and(|until| until <= now) {
                gone.push(id);
                continue;
            }
            next = next.into_iter().chain(until).min();
            // Повреждённая запись такой и останется.
            let sealed = match text {
                Some(text) => self.sealer.seal(&Self::label(file, new, id), &text)?,
                None => sealed.to_vec(),
            };
            new += 1;
            write_record(&mut fresh, id, &sealed);
        }
        if !gone.is_empty() {
            files::write(&path, &fresh)?;
            self.known.remove(file);
        }
        Ok((gone, next))
    }

    pub fn forget(&mut self, file: &str) -> Result<()> {
        self.known.remove(file);
        match std::fs::remove_file(self.path(file)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }
}

fn write_record(log: &mut Vec<u8>, id: Uuid, sealed: &[u8]) {
    log.extend_from_slice(&(sealed.len() as u32).to_le_bytes());
    log.extend_from_slice(id.as_bytes());
    log.extend_from_slice(sealed);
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
        Message::new(Uuid::new_v4(), "a", number as i64, body)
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
            assert_eq!(history.add("chat", message).unwrap(), Added::Last);
        }
        assert_eq!(history.add("chat", &all[3]).unwrap(), Added::Repeat);

        let mut history = open(&dir);
        let again = history.add("chat", &all[3]).unwrap();
        assert_eq!(again, Added::Repeat, "повтор после перезапуска");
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
    fn own_late_messages_stand_where_they_were_written() {
        let dir = files::tests::folder();
        let mut history = open(&dir);
        let late = |number| Message { late: true, ..text(number) };
        // У собеседника спешат или отстают часы: на порядок это не влияет.
        let (one, two, three, slow) = (text(10), text(30), text(50), text(5));
        // Догнало с другого устройства — и ответ на него, который пришёл ещё позже.
        let (own, last, answer) = (late(20), late(70), text(60));
        let all = [&one, &two, &three, &slow, &own, &last, &answer];
        let added = all.map(|message| history.add("chat", message).unwrap());
        assert_eq!(added[..4], [Added::Last; 4]);
        assert_eq!(added[4..], [Added::Last, Added::Last, Added::Between]);

        let seen = history.page("chat", None, 99).unwrap().messages;
        let order: Vec<i64> = seen.iter().map(|message| message.at).collect();
        assert_eq!(order, [10, 30, 50, 5, 20, 60, 70]);
        assert_eq!(open(&dir).page("chat", None, 99).unwrap().messages, seen);
        let part = history.page("chat", Some(6), 2).unwrap();
        assert_eq!((part.start, &part.messages[..]), (4, &seen[4..6]));

        assert_eq!(history.add("chat", &late(1)).unwrap(), Added::Between);
        assert_eq!(history.page("chat", None, 99).unwrap().messages[0].at, 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn expired_messages_leave_no_trace() {
        let dir = files::tests::folder();
        let mut history = open(&dir);
        let until = |number, until| Message { until: Some(until), ..text(number) };
        let all = [text(1), until(2, 100), text(3), until(4, 300), until(5, 100)];
        for message in &all {
            history.add("chat", message).unwrap();
        }
        let before = std::fs::read(dir.join("chat.log")).unwrap().len();
        assert_eq!(history.sweep("chat", 99).unwrap(), (vec![], Some(100)));
        assert_eq!(history.sweep("chat", 100).unwrap(), (vec![all[1].id, all[4].id], Some(300)));
        assert!(std::fs::read(dir.join("chat.log")).unwrap().len() < before * 2 / 3);

        let left = [&all[0], &all[2], &all[3]].map(Clone::clone);
        assert_eq!(history.page("chat", None, 9).unwrap().messages, left);
        let last = text(6);
        history.add("chat", &last).unwrap();
        let mut history = open(&dir);
        let seen = history.page("chat", None, 9).unwrap().messages;
        assert_eq!((&seen[..3], &seen[3]), (&left[..], &last));
        assert_eq!(history.sweep("chat", 500).unwrap(), (vec![all[3].id], None));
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
