//! Убирает скрытые данные из видео MP4, MOV, MKV, WebM и AVI и снимков HEIC: место и время съёмки,
//! модель камеры, подписи и дорожку с координатами.
//!
//! Файл не переписываем и не копируем: он бывает на десятки гигабайт. Вместо этого запоминаем, какие
//! байты заменить, пока его отдают. Длина и места остальных данных прежние, поэтому видео не портится.

use std::collections::BTreeSet;
use std::io;
use std::ops::Range;

/// Описание дорожек бывает большим, но не настолько.
const MAX_HEAD: u64 = 64 << 20;
const MAX_BOXES: usize = 10_000;

/// Чем заменить кусок файла.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Patch {
    Zeros,
    Bytes(Vec<u8>),
}

/// Замены по порядку мест, без наложений.
#[derive(Debug, Default)]
pub(crate) struct Patches(Vec<(Range<u64>, Patch)>);

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Look<T> {
    /// Такие файлы отдаём как есть.
    Other,
    /// Это видео или снимок, но ручаться за него нельзя.
    Odd,
    Known(T),
}

impl Patches {
    fn zeros(&mut self, range: Range<u64>) {
        if range.is_empty() {
            return;
        }
        // Кадры дорожки обычно лежат подряд.
        if let Some((last, Patch::Zeros)) = self.0.last_mut()
            && last.end == range.start
        {
            last.end = range.end;
            return;
        }
        self.0.push((range, Patch::Zeros));
    }

    fn bytes(&mut self, at: u64, data: &[u8]) {
        self.0.push((at..at + data.len() as u64, Patch::Bytes(data.to_vec())));
    }

    /// Коробка остаётся на месте, но пустой: `free` читают как «здесь ничего нет».
    fn erase(&mut self, one: &Atom) {
        self.bytes(one.start + 4, b"free");
        self.zeros(one.body());
    }

    /// Наложиться замены могут, только если файл врёт о том, где что лежит.
    fn settle(mut self) -> Option<Self> {
        self.0.sort_by_key(|(range, _)| (range.start, range.end));
        self.0.is_sorted_by(|(one, _), (two, _)| one.end <= two.start).then_some(self)
    }

    /// Правит кусок файла, который начинается с места `at`.
    pub fn apply(&self, at: u64, data: &mut [u8]) {
        let end = at + data.len() as u64;
        // В длинном видео замен десятки тысяч, а кусков миллионы.
        let first = self.0.partition_point(|(range, _)| range.end <= at);
        for (range, patch) in &self.0[first..] {
            if range.start >= end {
                break;
            }
            let (from, to) = (range.start.max(at), range.end.min(end));
            if from >= to {
                continue;
            }
            let place = &mut data[(from - at) as usize..(to - at) as usize];
            match patch {
                Patch::Zeros => place.fill(0),
                Patch::Bytes(fresh) => {
                    let skip = (from - range.start) as usize;
                    place.copy_from_slice(&fresh[skip..skip + place.len()]);
                }
            }
        }
    }
}

/// Кусок файла с длиной и именем в начале: из таких состоит весь файл, а многие — из таких же.
#[derive(Debug, Clone, Copy)]
struct Atom {
    start: u64,
    head: u64,
    end: u64,
    kind: [u8; 4],
}

impl Atom {
    fn body(&self) -> Range<u64> {
        self.start + self.head..self.end
    }
}

/// Файл, который можно читать с любого места.
pub(crate) trait Bytes {
    fn read(&self, at: u64, into: &mut [u8]) -> io::Result<()>;
}

impl<F: Fn(u64, &mut [u8]) -> io::Result<()>> Bytes for F {
    fn read(&self, at: u64, into: &mut [u8]) -> io::Result<()> {
        self(at, into)
    }
}

/// Коробки верхнего уровня. Второе — где кончилось понятное.
fn top(file: &impl Bytes, size: u64) -> io::Result<(Vec<Atom>, u64)> {
    let (mut found, mut at) = (Vec::new(), 0);
    while size - at >= 8 && found.len() < MAX_BOXES {
        let mut head = [0; 16];
        let have = (size - at).min(16) as usize;
        file.read(at, &mut head[..have])?;
        let Some(one) = box_at(&head[..have], at, size) else { break };
        found.push(one);
        at = one.end;
    }
    Ok((found, at))
}

/// `end` — где кончается то, внутри чего лежит коробка.
fn box_at(head: &[u8], start: u64, end: u64) -> Option<Atom> {
    let kind: [u8; 4] = head.get(4..8)?.try_into().ok()?;
    if !kind.iter().all(|c| (0x20..0x7f).contains(c) || *c == 0xa9) {
        return None;
    }
    let (head, size) = match u32::from_be_bytes(head.get(..4)?.try_into().ok()?) {
        0 => (8, end - start),
        1 => (16, u64::from_be_bytes(head.get(8..16)?.try_into().ok()?)),
        size => (8, u64::from(size)),
    };
    let last = start.checked_add(size)?;
    (size >= head && last <= end).then_some(Atom { start, head, end: last, kind })
}

