//! Фото и файлы: они идут отдельным прямым соединением, мимо сообщений и разговора.
//!
//! Письмо приносит лишь имя и размер, а сами данные получатель просит, когда они ему нужны.
//! Файл не копируется: отправитель помнит, где он лежит, и читает его по кускам. Фото хранятся
//! здесь же, запечатанными, и у обоих видны в переписке.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use p2c_direct::{Giver, PIECE, Portion, Wish};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::time::Instant;
use uuid::Uuid;

use crate::clean::clean;
use crate::core::{Core, Online};
use crate::files;
use crate::film::{self, Look, Patches};
use crate::history::{Body, Message};
use crate::mail::Lane;
use crate::model::*;
use crate::store::Held;

/// Больше этого картинка идёт как обычный файл: целиком в память её не взять.
const MAX_PHOTO: u64 = 50 << 20;
const MAX_POINTS: usize = 100_000_000;
/// Сколько файлов получаем с одного устройства разом; остальные ждут очереди.
const TOGETHER: usize = 4;
/// Так часто рассказываем о скорости.
const TICK: Duration = Duration::from_millis(500);
const QUIET: Duration = Duration::from_secs(3600);
/// Сколько принятого ждёт, пока диск освободится.
const BACKLOG: usize = 512;
/// После обрыва берём с запасом: конец файла мог не успеть лечь на диск.
const REWIND: u64 = 1024;
const SAVE_EVERY: u64 = 64 << 20;
/// Как давно собеседник просил, чтобы считать, что он ещё получает.
const TAKING: Duration = Duration::from_secs(3);
/// Так часто проверяем, что файл всё ещё можно отдавать.
const RECHECK: Duration = Duration::from_secs(5);

/// Что о файле говорит письмо.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCard {
    pub name: String,
    pub size: u64,
    /// Ширина и высота, если это фото.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub photo: Option<[u32; 2]>,
}

/// Где лежат файлы. На Android место — это ссылка, которую выдала система, а не путь.
pub trait Disk: Send + Sync {
    /// Файл для чтения и время его последней перемены, если система его знает.
    fn read(&self, place: &str) -> Result<(File, Option<i64>)>;
    /// Недокачанный файл: каким оставили, таким и открывается.
    fn write(&self, place: &str) -> Result<File>;
    /// Файл получен целиком. Возвращает, где он теперь лежит.
    fn finish(&self, place: &str) -> Result<String>;
    /// Недокачанное больше не нужно.
    fn discard(&self, place: &str);
}

/// Обычные папки.
pub struct Folders;

fn unfinished(place: &str) -> PathBuf {
    PathBuf::from(format!("{place}.p2part"))
}

impl Disk for Folders {
    fn read(&self, place: &str) -> Result<(File, Option<i64>)> {
        let file = File::open(place)?;
        let about = file.metadata()?;
        if !about.is_file() {
            bail!("Это не файл");
        }
        let changed = about
            .modified()
            .ok()
            .and_then(|at| Some(at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64));
        Ok((file, changed))
    }

    fn write(&self, place: &str) -> Result<File> {
        let mut options = File::options();
        Ok(options.read(true).write(true).create(true).truncate(false).open(unfinished(place))?)
    }

    fn finish(&self, place: &str) -> Result<String> {
        // Пока файл шёл, место могли занять.
        let free = free_name(Path::new(place), Path::exists);
        std::fs::rename(unfinished(place), &free)?;
        Ok(free.to_string_lossy().into_owned())
    }

    fn discard(&self, place: &str) {
        let _ = std::fs::remove_file(unfinished(place));
    }
}

/// Имя, которого в папке ещё нет: «отчёт (2).pdf».
pub fn free_place(wanted: &Path) -> PathBuf {
    free_name(wanted, |path| path.exists() || unfinished(&path.to_string_lossy()).exists())
}

fn free_name(wanted: &Path, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let text = |part: Option<&std::ffi::OsStr>| {
        part.map_or_else(String::new, |part| part.to_string_lossy().into_owned())
    };
    let (stem, extension) = (text(wanted.file_stem()), text(wanted.extension()));
    let dot = if extension.is_empty() { "" } else { "." };
    let names = (2..).map(|n| wanted.with_file_name(format!("{stem} ({n}){dot}{extension}")));
    let mut names = std::iter::once(wanted.to_owned()).chain(names);
    names.find(|path| !taken(path)).expect("имён бесконечно много")
}

