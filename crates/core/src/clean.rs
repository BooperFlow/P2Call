//! Убирает из фото скрытые данные: место и время съёмки, модель камеры, подписи и приклеенное
//! видео. Сама картинка не пересжимается, её байты остаются прежними.
//!
//! Оставляем только то, что нужно, чтобы показать картинку. Чего не знаем, то выбрасываем.

/// `None` — устройство файла непонятно, и ручаться за него нельзя.
pub(crate) fn clean(data: &[u8]) -> Option<Vec<u8>> {
    match data {
        [0xff, 0xd8, ..] => jpeg(data),
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => png(data),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => webp(data),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => gif(data),
        _ => None,
    }
}

// -------------------------------------------------------------------- JPEG

fn jpeg(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![0xff, 0xd8];
    let mut turned = None;
    let mut at = 2;
    let mut shown = false;
    loop {
        // Перед меткой допустимы лишние 0xff.
        while data.get(at) == Some(&0xff) && data.get(at + 1) == Some(&0xff) {
            at += 1;
        }
        let Some([0xff, mark]) = data.get(at..at + 2) else {
            // Обрезанный снимок всё ещё можно показать.
            return shown.then_some(out);
        };
        let mark = *mark;
        if mark == 0xd9 {
            out.extend([0xff, 0xd9]);
            // После конца телефоны дописывают видео и уменьшенные копии со своими данными.
            return shown.then_some(out);
        }
        let size = usize::from(u16::from_be_bytes(data.get(at + 2..at + 4)?.try_into().ok()?));
        let part = data.get(at..at + 2 + size).filter(|_| size >= 2)?;
        let body = &part[4..];
        at += part.len();
        let keep = match mark {
            0xe0 => body.starts_with(b"JFIF\0"),
            0xe1 => {
                turned = turned.or_else(|| orientation(body.strip_prefix(b"Exif\0\0")?));
                false
            }
            0xe2 => body.starts_with(b"ICC_PROFILE\0"),
            0xee => body.starts_with(b"Adobe"),
            0xe3..=0xed | 0xef | 0xfe => false,
            _ => true,
        };
        if mark == 0xda || (0xc0..=0xcf).contains(&mark) {
            // Поворот нужен до самой картинки, иначе портрет ляжет набок.
            if let Some(turn) = turned.take().filter(|turn| (2..=8).contains(turn)) {
                out.extend(turn_mark(turn));
            }
        }
        if keep {
            out.extend_from_slice(part);
        }
        if mark == 0xda {
            shown = true;
            let rest = &data[at..];
            let end = rest
                .windows(2)
                .position(|two| two[0] == 0xff && !matches!(two[1], 0 | 0xd0..=0xd7 | 0xff))
                .unwrap_or(rest.len());
            out.extend_from_slice(&rest[..end]);
            at += end;
        }
    }
}

/// Как повёрнут снимок: единственное, что нужно из данных камеры.
fn orientation(tiff: &[u8]) -> Option<u8> {
    let little = match tiff.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let two = |at: usize| {
        let bytes = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if little { u16::from_le_bytes(bytes) } else { u16::from_be_bytes(bytes) })
    };
    let start = {
        let bytes = tiff.get(4..8)?.try_into().ok()?;
        (if little { u32::from_le_bytes(bytes) } else { u32::from_be_bytes(bytes) }) as usize
    };
    let count = usize::from(two(start)?);
    let entries = (0..count).map(|entry| start + 2 + entry * 12);
    let found = entries.into_iter().find(|entry| two(*entry) == Some(0x0112))?;
    two(found + 8)?.try_into().ok()
}