/// Прочитанная в память часть файла вместе с её местом.
struct Part {
    at: u64,
    data: Vec<u8>,
}

impl Part {
    fn read(file: &impl Bytes, one: &Atom) -> Option<Self> {
        let size = one.end - one.start;
        if size > MAX_HEAD {
            return None;
        }
        let mut data = vec![0; size as usize];
        file.read(one.start, &mut data).ok()?;
        Some(Self { at: one.start, data })
    }

    fn slice(&self, range: Range<u64>) -> Option<&[u8]> {
        let place = |at: u64| usize::try_from(at.checked_sub(self.at)?).ok();
        self.data.get(place(range.start)?..place(range.end)?)
    }

    /// Коробки внутри; `None` — внутри не коробки.
    fn inside(&self, range: Range<u64>) -> Option<Vec<Atom>> {
        let (mut found, mut at) = (Vec::new(), range.start);
        // Старые программы ставят в конце четыре нуля вместо коробки.
        while range.end - at >= 8 {
            let rest = self.slice(at..range.end)?;
            let one = box_at(rest, at, range.end)?;
            at = one.end;
            found.push(one);
            if found.len() > MAX_BOXES {
                return None;
            }
        }
        Some(found)
    }

    fn u32(&self, at: u64) -> Option<u64> {
        Some(u64::from(u32::from_be_bytes(self.slice(at..at + 4)?.try_into().ok()?)))
    }

    fn u64(&self, at: u64) -> Option<u64> {
        Some(u64::from_be_bytes(self.slice(at..at + 8)?.try_into().ok()?))
    }

    fn uint(&self, at: u64, size: u64) -> Option<u64> {
        let bytes = self.slice(at..at + size)?;
        (size <= 8).then(|| bytes.iter().fold(0, |sum, byte| sum << 8 | u64::from(*byte)))
    }
}

/// Что заменить в этом файле, пока его отдают.
pub(crate) fn scrub(file: &impl Bytes, size: u64) -> io::Result<Look<Patches>> {
    let mut head = [0; 12];
    if size < 16 {
        return Ok(Look::Other);
    }
    file.read(0, &mut head)?;
    if head[..4] == [0x1a, 0x45, 0xdf, 0xa3] {
        return Ok(settled(matroska(file, size)?));
    }
    if &head[..4] == b"RIFF" && &head[8..12] == b"AVI " {
        return Ok(settled(avi(file, size)?));
    }
    // Записи WMV и видеокамер хранят время и место прямо среди кадров: сами мы их не вычистим.
    if head[..8] == [0x30, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11] || is_stream(file, size)? {
        return Ok(Look::Odd);
    }
    let brand = &head[8..12];
    let still = [b"heic", b"heix", b"heim", b"heis", b"mif1", b"msf1", b"avif", b"avis"];
    let still = &head[4..8] == b"ftyp" && still.iter().any(|known| *known == brand);
    let sound = &head[4..8] == b"ftyp" && [b"M4A ", b"M4B ", b"M4P "].iter().any(|b| *b == brand);
    // Видео с фотоаппаратов и старых айфонов начинаются без `ftyp`.
    if !matches!(&head[4..8], b"ftyp" | b"moov" | b"mdat" | b"wide" | b"free" | b"skip" | b"pnot") {
        return Ok(Look::Other);
    }
    let (boxes, end) = top(file, size)?;
    if !boxes.iter().any(|one| matches!(&one.kind, b"ftyp" | b"moov")) {
        return Ok(Look::Other);
    }
    let mut patches = Patches::default();
    let fragments = boxes.iter().any(|one| &one.kind == b"moof");
    for one in &boxes {
        let done = match &one.kind {
            b"moov" => Part::read(file, one)
                .and_then(|part| movie(&part, one, &mut patches, (sound, fragments), size)),
            b"meta" if still => {
                Part::read(file, one).and_then(|part| items(&part, one, &mut patches, size))
            }
            b"moof" => Part::read(file, one).and_then(|part| fragment(&part, one, &mut patches)),
            b"ftyp" | b"styp" | b"sidx" | b"ssix" | b"mdat" | b"mfra" | b"pdin" | b"wide" => {
                Some(())
            }
            // В пустом месте старые записи иногда остаются, а незнакомые коробки телефоны
            // дописывают для себя.
            _ => {
                patches.erase(one);
                Some(())
            }
        };
        if done.is_none() {
            return Ok(Look::Odd);
        }
    }
    // Хвост, который не похож на коробки, тоже дописывают телефоны.
    patches.zeros(end..size);
    Ok(settled(Some(patches)))
}