/// Телефоны пишут в имя снимка день и время съёмки. Убираем их оттуда, а остальное имя оставляем.
fn undated(name: &str, plain: &str) -> String {
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) => (stem, format!(".{extension}")),
        None => (name, String::new()),
    };
    let signs: Vec<char> = stem.chars().collect();
    let digit = |at: usize| signs.get(at).is_some_and(char::is_ascii_digit);
    let number = |at: usize, long: usize| {
        let part: String = signs.get(at..at + long)?.iter().collect();
        part.chars().all(|sign| sign.is_ascii_digit()).then(|| part.parse::<u32>().ok()).flatten()
    };
    // Где кончается дата, если она начинается здесь.
    let date = |at: usize| {
        if at > 0 && digit(at - 1) {
            return None;
        }
        let gap = |at: usize| usize::from(signs.get(at).is_some_and(|sign| "-_. ".contains(*sign)));
        number(at, 4).filter(|year| (1990..2100).contains(year))?;
        let month = at + 4 + gap(at + 4);
        number(month, 2).filter(|month| (1..=12).contains(month))?;
        let day = month + 2 + gap(month + 2);
        number(day, 2).filter(|day| (1..=31).contains(day))?;
        Some(day + 2)
    };
    // Секунды или тысячные с 1970 года: так называют снимки мессенджеры.
    let stamp = |at: usize| {
        let long = (at..).take_while(|at| digit(*at)).count();
        let whole = at == 0 || !digit(at - 1);
        (whole && signs[at] == '1' && matches!(long, 10 | 13)).then_some(at + long)
    };
    let Some((start, mut end)) =
        (0..signs.len()).find_map(|at| Some((at, date(at).or_else(|| stamp(at))?)))
    else {
        return name.to_owned();
    };
    // За днём обычно идёт время: «_123456», «-12-30-15», « в 12.30.15».
    loop {
        let gap = (end..).take_while(|at| signs.get(*at).is_some_and(|c| "-_.: ,Tв~".contains(*c)));
        let next = end + gap.count();
        let long = (next..).take_while(|at| digit(*at)).count();
        if long == 0 {
            break;
        }
        end = next + long;
    }
    let gap = |sign: char| "-_. ,".contains(sign);
    let (before, after): (String, String) =
        (signs[..start].iter().collect(), signs[end..].iter().collect());
    let left = format!("{}{after}", before.trim_end_matches(gap));
    let left = left.trim_matches(gap);
    format!("{}{extension}", if left.is_empty() { plain } else { left })
}

