//! Одноразовая ссылка для знакомства: случайный секрет, срок и свои узлы, если они необычные.
//!
//! Ни имени, ни ключа, ни адресов баз в ней нет.

use anyhow::{Result, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use p2c_crypto::{Secret, digest};
use qrcode::{Color, EcLevel, QrCode};

const SCHEME: &str = "p2call:";
const VERSION: u8 = 1;
const CHECK: usize = 4;
const SECRET: usize = 32;

pub(super) struct Invite {
    pub secret: Secret,
    /// До какого времени действует, в секундах.
    pub until: u32,
    /// Узлы, которые слушает хозяин ссылки; пусто — обычные.
    pub nodes: Vec<String>,
}

impl Invite {
    pub fn write(&self) -> String {
        let nodes = self.nodes.join(" ");
        let until = self.until.to_be_bytes();
        let mut bytes =
            [&[VERSION], &self.secret.as_bytes()[..], &until, nodes.as_bytes()].concat();
        let check = digest(&bytes);
        bytes.extend_from_slice(&check[..CHECK]);
        format!("{SCHEME}{}", URL_SAFE_NO_PAD.encode(bytes))
    }

    pub fn read(text: &str) -> Result<Self> {
        const BROKEN: &str = "Ссылка повреждена: скопируйте её целиком";
        // Мессенджеры любят переносить длинные ссылки и добавлять к ним текст.
        let Some((_, rest)) = text.split_once(SCHEME) else {
            bail!("Это не ссылка для знакомства в P2Call");
        };
        let code: String = rest.chars().filter(|letter| !letter.is_whitespace()).collect();
        let Ok(bytes) = URL_SAFE_NO_PAD.decode(code) else { bail!(BROKEN) };
        let Some((data, check)) = bytes.split_last_chunk::<CHECK>() else { bail!(BROKEN) };
        if digest(data)[..CHECK] != *check || bytes.len() > 2000 {
            bail!(BROKEN);
        }
        if data[0] != VERSION {
            bail!("Ссылка создана в более новой версии: обновите приложение");
        }
        let Some((secret, rest)) = data[1..].split_first_chunk::<SECRET>() else { bail!(BROKEN) };
        let Some((until, nodes)) = rest.split_first_chunk::<4>() else { bail!(BROKEN) };
        let Ok(nodes) = std::str::from_utf8(nodes) else { bail!(BROKEN) };
        Ok(Self {
            secret: Secret::from_bytes(secret)?,
            until: u32::from_be_bytes(*until),
            nodes: nodes.split(' ').filter(|node| !node.is_empty()).map(str::to_owned).collect(),
        })
    }
}

/// QR-код построчно: «1» — тёмная клетка.
pub fn picture(text: &str) -> Result<Vec<String>> {
    let code = QrCode::with_error_correction_level(text, EcLevel::M)?;
    let mark = |color: &Color| if *color == Color::Dark { '1' } else { '0' };
    Ok(code.to_colors().chunks(code.width()).map(|row| row.iter().map(mark).collect()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_survives_messengers() {
        let secret = Secret::generate().unwrap();
        let nodes = vec!["wss://a.example".to_owned(), "wss://b.example/x".to_owned()];
        let text = Invite { secret: secret.clone(), until: 7, nodes: nodes.clone() }.write();
        let (start, end) = text.split_at(30);
        for text in [text.clone(), format!("Держи: {start}\n {end}\n")] {
            let read = Invite::read(&text).unwrap();
            assert!(read.secret == secret && read.until == 7 && read.nodes == nodes);
        }
        for bad in [
            "",
            "p2call:",
            "https://example.org",
            &text[..text.len() - 1],
            &format!("{start}A{end}"),
        ] {
            assert!(Invite::read(bad).is_err(), "{bad}");
        }
        crate::spoil::spoil(&text.as_bytes()["p2call:".len()..], 5000, |bad| {
            let bad = format!("{SCHEME}{}", String::from_utf8_lossy(bad));
            // Проходит только то же самое, например, с лишним текстом перед ссылкой.
            assert!(
                Invite::read(&bad).is_ok_and(|read| read.secret == secret)
                    || Invite::read(&bad).is_err()
            );
        });
        let rows = picture(&text).unwrap();
        assert!(rows.len() > 20 && rows.iter().all(|row| row.len() == rows.len()));
    }
}