fn settled(patches: Option<Patches>) -> Look<Patches> {
    patches.and_then(Patches::settle).map_or(Look::Odd, Look::Known)
}

/// Поток MPEG-TS: пакеты ровной длины, и каждый начинается с одного и того же знака.
fn is_stream(file: &impl Bytes, size: u64) -> io::Result<bool> {
    for (first, step) in [(0, 188), (4, 192)] {
        let mut same = size >= first + step * 4;
        for place in 0..4 {
            let mut mark = [0];
            if same {
                file.read(first + place * step, &mut mark)?;
                same = mark[0] == 0x47;
            }
        }
        if same {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Элемент Matroska: номер, длина и содержимое. Длины может и не быть: так пишут на ходу.
struct Element {
    id: u64,
    start: u64,
    body: u64,
    end: Option<u64>,
}

/// Столько кусков бывает в записи на несколько суток.
const MAX_ELEMENTS: usize = 4_000_000;

fn element(file: &impl Bytes, at: u64, limit: u64) -> io::Result<Option<Element>> {
    let mut head = [0; 12];
    let have = limit.saturating_sub(at).min(12) as usize;
    file.read(at, &mut head[..have])?;
    let parsed = || {
        let long = head[0].leading_zeros() as usize + 1;
        let id = head.get(..long).filter(|_| long <= 4)?;
        let id = id.iter().fold(0, |sum, byte| sum << 8 | u64::from(*byte));
        let first = *head.get(long)?;
        let wide = first.leading_zeros() as usize + 1;
        let rest = head.get(long + 1..long + wide).filter(|_| wide <= 8 && long + wide <= have)?;
        let mask = (0xff_u16 >> wide) as u8;
        let whole = rest.iter().fold(u64::from(first & mask), |sum, b| sum << 8 | u64::from(*b));
        let body = at + (long + wide) as u64;
        let end = if whole == (1 << (7 * wide)) - 1 {
            None
        } else {
            Some(body.checked_add(whole).filter(|end| *end <= limit)?)
        };
        Some(Element { id, start: at, body, end })
    };
    Ok(parsed())
}

impl Patches {
    /// Превращает элемент в пустой той же длины.
    fn void(&mut self, one: &Element) -> Option<()> {
        let end = one.end?;
        let wide = (one.body - one.start - 1).min(8);
        let left = end - one.start - 1 - wide;
        if wide == 0 || left >= (1 << (7 * wide)) - 1 {
            return None;
        }
        let long = (left | 1 << (7 * wide)).to_be_bytes();
        self.bytes(one.start, &[&[0xec], &long[8 - wide as usize..]].concat());
        self.zeros(one.start + 1 + wide..end);
        Some(())
    }
}

/// MKV и WebM. `None` — разобрать до конца не вышло.
fn matroska(file: &impl Bytes, size: u64) -> io::Result<Option<Patches>> {
    const SEGMENT: u64 = 0x1853_8067;
    const INFO: u64 = 0x1549_a966;
    const TRACKS: u64 = 0x1654_ae6b;
    const CLUSTER: u64 = 0x1f43_b675;
    const POINTERS: u64 = 0x114d_9b74;
    const TAGS: u64 = 0x1254_c367;
    // Содержание, главы и вложения вроде шрифтов.
    const REST: [u64; 3] = [0x1c53_bb6b, 0x1043_a770, 0x1941_a469];
    let mut patches = Patches::default();
    let mut at = 0;
    for _ in 0..MAX_ELEMENTS {
        if at >= size {
            return Ok(Some(patches));
        }
        let Some(one) = element(file, at, size)? else { return Ok(None) };
        let known = matches!(one.id, SEGMENT | CLUSTER);
        // Внутрь куска без длины заходим: где он кончился, иначе не узнать.
        let Some(end) = one.end.filter(|_| one.id != SEGMENT) else {
            if !known {
                return Ok(None);
            }
            at = one.body;
            continue;
        };
        let done = match one.id {
            TAGS => patches.void(&one),
            INFO | TRACKS | POINTERS => {
                if end - one.body > MAX_HEAD {
                    return Ok(None);
                }
                let mut inner = one.body;
                let mut fine = Some(());
                while inner < end && fine.is_some() {
                    let Some(part) = element(file, inner, end)? else { return Ok(None) };
                    let Some(last) = part.end else { return Ok(None) };
                    fine = match (one.id, part.id) {
                        // Время записи, название, имена файлов и контрольная сумма, которая после
                        // правки уже не сойдётся.
                        (INFO, 0x4461 | 0x7ba9 | 0x7384 | 0x3c_83ab | 0x3e_83bb | 0xbf) => {
                            patches.void(&part)
                        }
                        // Чем писали. Без этих строк файл считают испорченным, поэтому пробелы.
                        (INFO, 0x4d80 | 0x5741) => {
                            if last - part.body > 4096 {
                                return Ok(None);
                            }
                            patches.bytes(part.body, &vec![b' '; (last - part.body) as usize]);
                            Some(())
                        }
                        (POINTERS, 0xbf) => patches.void(&part),
                        // Указатель на подписи, которых больше нет.
                        (POINTERS, 0x4dbb) if leads_to_tags(file, &part, last)? => {
                            patches.void(&part)
                        }
                        (TRACKS, 0xae) => pictures_or_sound(file, &part, last)?,
                        _ => Some(()),
                    };
                    inner = last;
                }
                fine
            }
            // Содержимое куска, у которого нет длины, тоже попадает сюда.
            _ => Some(()),
        };
        let odd = one.id > 0x1000_0000 && one.id != 0x1a45_dfa3 && !known;
        if done.is_none()
            || odd && !REST.contains(&one.id) && !matches!(one.id, INFO | TRACKS | TAGS | POINTERS)
        {
            return Ok(None);
        }
        at = end;
    }
    Ok(None)
}

fn leads_to_tags(file: &impl Bytes, pointer: &Element, end: u64) -> io::Result<bool> {
    let mut at = pointer.body;
    while let Some(one) = element(file, at, end)? {
        let Some(last) = one.end else { break };
        if one.id == 0x53ab && last - one.body == 4 {
            let mut id = [0; 4];
            file.read(one.body, &mut id)?;
            return Ok(id == [0x12, 0x54, 0xc3, 0x67]);
        }
        at = last;
    }
    Ok(false)
}

/// Дорожка с данными камеры лежит среди кадров, и отсюда её не стереть.
fn pictures_or_sound(file: &impl Bytes, track: &Element, end: u64) -> io::Result<Option<()>> {
    let mut at = track.body;
    while at < end {
        let Some(one) = element(file, at, end)? else { return Ok(None) };
        let Some(last) = one.end else { return Ok(None) };
        if one.id == 0x83 {
            let mut kind = [0];
            if last - one.body != 1 {
                return Ok(None);
            }
            file.read(one.body, &mut kind)?;
            // Видео, звук, оба сразу, заставка и субтитры.
            return Ok(matches!(kind[0], 1 | 2 | 3 | 0x10 | 0x11).then_some(()));
        }
        at = last;
    }
    Ok(None)
}

/// AVI: куски с именем и длиной. Описания превращаем в пустое место.
fn avi(file: &impl Bytes, size: u64) -> io::Result<Option<Patches>> {
    let mut patches = Patches::default();
    let mut at = 0;
    for _ in 0..MAX_BOXES {
        if at >= size {
            return Ok(Some(patches));
        }
        let mut head = [0; 12];
        let have = (size - at).min(12) as usize;
        file.read(at, &mut head[..have])?;
        let length = u64::from(u32::from_le_bytes([head[4], head[5], head[6], head[7]]));
        // Куски выровнены по чётным местам, а последний бывает оборван.
        let end = (at + 8 + length + length % 2).min(size);
        let name = &head[..4];
        if have < 8 {
            patches.zeros(at..size);
            return Ok(Some(patches));
        }
        let inside =
            name == b"RIFF" || name == b"LIST" && matches!(&head[8..12], b"hdrl" | b"strl");
        if inside && have == 12 {
            at += 12;
            continue;
        }
        let film = name == b"LIST" && matches!(&head[8..12], b"movi" | b"odml");
        if !film && !matches!(name, b"avih" | b"idx1" | b"strh" | b"strf" | b"indx" | b"vprp") {
            patches.bytes(at, b"JUNK");
            patches.zeros(at + 8..end);
        }
        at = end;
    }
    Ok(None)
}

/// Стирает время создания и правки. Оно лежит в начале трёх разных коробок одинаково.
fn times(part: &Part, one: &Atom, patches: &mut Patches) -> Option<()> {
    let at = one.body().start;
    let wide = part.slice(at..at + 1)?[0] == 1;
    let length = if wide { 16 } else { 8 };
    part.slice(at + 4..at + 4 + length).filter(|_| at + 4 + length <= one.end)?;
    patches.zeros(at + 4..at + 4 + length);
    Some(())
}

fn movie(
    part: &Part,
    moov: &Atom,
    patches: &mut Patches,
    (sound, fragments): (bool, bool),
    size: u64,
) -> Option<()> {
    for one in part.inside(moov.body())? {
        match &one.kind {
            b"mvhd" => times(part, &one, patches)?,
            b"trak" => track(part, &one, patches, fragments, size)?,
            b"mvex" | b"iods" | b"pssh" => {}
            // Сжатое описание: что внутри, отсюда не видно.
            b"cmov" => return None,
            // У музыки здесь название и исполнитель: их оставляем, а место записи нет.
            b"udta" if sound => {
                for one in part.inside(one.body())? {
                    if &one.kind != b"meta" {
                        patches.erase(&one);
                    }
                }
            }
            _ => patches.erase(&one),
        }
    }
    Some(())
}

fn find(boxes: &[Atom], kind: &[u8; 4]) -> Option<Atom> {
    boxes.iter().find(|one| one.kind == *kind).copied()
}

fn track(
    part: &Part,
    trak: &Atom,
    patches: &mut Patches,
    fragments: bool,
    size: u64,
) -> Option<()> {
    let boxes = part.inside(trak.body())?;
    let media = find(&boxes, b"mdia")?;
    let inner = part.inside(media.body())?;
    let handler = find(&inner, b"hdlr")?.body().start;
    let kind = part.slice(handler + 8..handler + 12)?;
    let shown = [b"vide", b"soun", b"text", b"sbtl", b"subt", b"subp", b"clcp", b"pict", b"auxv"];
    if !shown.iter().any(|known| *known == kind) {
        // Дорожка с координатами, поворотами камеры или временем съёмки. Сами данные лежат среди
        // кадров, поэтому стираем и их.
        if fragments {
            return None;
        }
        samples(part, &inner, patches, size)?;
        patches.erase(trak);
        return Some(());
    }
    for one in &boxes {
        match &one.kind {
            b"tkhd" => times(part, one, patches)?,
            b"mdia" | b"edts" | b"tref" | b"tapt" | b"trgr" | b"clip" | b"matt" | b"load"
            | b"imap" => {}
            _ => patches.erase(one),
        }
    }
    for one in &inner {
        match &one.kind {
            b"mdhd" => times(part, one, patches)?,
            // После вида дорожки идёт имя того, кто её записал.
            b"hdlr" => patches.zeros((one.body().start + 24).min(one.end)..one.end),
            b"minf" | b"elng" => {}
            _ => patches.erase(one),
        }
    }
    Some(())
}

/// Стирает данные дорожки: место каждого куска знает таблица.
fn samples(part: &Part, media: &[Atom], patches: &mut Patches, size: u64) -> Option<()> {
    let inner = part.inside(find(media, b"minf")?.body())?;
    let table = part.inside(find(&inner, b"stbl")?.body())?;
    let place = |kind| Some(find(&table, kind)?.body());
    let sizes = place(b"stsz")?;
    let (same, total) = (part.u32(sizes.start + 4)?, part.u32(sizes.start + 8)?);
    let runs = place(b"stsc")?;
    let (chunks, wide) = match place(b"stco") {
        Some(chunks) => (chunks, 4),
        None => (place(b"co64")?, 8),
    };
    // Числа в таблицах мог написать кто угодно: больше, чем места в них, быть не может.
    let fits = |range: &Range<u64>, head: u64, count: u64, each: u64| {
        count.checked_mul(each).is_some_and(|need| need <= range.end - range.start - head)
    };
    let (run_count, count) = (part.u32(runs.start + 4)?, part.u32(chunks.start + 4)?);
    if same == 0 && !fits(&sizes, 12, total, 4)
        || !fits(&runs, 8, run_count, 12)
        || !fits(&chunks, 8, count, wide)
    {
        return None;
    }
    let (mut sample, mut run, mut each) = (0, 0, 0);
    for chunk in 0..count {
        while run < run_count && part.u32(runs.start + 8 + run * 12)? <= chunk + 1 {
            each = part.u32(runs.start + 12 + run * 12)?;
            run += 1;
        }
        let at = chunks.start + 8 + chunk * wide;
        let start = if wide == 8 { part.u64(at)? } else { part.u32(at)? };
        let last = (sample + each).min(total);
        let length = if same > 0 {
            (last - sample).checked_mul(same)?
        } else {
            let mut sum = 0;
            for one in sample..last {
                sum += part.u32(sizes.start + 12 + one * 4)?;
            }
            sum
        };
        sample = last;
        let end = start.checked_add(length).filter(|end| *end <= size)?;
        patches.zeros(start..end);
    }
    (sample == total).then_some(())
}

/// Кусок видео, которое писали частями.
fn fragment(part: &Part, moof: &Atom, patches: &mut Patches) -> Option<()> {
    for one in part.inside(moof.body())? {
        match &one.kind {
            b"mfhd" | b"pssh" => {}
            b"traf" => {
                for one in part.inside(one.body())? {
                    if matches!(&one.kind, b"udta" | b"meta" | b"uuid") {
                        patches.erase(&one);
                    }
                }
            }
            _ => patches.erase(&one),
        }
    }
    Some(())
}

/// Снимок HEIC: Exif и XMP лежат в нём отдельными предметами. Поворот записан не там, так что
/// картинка без них не меняется.
fn items(part: &Part, meta: &Atom, patches: &mut Patches, size: u64) -> Option<()> {
    let boxes = part.inside(meta.body().start + 4..meta.end)?;
    let mut hidden = Vec::new();
    let infos = find(&boxes, b"iinf")?.body();
    let wide = part.slice(infos.start..infos.start + 1)?[0] > 0;
    for one in part.inside(infos.start + if wide { 8 } else { 6 }..infos.end)? {
        let at = one.body().start;
        let (id, kind) = match part.slice(at..at + 1)?[0] {
            2 => (part.uint(at + 4, 2)?, at + 8),
            3 => (part.uint(at + 4, 4)?, at + 10),
            // Так записывали до телефонов: вид предмета там не назван.
            _ => return None,
        };
        if matches!(part.slice(kind..kind + 4)?, b"Exif" | b"mime" | b"uri ") {
            hidden.push(id);
        }
    }
    for one in &boxes {
        if matches!(&one.kind, b"uuid" | b"udta" | b"xml " | b"bxml") {
            patches.erase(one);
        }
    }
    if hidden.is_empty() {
        return Some(());
    }
    let table = find(&boxes, b"iloc")?.body();
    let version = part.slice(table.start..table.start + 1)?[0];
    let sizes = part.uint(table.start + 4, 2)?;
    let (offset, length, base) = (sizes >> 12, sizes >> 8 & 15, sizes >> 4 & 15);
    let index = if version > 0 { sizes & 15 } else { 0 };
    let id_size = if version < 2 { 2 } else { 4 };
    let mut at = table.start + 6;
    let mut take = |size: u64| {
        let number = part.uint(at, size).filter(|_| at + size <= table.end)?;
        at += size;
        Some(number)
    };
    let mut left: BTreeSet<_> = hidden.iter().copied().collect();
    for _ in 0..take(id_size)? {
        let id = take(id_size)?;
        let way = if version > 0 { take(2)? & 15 } else { 0 };
        let source = take(2)?;
        let start = take(base)?;
        let ours = hidden.contains(&id);
        // Данные в другом файле или собранные из других предметов стереть отсюда нельзя.
        let from = match way {
            0 => Some((0, size)),
            1 => find(&boxes, b"idat").map(|one| (one.body().start, one.end)),
            _ => None,
        };
        if ours && (source != 0 || from.is_none()) {
            return None;
        }
        for _ in 0..take(2)? {
            take(index)?;
            let (place, long) = (take(offset)?, take(length)?);
            if let Some((zero, end)) = from.filter(|_| ours) {
                let first = zero.checked_add(start)?.checked_add(place)?;
                // Нулевая длина означает «до конца».
                let last = if long == 0 { end } else { first.checked_add(long)? };
                if first > last || last > end {
                    return None;
                }
                patches.zeros(first..last);
            }
        }
        if ours && !left.remove(&id) {
            // Один и тот же номер дважды: какое из мест настоящее, не понять.
            return None;
        }
    }
    left.is_empty().then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        [&(body.len() as u32 + 8).to_be_bytes(), kind.as_slice(), body].concat()
    }

    fn ints(list: &[u32]) -> Vec<u8> {
        list.iter().flat_map(|n| n.to_be_bytes()).collect()
    }

    fn clean(file: &[u8]) -> Look<Vec<u8>> {
        let read = |at: u64, into: &mut [u8]| -> io::Result<()> {
            let part = file.get(at as usize..).and_then(|rest| rest.get(..into.len()));
            into.copy_from_slice(part.ok_or(io::ErrorKind::UnexpectedEof)?);
            Ok(())
        };
        match scrub(&read, file.len() as u64).unwrap() {
            Look::Other => Look::Other,
            Look::Odd => Look::Odd,
            Look::Known(patches) => {
                let mut whole = file.to_vec();
                patches.apply(0, &mut whole);
                // По кускам выходит то же самое: так файл и уходит.
                for piece in [1, 7, 1000] {
                    let mut parts = file.to_vec();
                    for (index, part) in parts.chunks_mut(piece).enumerate() {
                        patches.apply((index * piece) as u64, part);
                    }
                    assert_eq!(parts, whole);
                }
                Look::Known(whole)
            }
        }
    }

    fn track(handler: &[u8; 4], sizes: &[u32], chunk: u32) -> Vec<u8> {
        let table = make(
            b"stbl",
            &[
                make(b"stsz", &ints(&[&[0, 0, sizes.len() as u32], sizes].concat())),
                make(b"stsc", &ints(&[0, 1, 1, sizes.len() as u32, 1])),
                make(b"stco", &ints(&[0, 1, chunk])),
            ]
            .concat(),
        );
        let handler = [&[0; 8], handler.as_slice(), &[0; 12], b"SECRET Core Media\0"].concat();
        let media = [
            make(b"mdhd", &ints(&[0, 0x5ec2e700, 0x5ec2e701, 600, 100, 0])),
            make(b"hdlr", &handler),
            make(b"minf", &table),
        ];
        make(
            b"trak",
            &[
                make(b"tkhd", &ints(&[7, 0x5ec2e700, 0x5ec2e701, 1, 0, 100])),
                make(b"mdia", &media.concat()),
                make(b"udta", &make(b"name", b"SECRET")),
            ]
            .concat(),
        )
    }

    pub fn film() -> Vec<u8> {
        let build = |start: u32| {
            let moov = make(
                b"moov",
                &[
                    make(b"mvhd", &ints(&[0, 0x5ec2e700, 0x5ec2e701, 600, 100])),
                    track(b"vide", &[5, 5], start),
                    track(b"meta", &[6, 7], start + 10),
                    make(b"meta", b"SECRET com.apple.quicktime.location.ISO6709"),
                    make(b"udta", &make(b"\xa9xyz", b"SECRET+55.75+037.61/")),
                ]
                .concat(),
            );
            [make(b"ftyp", b"isom\0\0\0\0"), moov, make(b"uuid", b"SECRET xmp")].concat()
        };
        let start = build(0).len() as u32 + 8;
        [build(start), make(b"mdat", b"imageIMAGESECRETSECRET!sound"), b"SECRET tail".to_vec()]
            .concat()
    }

    fn has(data: &[u8], text: &[u8]) -> bool {
        data.windows(text.len()).any(|part| part == text)
    }

    #[test]
    fn a_film_loses_the_place_and_the_time_but_not_the_picture() {
        let film = film();
        let Look::Known(clean) = clean(&film) else {
            panic!("обычное видео не разобрали")
        };
        assert_eq!(clean.len(), film.len());
        assert!(!has(&clean, b"SECRET") && !has(&clean, &[0x5e, 0xc2, 0xe7]));
        assert!(has(&clean, b"imageIMAGE") && has(&clean, b"sound") && has(&clean, b"vide"));
        // Второй раз убирать нечего.
        assert_eq!(super::tests::clean(&clean), Look::Known(clean.clone()));
    }

    #[test]
    fn music_keeps_its_title() {
        let tags = [make(b"meta", b"\0\0\0\0title"), make(b"loci", b"SECRET")].concat();
        let moov = make(b"moov", &make(b"udta", &tags));
        let file = [make(b"ftyp", b"M4A \0\0\0\0"), moov].concat();
        let Look::Known(clean) = clean(&file) else { panic!() };
        assert!(has(&clean, b"title") && !has(&clean, b"SECRET"));
    }

    pub fn photo() -> Vec<u8> {
        let info = |id: u8, kind: &[u8; 4]| {
            make(b"infe", &[&[2, 0, 0, 0, 0, id, 0, 0], kind.as_slice(), b"\0"].concat())
        };
        let infos =
            [&[0, 0, 0, 0, 0, 3][..], &info(1, b"hvc1"), &info(2, b"Exif"), &info(3, b"mime")];
        let build = |start: u32| {
            let place = |id: u8, at: u32, long: u32| {
                [&[0, id, 0, 0, 0, 1][..], &ints(&[at, long])].concat()
            };
            let places = [
                &[0, 0, 0, 0, 0x44, 0, 0, 3][..],
                &place(1, start, 5),
                &place(2, start + 5, 6),
                &place(3, start + 11, 6),
            ];
            let inner = [make(b"iinf", &infos.concat()), make(b"iloc", &places.concat())].concat();
            let meta = make(b"meta", &[&[0; 4][..], &inner].concat());
            [make(b"ftyp", b"heic\0\0\0\0"), meta].concat()
        };
        let start = build(0).len() as u32 + 8;
        [build(start), make(b"mdat", b"imageSECRETSECRET"), make(b"mpvd", b"SECRET")].concat()
    }

    #[test]
    fn a_photo_loses_its_exif() {
        let photo = photo();
        let Look::Known(clean) = clean(&photo) else {
            panic!("обычный снимок не разобрали")
        };
        assert!(!has(&clean, b"SECRET") && has(&clean, b"image") && clean.len() == photo.len());
    }

    #[test]
    fn what_is_not_a_film_is_left_alone_and_what_is_broken_is_reported() {
        assert_eq!(clean(b"%PDF-1.7 just a document"), Look::Other);
        assert_eq!(clean(b""), Look::Other);
        let film = film();
        let moov = film.windows(4).position(|part| part == b"moov").unwrap();
        let mut broken = film.clone();
        // Дорожка с координатами ведёт за конец файла.
        let last = film.windows(4).rposition(|part| part == b"stco").unwrap();
        broken[last + 12..last + 16].fill(0xff);
        assert_eq!(clean(&broken), Look::Odd);
        let mut packed = film;
        packed[moov + 8..moov + 12].copy_from_slice(b"cmov");
        assert_eq!(clean(&packed), Look::Odd);
    }

    fn piece(id: &[u8], body: &[u8]) -> Vec<u8> {
        let long = (body.len() as u32 | 1 << 28).to_be_bytes();
        [id, &long, body].concat()
    }

    pub fn mkv(endless: bool) -> Vec<u8> {
        let info = [
            piece(&[0xbf], b"SECR"),
            piece(&[0x2a, 0xd7, 0xb1], &[15, 66, 64]),
            piece(&[0x44, 0x61], b"SECRET!!"),
            piece(&[0x7b, 0xa9], b"SECRET title"),
            piece(&[0x4d, 0x80], b"SECRET phone"),
            piece(&[0x57, 0x41], b"SECRET phone 16"),
        ];
        let track =
            |kind: u8| piece(&[0xae], &[piece(&[0xd7], &[1]), piece(&[0x83], &[kind])].concat());
        let tracks = [track(1), track(2)].concat();
        let frames = [piece(&[0xe7], &[0]), piece(&[0xa3], b"image"), piece(&[0xa3], b"sound")];
        let open = |id: &[u8], body: Vec<u8>| {
            if endless {
                [id, &[1, 255, 255, 255, 255, 255, 255, 255], &body].concat()
            } else {
                piece(id, &body)
            }
        };
        let pointer = |id: &[u8]| piece(&[0x4d, 0xbb], &piece(&[0x53, 0xab], id));
        let pointers = [pointer(&[0x15, 0x49, 0xa9, 0x66]), pointer(&[0x12, 0x54, 0xc3, 0x67])];
        let inner = [
            piece(&[0x11, 0x4d, 0x9b, 0x74], &pointers.concat()),
            piece(&[0x15, 0x49, 0xa9, 0x66], &info.concat()),
            piece(&[0x16, 0x54, 0xae, 0x6b], &tracks),
            open(&[0x1f, 0x43, 0xb6, 0x75], frames.concat()),
            open(&[0x1f, 0x43, 0xb6, 0x75], frames.concat()),
            piece(&[0x12, 0x54, 0xc3, 0x67], b"SECRET location"),
        ];
        let head = piece(&[0x1a, 0x45, 0xdf, 0xa3], &piece(&[0x42, 0x82], b"webm"));
        [head, open(&[0x18, 0x53, 0x80, 0x67], inner.concat())].concat()
    }

    pub fn old_film() -> Vec<u8> {
        let chunk = |name: &[u8; 4], body: &[u8]| {
            let mut all = [name, &(body.len() as u32).to_le_bytes()[..], body].concat();
            all.resize(all.len().next_multiple_of(2), 0);
            all
        };
        let head = [
            &b"hdrl"[..],
            &chunk(b"avih", b"size"),
            &chunk(b"IDIT", b"SECRET day"),
            &chunk(
                b"LIST",
                &[&b"strl"[..], &chunk(b"strh", b"vids"), &chunk(b"strd", b"SECRET")].concat(),
            ),
        ];
        let body = [
            &b"AVI "[..],
            &chunk(b"LIST", &head.concat()),
            &chunk(b"LIST", b"INFOSECRET camera"),
            &chunk(b"JUNK", b"SECRET"),
            &chunk(b"LIST", b"moviimagesound"),
            &chunk(b"idx1", b"index"),
        ];
        chunk(b"RIFF", &body.concat())
    }

    #[test]
    fn other_films_lose_the_same() {
        for film in [mkv(false), mkv(true), old_film()] {
            let Look::Known(clean) = clean(&film) else {
                panic!("обычное видео не разобрали")
            };
            assert_eq!(clean.len(), film.len());
            assert!(!has(&clean, b"SECR") && !has(&clean, &[0x12, 0x54, 0xc3, 0x67]));
            assert!(has(&clean, b"image") && has(&clean, b"sound"));
            assert_eq!(super::tests::clean(&clean), Look::Known(clean.clone()));
        }
        // Дорожку с данными камеры и записи видеокамер сами не чистим, а спрашиваем.
        let mut data = mkv(false);
        let kind = data.windows(6).position(|part| part == [0x83, 0x10, 0, 0, 1, 1]).unwrap();
        data[kind + 5] = 0x21;
        assert_eq!(clean(&data), Look::Odd);
        let stream: Vec<u8> = (0..188 * 5).map(|at| if at % 188 == 0 { 0x47 } else { 1 }).collect();
        assert_eq!(clean(&stream), Look::Odd);
    }

    /// Чужой файл бывает каким угодно: разбор не должен ни упасть, ни зависнуть.
    #[test]
    fn spoiled_files_do_not_break_it() {
        for whole in [film(), photo(), mkv(false), mkv(true), old_film()] {
            for at in 0..whole.len() {
                for value in [0, 1, 0x7f, 0xff] {
                    let mut spoiled = whole.clone();
                    spoiled[at] = value;
                    clean(&spoiled);
                }
                clean(&whole[..at]);
            }
            crate::spoil::spoil(&whole, 20_000, |bad| {
                clean(bad);
            });
        }
    }
}