/// Имя придумал собеседник: оно не должно ни вывести из папки, ни притвориться чем-то другим.
pub fn file_name(name: &str) -> String {
    let hidden = |c: char| {
        // Невидимые знаки и перемена направления письма: «отчётfdp.exe» выглядел бы как PDF.
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    let safe = |c: char| if "/\\:*?\"<>|".contains(c) { '_' } else { c };
    let name: String = name.chars().filter(|c| !hidden(*c)).map(safe).collect();
    let name = name.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if extension.len() <= 16 => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    let mut end = stem.len().min(150);
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let stem = stem[..end].trim_end();
    // Такие имена Windows отдаёт устройствам.
    let first = stem.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let port = first.strip_prefix("COM").or_else(|| first.strip_prefix("LPT"));
    let device = matches!(first.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || port.is_some_and(|number| number.chars().count() == 1);
    match (stem, device) {
        ("", _) => format!("файл{extension}"),
        (stem, true) => format!("_{stem}{extension}"),
        (stem, false) => format!("{stem}{extension}"),
    }
}

const DIRTY: &str = "Из этой картинки не убрать скрытые данные. Сохраните её и отправьте файлом";

/// Размеры картинки, если её можно показать в переписке.
pub(crate) fn picture(data: &[u8]) -> Option<[u32; 2]> {
    use imagesize::ImageType::{Gif, Jpeg, Png, Webp};
    if !matches!(imagesize::image_type(data).ok()?, Gif | Jpeg | Png | Webp) {
        return None;
    }
    let size = imagesize::blob_size(data).ok()?;
    let points = size.width.checked_mul(size.height)?;
    (points > 0 && points <= MAX_POINTS).then_some([size.width as u32, size.height as u32])
}

fn read_at(file: &File, buffer: &mut [u8], place: u64) -> std::io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_exact_at(file, buffer, place);
    #[cfg(windows)]
    {
        let mut done = 0;
        while done < buffer.len() {
            let place = place + done as u64;
            match std::os::windows::fs::FileExt::seek_read(file, &mut buffer[done..], place)? {
                0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                read => done += read,
            }
        }
        Ok(())
    }
}

/// Файл глазами того, кто ищет в нём скрытые данные.
fn reader(file: &File) -> impl Fn(u64, &mut [u8]) -> std::io::Result<()> {
    |place, into| read_at(file, into, place)
}

/// Что сейчас движется: приходит сюда или уходит отсюда.
#[derive(Default)]
pub(crate) struct Shelf {
    loads: HashMap<Uuid, Load>,
    /// Недокачанные фото: их держим в памяти.
    parts: HashMap<Uuid, Vec<u8>>,
    /// Устройства, у которых файла не оказалось.
    refused: HashMap<Uuid, BTreeSet<String>>,
    gifts: HashMap<Uuid, Gift>,
    /// Разговор и файлы, о которых ждём решения человека.
    withheld: Option<(String, Vec<(String, String)>)>,
}

struct Load {
    device: String,
    meter: Meter,
    done: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

/// Файл, который у нас забирают.
struct Gift {
    size: u64,
    meter: Meter,
    given: Arc<AtomicU64>,
    /// До какого места дошёл получатель.
    reached: Arc<AtomicU64>,
    asked: Instant,
}

/// Скорость: сглаженная, чтобы цифры не прыгали.
struct Meter {
    seen: u64,
    at: Instant,
    speed: f64,
}

impl Meter {
    fn new(seen: u64) -> Self {
        Self { seen, at: Instant::now(), speed: 0.0 }
    }

    fn look(&mut self, seen: u64) -> u64 {
        let passed = self.at.elapsed().as_secs_f64();
        if passed > 0.2 {
            let fresh = seen.saturating_sub(self.seen) as f64 / passed;
            self.speed = if self.speed == 0.0 { fresh } else { self.speed * 0.6 + fresh * 0.4 };
            (self.seen, self.at) = (seen, Instant::now());
        }
        self.speed as u64
    }
}

enum End {
    Whole,
    /// Соединение прервалось: продолжим сами, как только оно вернётся.
    Broken,
    Refused,
    Stopped,
}

impl Core {
    fn photo_path(&self, id: Uuid) -> PathBuf {
        self.options.dir.join("photos").join(format!("{}.bin", id.simple()))
    }

    fn photo_label(id: Uuid) -> String {
        format!("photo/{id}")
    }

    fn keep_photo(&self, id: Uuid, data: &[u8]) -> Result<()> {
        let path = self.photo_path(id);
        files::folder(path.parent().expect("папка задана выше"))?;
        files::write(&path, &self.vault()?.store.sealer().seal(&Self::photo_label(id), data)?)
    }

    /// Фото, которое приехало вместе с перепиской.
    pub(crate) fn adopt_photo(&self, online: &Online, id: Uuid, data: &[u8]) -> Result<()> {
        if data.len() as u64 > MAX_PHOTO || picture(data).is_none() {
            return Ok(());
        }
        self.keep_photo(id, data)?;
        self.change_account(online, |account| {
            if let Some(held) = account.files.get_mut(&id) {
                (held.whole, held.lost, held.size) = (true, false, data.len() as u64);
            }
        })?;
        self.tell_file(online, id);
        Ok(())
    }

    /// Фото из переписки, байт в байт как у отправителя.
    pub fn photo(&self, base: &str, id: Uuid) -> Result<Vec<u8>> {
        let online = self.online(base)?;
        let held = self.held(&online, id).context("Этого фото здесь больше нет")?;
        if !held.photo || !held.whole {
            bail!("Фото ещё не пришло");
        }
        self.open_photo(id)
    }

    fn open_photo(&self, id: Uuid) -> Result<Vec<u8>> {
        let sealed = files::read(&self.photo_path(id))?.context("Этого фото здесь больше нет")?;
        self.vault()?.store.sealer().open(&Self::photo_label(id), &sealed)
    }

    fn held(&self, online: &Online, id: Uuid) -> Option<Held> {
        self.account(online, |account| account.files.get(&id).cloned())
    }

    // ---------------------------------------------------------------- отправка

    /// Отправляет файлы, которые выбрал человек. Картинки уходят как фото, без сжатия.
    ///
    /// Возвращает имена тех, из которых не вышло убрать скрытые данные: они ждут, что скажет
    /// человек, и уйдут после [`Self::send_raw`].
    pub async fn send_files(
        self: &Arc<Self>,
        base: &str,
        chat: &str,
        picked: Vec<(String, String)>,
    ) -> Result<Vec<String>> {
        let odd = self.send_picked(base, chat, picked, false).await?;
        let names = odd.iter().map(|(_, name)| file_name(name)).collect();
        self.online(base)?.shelf.lock().withheld = Some((chat.to_owned(), odd));
        Ok(names)
    }

    /// Отправляет отложенное как есть или забывает о нём.
    pub async fn send_raw(self: &Arc<Self>, base: &str, chat: &str, yes: bool) -> Result<()> {
        let withheld = self.online(base)?.shelf.lock().withheld.take();
        if let Some((_, odd)) = withheld.filter(|(place, _)| yes && place == chat) {
            self.send_picked(base, chat, odd, true).await?;
        }
        Ok(())
    }

    async fn send_picked(
        self: &Arc<Self>,
        base: &str,
        chat: &str,
        picked: Vec<(String, String)>,
        raw: bool,
    ) -> Result<Vec<(String, String)>> {
        let mut odd = Vec::new();
        for (place, name) in picked {
            let core = self.clone();
            let from = place.clone();
            let look = tokio::task::spawn_blocking(move || -> Result<_> {
                let (file, changed) = core.options.disk.read(&from)?;
                let size = file.metadata()?.len();
                let mut photo = None;
                if size <= MAX_PHOTO {
                    let mut head = vec![0; size.min(64) as usize];
                    read_at(&file, &mut head, 0)?;
                    if imagesize::image_type(&head).is_ok() {
                        let mut whole = vec![0; size as usize];
                        read_at(&file, &mut whole, 0)?;
                        if let Some(size) = picture(&whole) {
                            let Some(clean) = clean(&whole).or(raw.then_some(whole)) else {
                                return Ok(None);
                            };
                            photo = Some((clean, size));
                        }
                    }
                }
                if photo.is_none() && size > 0 {
                    // Из облака файл приходит только подряд, а нам нужны куски с любого места.
                    read_at(&file, &mut [0], size - 1)
                        .context("Сначала скачайте этот файл на устройство")?;
                }
                let scrub = photo.is_none() && !raw;
                let look = if scrub { film::scrub(&reader(&file), size)? } else { Look::Other };
                if matches!(look, Look::Odd) {
                    return Ok(None);
                }
                let shot = !raw && (photo.is_some() || matches!(look, Look::Known(_)));
                Ok(Some((size, changed, photo, scrub, shot)))
            });
            let look = look.await?.with_context(|| format!("Файл «{name}» не открылся"));
            let Some((size, changed, photo, scrub, shot)) = look? else {
                odd.push((place, name));
                continue;
            };
            let held = Held { size, changed, place, scrub, whole: true, ..Held::default() };
            let plain = if photo.is_some() { "photo" } else { "video" };
            let name = if shot { undated(&name, plain) } else { name };
            self.share(base, chat, &name, held, photo).await?;
        }
        Ok(odd)
    }

    /// Отправляет картинку, которой нет на диске: например, снимок экрана из буфера обмена.
    pub async fn send_picture(
        &self,
        base: &str,
        chat: &str,
        name: &str,
        data: Vec<u8>,
    ) -> Result<()> {
        let size = data.len() as u64;
        let photo = picture(&data).filter(|_| size <= MAX_PHOTO);
        let photo = photo.context("Такую картинку отсюда не отправить: выберите её файлом")?;
        let data = clean(&data).context(DIRTY)?;
        let held = Held { size, whole: true, ..Held::default() };
        self.share(base, chat, &undated(name, "photo"), held, Some((data, photo))).await
    }

    async fn share(
        &self,
        base: &str,
        chat: &str,
        name: &str,
        mut held: Held,
        photo: Option<(Vec<u8>, [u32; 2])>,
    ) -> Result<()> {
        let online = self.online(base)?;
        let id = Uuid::new_v4();
        if let Some((data, _)) = &photo {
            // Без скрытых данных фото стало меньше.
            held.size = data.len() as u64;
        }
        let mut card = FileCard { name: file_name(name), size: held.size, photo: None };
        if let Some((data, size)) = photo {
            self.keep_photo(id, &data)?;
            card.photo = Some(size);
            (held.photo, held.place, held.changed) = (true, String::new(), None);
        }
        held.chat = chat.to_owned();
        self.change_account(&online, |account| account.files.insert(id, held))?;
        let what = if card.photo.is_some() { "Фото" } else { "Файл" };
        let text = format!(
            "{what} «{}», {}. Чтобы получить, обновите P2Call до 0.6 или новее.",
            card.name,
            size_text(card.size)
        );
        let sent =
            self.write(&online, chat, id, Note { text, file: Some(card), ..Note::default() });
        if let Err(error) = sent.await {
            self.drop_file(&online, id)?;
            return Err(error);
        }
        Ok(())
    }

    /// Пришло письмо о файле: запоминаем, у кого он есть. Фото сразу попросим.
    pub(crate) fn offered(&self, online: &Online, chat: &str, message: &Message) -> Result<()> {
        let Body::File { file, device } = &message.body else { return Ok(()) };
        let held = Held {
            chat: chat.to_owned(),
            size: file.size,
            photo: file.photo.is_some() && file.size <= MAX_PHOTO,
            from: Some((message.from.clone(), device.clone())),
            ..Held::default()
        };
        self.change_account(online, |account| {
            account.files.entry(message.id).or_insert(held);
        })?;
        online.lorry.notify_one();
        Ok(())
    }

    // ---------------------------------------------------------------- получение

    /// Сохраняет файл в указанное место. Если он ещё у собеседника — начинает или продолжает его
    /// получать; дальше всё идёт само, и обрывы связи не страшны.
    pub async fn save_file(self: &Arc<Self>, base: &str, id: Uuid, place: String) -> Result<()> {
        let online = self.online(base)?;
        let held = self.held(&online, id).context("Этого файла здесь больше нет")?;
        if held.photo && held.whole {
            let core = self.clone();
            return tokio::task::spawn_blocking(move || {
                let mut file = core.options.disk.write(&place)?;
                file.set_len(0)?;
                file.write_all(&core.open_photo(id)?)?;
                file.sync_all()?;
                core.options.disk.finish(&place).map(drop)
            })
            .await?;
        }
        if held.whole {
            bail!("Файл уже сохранён");
        }
        self.change_account(&online, |account| {
            if let Some(held) = account.files.get_mut(&id) {
                (held.place, held.paused, held.lost) = (place, false, false);
            }
        })?;
        self.moved(&online, id);
        Ok(())
    }

    /// Продолжает остановленное или пробует ещё раз; `false` — нужно сначала выбрать место.
    pub fn resume_file(&self, base: &str, id: Uuid) -> Result<bool> {
        let online = self.online(base)?;
        let held = self.held(&online, id).context("Этого файла здесь больше нет")?;
        if held.place.is_empty() && !held.photo {
            return Ok(false);
        }
        self.change_account(&online, |account| {
            if let Some(held) = account.files.get_mut(&id) {
                (held.paused, held.lost) = (false, false);
            }
        })?;
        self.moved(&online, id);
        Ok(true)
    }

    /// Останавливает получение; полученное остаётся, и потом можно продолжить.
    pub fn pause_file(&self, base: &str, id: Uuid) -> Result<()> {
        let online = self.online(base)?;
        self.change_account(&online, |account| {
            if let Some(held) = account.files.get_mut(&id) {
                held.paused = !held.whole;
            }
        })?;
        if let Some(load) = online.shelf.lock().loads.get(&id) {
            load.stop.store(true, Relaxed);
        }
        self.moved(&online, id);
        Ok(())
    }

    /// Где лежит сохранённый файл.
    pub fn file_place(&self, base: &str, id: Uuid) -> Result<String> {
        let held = self.held(&*self.online(base)?, id).filter(|held| held.whole);
        let place = held.map(|held| held.place).filter(|place| !place.is_empty());
        place.context("Этого файла здесь больше нет")
    }

    fn moved(&self, online: &Online, id: Uuid) {
        online.shelf.lock().refused.remove(&id);
        self.tell_file(online, id);
        online.lorry.notify_one();
    }

    pub(crate) fn file_view(&self, online: &Online, id: Uuid) -> Option<FileView> {
        let held = self.held(online, id)?;
        let mut shelf = online.shelf.lock();
        let mut view = FileView { size: held.size, ..FileView::default() };
        view.phase = match shelf.loads.get_mut(&id) {
            _ if held.whole => FilePhase::Here,
            Some(load) => {
                view.done = load.done.load(Relaxed);
                view.speed = load.meter.look(view.done);
                FilePhase::Loading
            }
            None if held.lost => FilePhase::Lost,
            None if held.paused => FilePhase::Paused,
            None if held.wanted() => FilePhase::Waiting,
            None => FilePhase::Offered,
        };
        if let Some(gift) = shelf.gifts.get_mut(&id).filter(|gift| gift.asked.elapsed() < TAKING) {
            let speed = gift.meter.look(gift.given.load(Relaxed));
            view.giving = Some(Giving { done: gift.reached.load(Relaxed), speed });
        }
        view.saved = held.whole && !held.place.is_empty();
        Some(view)
    }

    fn tell_file(&self, online: &Online, id: Uuid) {
        if let Some(file) = self.file_view(online, id) {
            self.emit(Event::File { base: online.base.clone(), id, file });
        }
    }

    /// Забывает файл: сообщение о нём удалено. То, что человек сохранил себе, остаётся.
    pub(crate) fn drop_file(&self, online: &Online, id: Uuid) -> Result<()> {
        let held = self.change_account(online, |account| account.files.remove(&id))?;
        let Some(held) = held else { return Ok(()) };
        {
            let mut shelf = online.shelf.lock();
            if let Some(load) = shelf.loads.get(&id) {
                load.stop.store(true, Relaxed);
            }
            shelf.parts.remove(&id);
            shelf.refused.remove(&id);
            shelf.gifts.remove(&id);
        }
        self.erase_file(id, &held);
        Ok(())
    }

    pub(crate) fn erase_file(&self, id: Uuid, held: &Held) {
        if held.photo {
            let _ = std::fs::remove_file(self.photo_path(id));
        } else if !held.whole && !held.place.is_empty() {
            self.options.disk.discard(&held.place);
        }
    }

    /// Забывает все файлы разговора.
    pub(crate) fn drop_files(&self, online: &Online, chat: &str) -> Result<()> {
        let ids: Vec<Uuid> = self.account(online, |account| {
            let files = account.files.iter();
            files.filter(|(_, held)| held.chat == chat).map(|(id, _)| *id).collect()
        });
        ids.into_iter().try_for_each(|id| self.drop_file(online, id))
    }

    /// Возит файлы: открывает дороги тем, у кого есть нужное, и рассказывает о скорости.
    pub(crate) fn keep_files(
        self: &Arc<Self>,
        online: &Arc<Online>,
    ) -> tokio::task::JoinHandle<()> {
        let (core, session) = (Arc::downgrade(self), Arc::downgrade(online));
        let bell = online.lorry.clone();
        tokio::spawn(async move {
            let mut pause = Duration::ZERO;
            loop {
                let _ = tokio::time::timeout(pause, bell.notified()).await;
                let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) else {
                    return;
                };
                pause = core.carry(&online).unwrap_or_else(|error| {
                    tracing::info!("файлы: {error:#}");
                    Duration::from_secs(5)
                });
                pause = pause.max(Duration::from_millis(100));
            }
        })
    }

    fn carry(self: &Arc<Self>, online: &Arc<Online>) -> Result<Duration> {
        let Some(own) = online.device() else { return Ok(Duration::from_secs(1)) };
        let wanted: BTreeMap<Uuid, Held> = self.account(online, |account| {
            let files = account.files.iter().filter(|(_, held)| held.wanted());
            files.map(|(id, held)| (*id, held.clone())).collect()
        });
        let others = self.own_others(online);
        // У кого что просить: сначала у отправителя, а ещё — у своих устройств.
        let mut roads: BTreeMap<(String, String), Vec<Uuid>> = BTreeMap::new();
        let (mut lost, mut moving) = (Vec::new(), Vec::new());
        {
            let mut shelf = online.shelf.lock();
            moving.extend(shelf.loads.keys().copied());
            shelf.gifts.retain(|id, gift| {
                moving.push(*id);
                gift.asked.elapsed() < TAKING
            });
            for (id, held) in &wanted {
                if shelf.loads.contains_key(id) {
                    continue;
                }
                let own_ones = others.iter().map(|(id, _)| (online.user.clone(), id.clone()));
                let owners = held.from.iter().cloned().chain(own_ones);
                let refused = shelf.refused.get(id);
                let owners: BTreeSet<(String, String)> = owners
                    .filter(|(_, device)| *device != own)
                    .filter(|(_, device)| !refused.is_some_and(|known| known.contains(device)))
                    .collect();
                // Отправитель ответил, что файла нет, а своих устройств ждать можно вечно.
                let sender = held.from.as_ref().is_some_and(|from| owners.contains(from));
                if !sender && owners.iter().all(|(_, device)| !online.mail.lock().is_up(device)) {
                    lost.push(*id);
                    continue;
                }
                for owner in owners {
                    roads.entry(owner).or_default().push(*id);
                }
            }
        }
        for id in lost {
            self.change_account(online, |account| {
                account.files.get_mut(&id).map(|held| held.lost = true)
            })?;
            self.tell_file(online, id);
        }
        let mut next = if moving.is_empty() { QUIET } else { TICK };
        for ((user, device), ids) in roads {
            let Ok(keys) = self.trusted(online, &user) else { continue };
            let Some(key) = keys.get(&device) else { continue };
            if self.person(online, &user).is_some_and(|person| person.blocked) {
                continue;
            }
            next =
                next.min(self.hand_over(online, &own, (&user, &device), key, Lane::Files, &[])?);
            if !online.mail.lock().is_up(&device) {
                continue;
            }
            for id in ids {
                let mut shelf = online.shelf.lock();
                if shelf.loads.values().filter(|load| load.device == device).count() >= TOGETHER {
                    break;
                }
                if !shelf.loads.contains_key(&id) {
                    self.load(online, &mut shelf, &device, id, &wanted[&id]);
                    next = next.min(TICK);
                }
            }
        }
        moving.into_iter().for_each(|id| self.tell_file(online, id));
        Ok(next)
    }

    fn load(
        self: &Arc<Self>,
        online: &Arc<Online>,
        shelf: &mut Shelf,
        device: &str,
        id: Uuid,
        held: &Held,
    ) {
        let load = Load {
            device: device.to_owned(),
            meter: Meter::new(0),
            done: Arc::default(),
            stop: Arc::default(),
        };
        let (done, stop) = (load.done.clone(), load.stop.clone());
        shelf.loads.insert(id, load);
        let part = shelf.parts.remove(&id);
        let (core, online, held, device) =
            (self.clone(), online.clone(), held.clone(), device.to_owned());
        tokio::spawn(async move {
            let (worker, session, owner) = (core.clone(), online.clone(), device.clone());
            let work = tokio::task::spawn_blocking(move || {
                worker.receive_file(&session, &owner, id, &held, part, &done, &stop)
            });
            let end = work.await.map_err(anyhow::Error::from).and_then(|end| end);
            if let Err(error) = core.received(&online, &device, id, end) {
                tracing::warn!("файл: {error:#}");
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn receive_file(
        &self,
        online: &Online,
        device: &str,
        id: Uuid,
        held: &Held,
        part: Option<Vec<u8>>,
        done: &AtomicU64,
        stop: &AtomicBool,
    ) -> Result<End> {
        let piece = PIECE as u64;
        let ask = |from: u64| {
            done.store((from * piece).min(held.size), Relaxed);
            let (sink, portions) = mpsc::channel::<Portion>(BACKLOG);
            let asked = online.mail.lock().fetch(device, id.into_bytes(), (held.size, from), sink);
            asked.then_some(portions)
        };
        if held.photo {
            let mut data = part.unwrap_or_default();
            let Some(portions) = ask(data.len() as u64 / piece) else { return Ok(End::Broken) };
            let end = drain(portions, held.size, done, stop, |portion| {
                data.extend_from_slice(portion);
                Ok(())
            })?;
            match end {
                End::Whole if picture(&data).is_none() => bail!("это не фото"),
                End::Whole => self.keep_photo(id, &data)?,
                _ => drop(online.shelf.lock().parts.insert(id, data)),
            }
            return Ok(end);
        }
        let mut file = self.options.disk.write(&held.place)?;
        let from = (file.metadata()?.len().min(held.size) / piece).saturating_sub(REWIND);
        file.set_len(from * piece)?;
        file.seek(SeekFrom::Start(from * piece))?;
        let Some(portions) = ask(from) else { return Ok(End::Broken) };
        let mut file = BufWriter::with_capacity(1 << 18, file);
        let mut unsaved = 0;
        let end = drain(portions, held.size, done, stop, |portion| {
            file.write_all(portion)?;
            unsaved += portion.len() as u64;
            if unsaved > SAVE_EVERY {
                unsaved = 0;
                file.flush()?;
                file.get_ref().sync_data()?;
            }
            Ok(())
        });
        file.flush()?;
        file.get_ref().sync_all()?;
        end
    }

    fn received(
        self: &Arc<Self>,
        online: &Arc<Online>,
        device: &str,
        id: Uuid,
        end: Result<End>,
    ) -> Result<()> {
        let mut trouble = None;
        let mut whole = false;
        let place = self.held(online, id).map(|held| held.place).unwrap_or_default();
        let mut now_at = place.clone();
        match end {
            Ok(End::Whole) if place.is_empty() => whole = true,
            Ok(End::Whole) => match self.options.disk.finish(&place) {
                Ok(place) => (whole, now_at) = (true, place),
                Err(error) => trouble = Some(error),
            },
            Ok(End::Refused) => {
                let mut shelf = online.shelf.lock();
                shelf.refused.entry(id).or_default().insert(device.to_owned());
            }
            Ok(End::Broken | End::Stopped) => {}
            Err(error) => trouble = Some(error),
        }
        let changed = whole.then(|| self.options.disk.read(&now_at).ok()?.1).flatten();
        self.change_account(online, |account| {
            let Some(held) = account.files.get_mut(&id) else { return };
            if whole {
                (held.whole, held.place, held.changed) = (true, now_at, changed);
            }
            // Диск полон или папки больше нет: пусть человек решит, что делать.
            held.paused |= trouble.is_some();
        })?;
        online.shelf.lock().loads.remove(&id);
        if let Some(error) = trouble {
            self.notice(true, format!("Файл не сохранился: {error:#}"));
        }
        self.tell_file(online, id);
        online.lorry.notify_one();
        Ok(())
    }

    // ---------------------------------------------------------------- раздача

    /// Отвечает одному устройству на его просьбы, пока соединение живо.
    pub(crate) fn serve(
        self: &Arc<Self>,
        online: &Arc<Online>,
        user: &str,
        giver: Giver,
        mut wishes: mpsc::Receiver<Wish>,
    ) {
        let (core, session) = (Arc::downgrade(self), Arc::downgrade(online));
        let user = user.to_owned();
        tokio::task::spawn_blocking(move || {
            let mut open: HashMap<Uuid, Served> = HashMap::new();
            while let Some(wish) = wishes.blocking_recv() {
                let (Some(core), Some(online)) = (core.upgrade(), session.upgrade()) else {
                    return;
                };
                let id = Uuid::from_bytes(wish.file);
                if open.get(&id).is_none_or(|served| served.checked.elapsed() > RECHECK) {
                    let before = open.remove(&id);
                    match core.open_for(&online, &user, id, before) {
                        Ok(served) => {
                            open.retain(|_, served| served.checked.elapsed() < RECHECK * 6);
                            open.insert(id, served);
                        }
                        Err(error) => tracing::info!("файл не отдан: {error:#}"),
                    }
                }
                let given = open.get(&id).context("не открыт").and_then(|s| s.give(&giver, &wish));
                if given.is_err() {
                    open.remove(&id);
                    giver.refuse(&wish);
                    continue;
                }
                if let Some(gift) = online.shelf.lock().gifts.get_mut(&id) {
                    gift.asked = Instant::now();
                }
            }
        });
    }

    /// Для проверок: отдадим ли мы файл этому человеку, если он попросит.
    #[doc(hidden)]
    pub fn gives(&self, base: &str, user: &str, id: Uuid) -> bool {
        self.online(base).is_ok_and(|online| self.open_for(&online, user, id, None).is_ok())
    }

    /// Открывает файл, если он есть и предназначен этому человеку.
    fn open_for(
        &self,
        online: &Online,
        user: &str,
        id: Uuid,
        before: Option<Served>,
    ) -> Result<Served> {
        let held = self.held(online, id).filter(|held| held.whole).context("его здесь нет")?;
        let allowed = user == online.user
            || self.addressees(online, &held.chat)?.0.iter().any(|known| known == user);
        if !allowed {
            bail!("он не для этого человека");
        }
        let source = if held.photo {
            match before {
                Some(Served { source: Source::Memory(data), .. }) => Source::Memory(data),
                _ => Source::Memory(self.open_photo(id)?),
            }
        } else {
            let (file, changed) = self.options.disk.read(&held.place)?;
            if changed != held.changed || file.metadata()?.len() != held.size {
                bail!("файл с тех пор изменили");
            }
            // Замены те же, что и при отправке: файл с тех пор не менялся.
            let patches = match before {
                Some(Served { source: Source::File(_, patches), .. }) => patches,
                _ if held.scrub => match film::scrub(&reader(&file), held.size)? {
                    Look::Known(patches) => patches,
                    Look::Other => Patches::default(),
                    Look::Odd => bail!("скрытые данные не убрать"),
                },
                _ => Patches::default(),
            };
            Source::File(file, patches)
        };
        let mut shelf = online.shelf.lock();
        let gift = shelf.gifts.entry(id).or_insert_with(|| Gift {
            size: held.size,
            meter: Meter::new(0),
            given: Arc::default(),
            reached: Arc::default(),
            asked: Instant::now(),
        });
        let served = Served {
            source,
            size: gift.size,
            given: gift.given.clone(),
            reached: gift.reached.clone(),
            checked: Instant::now(),
        };
        online.lorry.notify_one();
        Ok(served)
    }
}

/// Принимает куски, пока файл не закончится или не прервётся связь.
fn drain(
    mut portions: mpsc::Receiver<Portion>,
    size: u64,
    done: &AtomicU64,
    stop: &AtomicBool,
    mut keep: impl FnMut(&[u8]) -> Result<()>,
) -> Result<End> {
    while let Some(portion) = portions.blocking_recv() {
        if stop.load(Relaxed) {
            return Ok(End::Stopped);
        }
        let Ok(portion) = portion else { return Ok(End::Refused) };
        keep(&portion)?;
        done.fetch_add(portion.len() as u64, Relaxed);
    }
    Ok(if done.load(Relaxed) == size { End::Whole } else { End::Broken })
}

enum Source {
    File(File, Patches),
    Memory(Vec<u8>),
}

struct Served {
    source: Source,
    size: u64,
    given: Arc<AtomicU64>,
    reached: Arc<AtomicU64>,
    checked: Instant,
}

impl Served {
    fn give(&self, giver: &Giver, wish: &Wish) -> Result<()> {
        let mut data = vec![0; PIECE];
        for index in wish.pieces() {
            let start = index.checked_mul(PIECE as u64).filter(|start| *start < self.size);
            let Some(start) = start else { continue };
            let length = (self.size - start).min(PIECE as u64) as usize;
            match &self.source {
                Source::File(file, patches) => {
                    read_at(file, &mut data[..length], start)?;
                    patches.apply(start, &mut data[..length]);
                }
                Source::Memory(all) => {
                    let part = all.get(start as usize..).and_then(|rest| rest.get(..length));
                    data[..length].copy_from_slice(part.context("фото обрезано")?);
                }
            }
            giver.give(wish, index, data[..length].to_vec());
            self.given.fetch_add(length as u64, Relaxed);
            self.reached.fetch_max(start + length as u64, Relaxed);
        }
        Ok(())
    }
}

/// «3,4 МБ» — для тех, кому файл не показать.
fn size_text(size: u64) -> String {
    const UNITS: [&str; 5] = ["Б", "КБ", "МБ", "ГБ", "ТБ"];
    let (mut value, mut unit) = (size as f64, 0);
    while value >= 1000.0 && unit + 1 < UNITS.len() {
        (value, unit) = (value / 1024.0, unit + 1);
    }
    let digits = usize::from(unit > 0 && value < 100.0);
    format!("{value:.digits$} {}", UNITS[unit]).replace('.', ",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_others_are_harmless() {
        for (given, clean) in [
            ("отчёт.pdf", "отчёт.pdf"),
            ("../../.bashrc", "_.._.bashrc"),
            ("C:\\Windows\\a.dll", "C__Windows_a.dll"),
            ("фото\u{202e}gpj.exe", "фотоgpj.exe"),
            ("con.txt", "_con.txt"),
            ("COM7", "_COM7"),
            ("company.txt", "company.txt"),
            ("a.txt. . ", "a.txt"),
            ("\n\t", "файл"),
        ] {
            assert_eq!(file_name(given), clean, "{given:?}");
        }
        let long = file_name(&format!("{}.tar", "ы".repeat(500)));
        assert!(long.len() < 200 && long.ends_with("ы.tar"));
    }

    #[test]
    fn the_name_of_a_shot_does_not_tell_when_it_was_made() {
        for (name, left) in [
            ("IMG_20260101_123456.jpg", "IMG.jpg"),
            ("20260101_123456.heic", "photo.heic"),
            ("PXL_20260101_123456789.MP.jpg", "PXL.MP.jpg"),
            ("Отпуск 2026-01-02.jpg", "Отпуск.jpg"),
            ("Снимок экрана от 2026-01-02 12-30-15.png", "Снимок экрана от.png"),
            ("IMG-20260101-WA0007.jpg", "IMG-WA0007.jpg"),
            ("1767225600123.jpg", "photo.jpg"),
            ("FB_IMG_1767225600123.jpg", "FB_IMG.jpg"),
            // Не даты: имя остаётся своим.
            ("закат.jpg", "закат.jpg"),
            ("IMG_4821.JPG", "IMG_4821.JPG"),
            ("проект 12345678.png", "проект 12345678.png"),
            ("2026.jpg", "2026.jpg"),
        ] {
            assert_eq!(undated(name, "photo"), left, "{name}");
        }
    }

    #[test]
    fn taken_names_are_not_overwritten() {
        let dir = files::tests::folder();
        let place = dir.join("a.txt");
        assert_eq!(free_place(&place), place);
        std::fs::write(&place, "старое").unwrap();
        std::fs::write(dir.join("a (2).txt.p2part"), "качается").unwrap();
        assert_eq!(free_place(&place), dir.join("a (3).txt"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sizes_are_readable() {
        let sizes = [0, 999, 1536, 5 << 20, 200 << 30].map(size_text);
        assert_eq!(sizes, ["0 Б", "999 Б", "1,5 КБ", "5,0 МБ", "200 ГБ"]);
    }
}
