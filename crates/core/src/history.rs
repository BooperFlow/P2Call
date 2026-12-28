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
    /// Когда текст исправили.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited: Option<i64>,
}

impl Message {
    pub fn new(id: Uuid, from: impl Into<String>, at: i64, body: Body) -> Self {
        Self { id, from: from.into(), at, body, late: false, until: None, edited: None }
    }

    /// То, что человек написал сам: его можно удалить.
    pub fn is_written(&self) -> bool {
        matches!(self.body, Body::Text { .. } | Body::File { .. } | Body::Unreadable)
    }

    /// Пометка вместо сообщения: в переписке её не видно.
    fn is_stub(&self) -> bool {
        matches!(self.body, Body::Gone | Body::Early { .. })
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
    /// Сообщение удалили, и вернуться ему нельзя. `from` — чьё оно; пусто — чьё угодно.
    Gone,
    /// Правка обогнала само сообщение. `from` — кто её прислал.
    Early {
        text: String,
    },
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
    /// Какая по счёту запись у сообщения.
    ids: HashMap<Uuid, usize>,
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
                let stub = known.as_ref().is_some_and(Message::is_stub);
                let (at, late) = known.map_or((i64::MIN, false), |known| (known.at, known.late));
                if !stub {
                    index.put(Entry { number, at, late });
                }
                index.ids.insert(id, number);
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
        if index.ids.contains_key(&message.id) {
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
        index.ids.insert(message.id, number);
        index.starts.push(end);
        index.end = end + bytes.len();
        let entry = Entry { number, at: message.at, late: message.late };
        let last = message.is_stub() || index.put(entry);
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

    fn find(&mut self, file: &str, id: Uuid) -> Result<Option<Message>> {
        let index = self.index(file)?;
        let Some(number) = index.ids.get(&id).copied() else { return Ok(None) };
        let start = index.starts[number];
        let data = files::read(&self.path(file))?.unwrap_or_default();
        let Some((_, length)) = data.get(start..).and_then(record) else { return Ok(None) };
        let sealed = &data[start + HEADER..][..length];
        let text = self.sealer.open(&Self::label(file, number, id), sealed)?;
        Ok(Some(serde_json::from_slice(&text)?))
    }

    /// Сообщение, если оно есть и его не удалили.
    pub fn get(&mut self, file: &str, id: Uuid) -> Result<Option<Message>> {
        Ok(self.find(file, id)?.filter(|message| !message.is_stub()))
    }

    /// Правит или удаляет сообщение; удалённое стирается с диска. `by` — кто просит; пусто — тот,
    /// кому можно удалить любое. Возвращает сообщение после правки, а удалённое — каким оно было.
    pub fn change(
        &mut self,
        file: &str,
        id: Uuid,
        by: &str,
        at: i64,
        text: Option<&str>,
    ) -> Result<Option<Message>> {
        let stub = |from: &str, at| match text {
            Some(text) => {
                let body = Body::Early { text: text.to_owned() };
                Message { edited: Some(at), ..Message::new(id, from, at, body) }
            }
            None => Message::new(id, from, at, Body::Gone),
        };
        let Some(known) = self.find(file, id)? else {
            // Сообщение ещё в пути: правка дождётся его.
            self.add(file, &stub(by, at))?;
            return Ok(None);
        };
        let stale = known.edited.is_some_and(|edited| edited >= at);
        let own = known.from == by;
        let (fresh, answer) = match (&known.body, text) {
            (Body::Gone, _) => return Ok(None),
            (Body::Early { .. }, None) if own || by.is_empty() => (stub(by, at), None),
            (Body::Early { .. }, Some(_)) if own && !stale => (stub(by, at), None),
            (Body::Text { .. }, Some(text)) if own && !stale => {
                let body = Body::Text { text: text.to_owned() };
                let fresh = Message { body, edited: Some(at), ..known };
                (fresh.clone(), Some(fresh))
            }
            (_, None) if known.is_written() && (own || by.is_empty()) => {
                (stub(&known.from, known.at), Some(known))
            }
            _ => return Ok(None),
        };
        self.rewrite(file, |one, _| if one == id { Fate::Put(&fresh) } else { Fate::Keep })?;
        Ok(answer)
    }

    /// Правка могла прийти раньше сообщения. Возвращает его уже исправленным или ничего, если его
    /// успели удалить.
    pub fn settle(&mut self, file: &str, message: Message) -> Result<Option<Message>> {
        if !self.index(file)?.ids.contains_key(&message.id) {
            return Ok(Some(message));
        }
        let Some(stub) = self.find(file, message.id)?.filter(Message::is_stub) else {
            return Ok(Some(message));
        };
        let own = stub.from == message.from;
        if stub.body == Body::Gone && (own || stub.from.is_empty()) {
            return Ok(None);
        }
        // Чужое сообщение правкой не занять: такая пометка просто выбрасывается.
        self.rewrite(file, |one, _| if one == message.id { Fate::Drop } else { Fate::Keep })?;
        Ok(Some(match (stub.body, &message.body) {
            (Body::Early { text }, Body::Text { .. }) if own => {
                Message { body: Body::Text { text }, edited: stub.edited, ..message }
            }
            _ => message,
        }))
    }

    /// Удаляет сообщения, у которых вышел срок. Возвращает их и время, когда истечёт следующее.
    pub fn sweep(&mut self, file: &str, now: i64) -> Result<(Vec<Uuid>, Option<i64>)> {
        let (mut gone, mut next) = (Vec::new(), None);
        self.rewrite(file, |id, message| {
            let until = message.and_then(|message| message.until);
            if until.is_some_and(|until| until <= now) {
                gone.push(id);
                return Fate::Drop;
            }
            next = next.into_iter().chain(until).min();
            Fate::Keep
        })?;
        Ok((gone, next))
    }

    /// Вливает переписку, перенесённую с другого устройства; там она уже стоит по порядку.
    /// Возвращает сообщения, которых здесь не было. Удалённое здесь не возвращается.
    pub fn merge(&mut self, file: &str, brought: Vec<Message>) -> Result<Vec<Message>> {
        let known = self.page(file, None, usize::MAX)?.messages;
        let stubs: Vec<Uuid> = {
            let index = self.index(file)?;
            let shown: HashSet<Uuid> = known.iter().map(|message| message.id).collect();
            index.ids.keys().filter(|id| !shown.contains(id)).copied().collect()
        };
        let mut hidden = Vec::new();
        for id in stubs {
            hidden.extend(self.find(file, id)?);
        }
        let mut taken: HashSet<Uuid> = known.iter().map(|message| message.id).collect();
        let mut fresh = Vec::new();
        for message in brought {
            if message.is_stub() || !taken.insert(message.id) {
                continue;
            }
            // Правка или удаление могли обогнать само сообщение.
            fresh.extend(match hidden.iter().position(|stub| stub.id == message.id) {
                None => Some(message),
                Some(at) => match (&hidden[at].body, &message.body) {
                    (Body::Early { text }, Body::Text { .. })
                        if hidden[at].from == message.from =>
                    {
                        let body = Body::Text { text: text.clone() };
                        let edited = hidden[at].edited;
                        hidden.remove(at);
                        Some(Message { body, edited, ..message })
                    }
                    _ => None,
                },
            });
        }
        if fresh.is_empty() {
            return Ok(fresh);
        }
        // Оба списка уже по порядку, и внутри каждого он не меняется.
        let mut whole = Vec::with_capacity(known.len() + fresh.len());
        let (mut old, mut new) = (known.into_iter().peekable(), fresh.iter().cloned().peekable());
        loop {
            let first = match (old.peek(), new.peek()) {
                (Some(old), Some(new)) => new.at <= old.at,
                (None, Some(_)) => true,
                (Some(_), None) => false,
                (None, None) => break,
            };
            whole.extend(if first { new.next() } else { old.next() });
        }
        let mut log = Vec::new();
        for (number, message) in hidden.iter().chain(&whole).enumerate() {
            let label = Self::label(file, number, message.id);
            let sealed = self.sealer.seal(&label, &serde_json::to_vec(message)?)?;
            write_record(&mut log, message.id, &sealed);
        }
        files::write(&self.path(file), &log)?;
        self.known.remove(file);
        Ok(fresh)
    }

    /// Перепечатывает разговор нынешним ключом.
    pub fn reseal(&mut self, file: &str) -> Result<()> {
        self.rewrite(file, |_, _| Fate::Keep)
    }

    /// Решает судьбу каждой записи.
    ///
    /// Место записи — часть её печати, поэтому оставшиеся запечатываются заново в новый файл, и
    /// он разом занимает место прежнего.
    fn rewrite<'a>(
        &mut self,
        file: &str,
        mut fate: impl FnMut(Uuid, Option<&Message>) -> Fate<'a>,
    ) -> Result<()> {
        let path = self.path(file);
        let data = files::read(&path)?.unwrap_or_default();
        let (mut fresh, mut changed) = (Vec::with_capacity(data.len()), false);
        let (mut place, mut old, mut new) = (0, 0, 0);
        while let Some((id, length)) = record(&data[place..]) {
            let sealed = &data[place + HEADER..][..length];
            let text = self.sealer.open(&Self::label(file, old, id), sealed).ok();
            let known = text.as_ref().and_then(|t| serde_json::from_slice::<Message>(t).ok());
            // Прежний ключ здесь не остаётся ни у одной записи, которую удалось открыть.
            changed |= text.is_some() && !self.sealer.is_fresh(&Self::label(file, old, id), sealed);
            (place, old) = (place + HEADER + length, old + 1);
            let text = match fate(id, known.as_ref()) {
                Fate::Keep => text,
                Fate::Drop => {
                    changed = true;
                    continue;
                }
                Fate::Put(message) => {
                    changed = true;
                    Some(serde_json::to_vec(message)?)
                }
            };
            // Повреждённая запись такой и останется.
            let sealed = match text {
                Some(text) => self.sealer.seal(&Self::label(file, new, id), &text)?,
                None => sealed.to_vec(),
            };
            new += 1;
            write_record(&mut fresh, id, &sealed);
        }
        if changed {
            files::write(&path, &fresh)?;
            self.known.remove(file);
        }
        Ok(())
    }

    pub fn forget(&mut self, file: &str) -> Result<()> {
        self.known.remove(file);
        match std::fs::remove_file(self.path(file)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }
}

/// Что сделать с записью.
enum Fate<'a> {
    Keep,
    Drop,
    Put(&'a Message),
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
    fn brought_history_stands_before_what_is_here() {
        let dir = files::tests::folder();
        let mut history = open(&dir);
        let old: Vec<_> = (0..6).map(text).collect();
        let new: Vec<_> = (6..9).map(text).collect();
        // Последнее на старом устройстве здесь уже есть, а одно здесь стёрли.
        for message in old[5..].iter().chain(&new) {
            history.add("chat", message).unwrap();
        }
        history.change("chat", old[2].id, "", 100, None).unwrap();
        history.change("chat", old[3].id, "a", 100, Some("исправлено")).unwrap();
        let fresh = history.merge("chat", old.clone()).unwrap();
        assert_eq!(fresh.len(), 4);
        for mut history in [history, open(&dir)] {
            let seen = history.page("chat", None, 99).unwrap().messages;
            let order: Vec<i64> = seen.iter().map(|message| message.at).collect();
            assert_eq!(order, [0, 1, 3, 4, 5, 6, 7, 8]);
            assert_eq!(seen[2].body, Body::Text { text: "исправлено".to_owned() });
            assert!(history.merge("chat", old.clone()).unwrap().is_empty(), "второй раз");
            assert!(history.get("chat", old[2].id).unwrap().is_none(), "стёртое вернулось");
            assert_eq!(history.add("chat", &old[0]).unwrap(), Added::Repeat);
        }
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
    fn only_the_author_changes_a_message_and_nothing_is_left_of_it() {
        let dir = files::tests::folder();
        let mut history = open(&dir);
        let all: Vec<_> = (0..4).map(text).collect();
        for message in &all {
            history.add("chat", message).unwrap();
        }
        let words = |history: &mut History| {
            let seen = history.page("chat", None, 99).unwrap().messages;
            let words = seen.into_iter().map(|message| match message.body {
                Body::Text { text } => (text, message.edited),
                odd => panic!("{odd:?}"),
            });
            words.collect::<Vec<_>>()
        };
        let (one, two) = (all[1].id, all[2].id);
        // Чужой не может ни исправить, ни удалить, а владелец сервера — только удалить.
        for (by, text) in [("b", Some("чужое")), ("b", None), ("", Some("чужое"))] {
            assert_eq!(history.change("chat", one, by, 50, text).unwrap(), None);
        }
        let fresh = history.change("chat", one, "a", 60, Some("новое")).unwrap().unwrap();
        assert_eq!((fresh.at, fresh.edited), (all[1].at, Some(60)));
        // Опоздавшая прежняя правка новую не отменяет.
        assert_eq!(history.change("chat", one, "a", 55, Some("старое")).unwrap(), None);
        assert_eq!(history.change("chat", two, "a", 70, None).unwrap().as_ref(), Some(&all[2]));
        assert_eq!(history.change("chat", two, "a", 80, Some("вернись")).unwrap(), None);
        for history in [&mut history, &mut open(&dir)] {
            let seen = words(history);
            let left = ["сообщение 0", "новое", "сообщение 3"];
            assert_eq!(seen.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>(), left);
            assert_eq!(seen[1].1, Some(60));
            // То же письмо могло прийти ещё раз.
            assert_eq!(history.settle("chat", all[2].clone()).unwrap(), None);
        }
        assert!(history.change("chat", all[3].id, "", 90, None).unwrap().is_some());
        assert_eq!(words(&mut history).len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_change_may_come_before_its_message() {
        let dir = files::tests::folder();
        let mut history = open(&dir);
        let arrive = |history: &mut History, message: &Message| {
            let settled = history.settle("chat", message.clone()).unwrap()?;
            assert_ne!(history.add("chat", &settled).unwrap(), Added::Repeat);
            Some(settled)
        };
        let all: Vec<_> = (0..5).map(text).collect();
        let edits = [(0, "a", Some("раз")), (0, "a", Some("два")), (1, "a", None), (2, "b", None)];
        for (number, (at, by, text)) in edits.into_iter().enumerate() {
            history.change("chat", all[at].id, by, 10 + number as i64, text).unwrap();
        }
        history.change("chat", all[3].id, "b", 20, Some("подмена")).unwrap();
        history.change("chat", all[4].id, "", 20, None).unwrap();
        assert!(history.page("chat", None, 9).unwrap().messages.is_empty());

        let mut history = open(&dir);
        let first = arrive(&mut history, &all[0]).unwrap();
        assert_eq!(first.body, Body::Text { text: "два".into() });
        assert_eq!(first.edited, Some(11));
        assert_eq!(arrive(&mut history, &all[1]), None, "удалили раньше, чем оно дошло");
        for number in [2, 3] {
            let seen = arrive(&mut history, &all[number]);
            assert_eq!(seen.as_ref(), Some(&all[number]), "чужая правка ничего не значит");
        }
        assert_eq!(arrive(&mut history, &all[4]), None, "удалил владелец сервера");
        assert_eq!(open(&dir).page("chat", None, 9).unwrap().messages.len(), 3);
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