/// Данные камеры, в которых нет ничего, кроме поворота.
fn turn_mark(turn: u8) -> Vec<u8> {
    let mut mark = vec![0xff, 0xe1, 0, 34];
    mark.extend(b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0");
    mark.extend([turn, 0, 0, 0, 0, 0, 0]);
    mark
}

// -------------------------------------------------------------------- PNG

fn png(data: &[u8]) -> Option<Vec<u8>> {
    const KEEP: [&[u8; 4]; 18] = [
        b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"cICP",
        b"sBIT", b"bKGD", b"pHYs", b"acTL", b"fcTL", b"fdAT", b"mDCV", b"cLLI",
    ];
    let mut out = data[..8].to_vec();
    let mut at = 8;
    loop {
        let size = u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize;
        let part = data.get(at..at.checked_add(size)?.checked_add(12)?)?;
        let kind = &part[4..8];
        if KEEP.iter().any(|known| *known == kind) {
            out.extend_from_slice(part);
        }
        if kind == b"IEND" {
            return Some(out);
        }
        at += part.len();
    }
}

// -------------------------------------------------------------------- WebP

fn webp(data: &[u8]) -> Option<Vec<u8>> {
    const KEEP: [&[u8; 4]; 7] = [b"VP8X", b"VP8 ", b"VP8L", b"ALPH", b"ANIM", b"ANMF", b"ICCP"];
    let mut out = data[..12].to_vec();
    let end = u32::from_le_bytes(data[4..8].try_into().ok()?) as usize;
    let mut rest = data.get(12..end.checked_add(8)?)?;
    while !rest.is_empty() {
        let size = u32::from_le_bytes(rest.get(4..8)?.try_into().ok()?) as usize;
        let size = size.checked_add(size % 2)?.checked_add(8)?;
        let (part, next) = rest.split_at_checked(size)?;
        rest = next;
        if KEEP.iter().any(|known| *known == &part[..4]) {
            let start = out.len();
            out.extend_from_slice(part);
            if part.starts_with(b"VP8X") {
                // Больше не обещаем данных камеры и подписей.
                *out.get_mut(start + 8)? &= !0b1100;
            }
        }
    }
    let size = u32::try_from(out.len() - 8).ok()?;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    Some(out)
}

// -------------------------------------------------------------------- GIF

fn gif(data: &[u8]) -> Option<Vec<u8>> {
    /// Где кончается палитра, если она есть.
    fn palette(flags: u8) -> usize {
        if flags & 0x80 == 0 { 0 } else { 3 << ((flags & 7) + 1) }
    }
    /// Где кончается цепочка блоков.
    fn blocks(data: &[u8], mut at: usize) -> Option<usize> {
        loop {
            let size = usize::from(*data.get(at)?);
            at += 1 + size;
            if size == 0 {
                return Some(at);
            }
        }
    }
    let mut at = 13 + palette(*data.get(10)?);
    let mut out = data.get(..at)?.to_vec();
    loop {
        let end = match data.get(at)? {
            0x3b => {
                out.push(0x3b);
                return Some(out);
            }
            0x2c => blocks(data, at + 10 + palette(*data.get(at + 9)?) + 1)?,
            0x21 => blocks(data, at + 2)?,
            _ => return None,
        };
        let part = data.get(at..end)?;
        at = end;
        let keep = match part {
            [0x21, 0xf9, ..] => true,
            // Сколько раз повторять.
            [0x21, 0xff, 11, name @ ..] => {
                name.starts_with(b"NETSCAPE2.0") || name.starts_with(b"ANIMEXTS1.0")
            }
            [0x21, ..] => false,
            _ => true,
        };
        if keep {
            out.extend_from_slice(part);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"55.7558N 37.6173E";

    fn has_secret(data: &[u8]) -> bool {
        data.windows(SECRET.len()).any(|part| part == SECRET)
    }

    fn segment(mark: u8, body: &[u8]) -> Vec<u8> {
        let size = u16::try_from(body.len() + 2).unwrap().to_be_bytes();
        [&[0xff, mark], &size[..], body].concat()
    }

    fn exif(little: bool, turn: u8) -> Vec<u8> {
        let mut body = b"Exif\0\0".to_vec();
        body.extend(match little {
            true => {
                [&b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0"[..], &[turn, 0, 0, 0]].concat()
            }
            false => {
                [&b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01"[..], &[0, turn, 0, 0]].concat()
            }
        });
        body.extend([0; 4]);
        body.extend(SECRET);
        body
    }

    #[test]
    fn jpeg_keeps_the_picture_and_the_turn_but_not_the_place() {
        let scan = [&segment(0xda, &[1, 2, 3])[..], &[7, 0xff, 0, 8, 0xff, 0xd3, 9]].concat();
        let icc = segment(0xe2, b"ICC_PROFILE\0\x01\x01colors");
        for little in [false, true] {
            let photo = [
                &[0xff, 0xd8][..],
                &segment(0xe0, b"JFIF\0..."),
                &segment(0xe1, &exif(little, 6)),
                &segment(0xe1, &[b"http://ns.adobe.com/xap/1.0/\0", SECRET].concat()),
                &icc,
                &segment(0xe2, &[b"MPF\0", SECRET].concat()),
                &segment(0xed, SECRET),
                &segment(0xfe, SECRET),
                &segment(0xdb, &[5; 65]),
                &segment(0xc2, &[8, 0, 1, 0, 1]),
                &scan,
                &segment(0xc4, &[4; 9]),
                &scan,
                &[0xff, 0xd9],
                SECRET,
            ]
            .concat();
            let cleaned = clean(&photo).unwrap();
            assert!(!has_secret(&cleaned));
            let want = [
                &[0xff, 0xd8][..],
                &segment(0xe0, b"JFIF\0..."),
                &icc,
                &segment(0xdb, &[5; 65]),
                &turn_mark(6),
                &segment(0xc2, &[8, 0, 1, 0, 1]),
                &scan,
                &segment(0xc4, &[4; 9]),
                &scan,
                &[0xff, 0xd9],
            ]
            .concat();
            assert_eq!(cleaned, want);
            assert_eq!(clean(&cleaned).unwrap(), cleaned, "второй раз убирать нечего");
        }
        let mark = turn_mark(8);
        assert_eq!(mark.len(), 2 + usize::from(u16::from_be_bytes([mark[2], mark[3]])));
        assert_eq!(orientation(&mark[10..]), Some(8));
    }

    #[test]
    fn png_webp_and_gif_lose_only_the_hidden_part() {
        let chunk = |kind: &[u8], body: &[u8]| {
            [&u32::try_from(body.len()).unwrap().to_be_bytes()[..], kind, body, b"CRC!"].concat()
        };
        let head = b"\x89PNG\r\n\x1a\n".to_vec();
        let (start, picture, end) =
            (chunk(b"IHDR", &[1; 13]), chunk(b"IDAT", &[2; 40]), chunk(b"IEND", b""));
        let photo = [
            &head[..],
            &start,
            &chunk(b"eXIf", SECRET),
            &chunk(b"iTXt", SECRET),
            &picture,
            &chunk(b"tIME", SECRET),
            &end,
            SECRET,
        ]
        .concat();
        assert_eq!(clean(&photo).unwrap(), [head, start, picture, end].concat());

        let chunk = |kind: &[u8], body: &[u8]| {
            let size = u32::try_from(body.len()).unwrap().to_le_bytes();
            [kind, &size, body, &[0][..body.len() % 2]].concat()
        };
        let whole = |body: Vec<u8>| {
            let size = u32::try_from(body.len() + 4).unwrap().to_le_bytes();
            [&b"RIFF"[..], &size, b"WEBP", &body].concat()
        };
        let picture = chunk(b"VP8 ", &[3; 33]);
        let flags = |flags| chunk(b"VP8X", &[flags, 0, 0, 0, 1, 0, 0, 1, 0, 0]);
        let photo = whole(
            [&flags(0x2c)[..], &picture, &chunk(b"EXIF", SECRET), &chunk(b"XMP ", SECRET)].concat(),
        );
        assert_eq!(clean(&photo).unwrap(), whole([flags(0x20), picture].concat()));

        let head = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff";
        let again = b"\x21\xff\x0bNETSCAPE2.0\x03\x01\0\0\0";
        let shot = b"\x21\xf9\x04\0\0\0\0\0\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0";
        let words = [&[0x21, 0xfe, SECRET.len() as u8][..], SECRET, &[0]].concat();
        let photo = [&head[..], &words, again, shot, b"\x3b", SECRET].concat();
        assert_eq!(clean(&photo).unwrap(), [&head[..], again, shot, b"\x3b"].concat());
    }

    #[test]
    fn broken_files_are_refused_without_a_panic() {
        let photo = [
            &[0xff, 0xd8][..],
            &segment(0xe1, &exif(true, 3)),
            &segment(0xc0, &[8, 0, 1, 0, 1]),
            &segment(0xda, &[1]),
            &[1, 2, 3],
        ]
        .concat();
        assert!(clean(&photo).is_some(), "обрезанный снимок показать можно");
        let png = b"\x89PNG\r\n\x1a\n\xff\xff\xff\xffIDAT".to_vec();
        let webp = b"RIFF\xff\xff\xff\xffWEBPVP8X\x01\0\0\0".to_vec();
        let gif = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff\x2c\0\0".to_vec();
        for file in [photo, png, webp, gif, Vec::new()] {
            for end in 0..file.len() {
                let _ = clean(&file[..end]);
                let mut other = file.clone();
                other[end] ^= 0xff;
                let _ = clean(&other);
            }
            crate::spoil::spoil(&file, 5000, |bad| {
                let _ = clean(bad);
            });
        }
        assert!(clean(b"BM......").is_none());
    }
}
