//! Ключ сервера: его знают участники и не знает база.
//!
//! Им закрыты названия, и по нему же участники узнают своих. Пропуск устройства — HMAC-SHA256 от
//! его открытого ключа: выписать пропуск подставному участнику, не зная ключа сервера, нельзя.

use anyhow::{Result, bail};
use hmac::Mac;

use crate::meeting::mac;
use crate::{PublicKey, Sealer, Secret, decode, encode};

/// С этого начинается закрытое название: так его отличают от открытого.
const SEALED: &str = "p2c1.";
const PASS: usize = 16;
/// Длина названия ничего не должна выдавать.
const EVEN: usize = 64;

#[derive(Clone)]
pub struct Hall(Secret);

impl Hall {
    pub fn generate() -> Result<Self> {
        Ok(Self(Secret::generate()?))
    }

    pub fn parse(text: &str) -> Result<Self> {
        Ok(Self(Secret::parse(text)?))
    }

    /// Только для запечатанного хранилища, приглашения и зашифрованного канала.
    pub fn to_text(&self) -> String {
        self.0.to_text()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Ok(Self(Secret::from_bytes(bytes)?))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        self.0.as_bytes()
    }

    /// Пропуск устройства на сервер.
    pub fn pass(&self, server: &str, user: &str, key: &PublicKey) -> String {
        let code = self.stamp(server, user, key).finalize().into_bytes();
        encode(&code[..PASS])
    }

    pub fn admits(&self, server: &str, user: &str, key: &PublicKey, pass: &str) -> bool {
        // Сравнение по времени ничего не выдаёт: его делает сама библиотека.
        decode(pass).is_ok_and(|pass| {
            pass.len() == PASS && self.stamp(server, user, key).verify_truncated_left(&pass).is_ok()
        })
    }

    fn stamp(&self, server: &str, user: &str, key: &PublicKey) -> hmac::Hmac<sha2::Sha256> {
        mac(self.as_bytes(), "p2call/pass/1", &[server, user, &key.to_text()])
    }

    fn sealer(&self, purpose: &str) -> Sealer {
        let key = mac(self.as_bytes(), purpose, &[]).finalize().into_bytes();
        Sealer::new(&key.into())
    }

    /// Закрывает название. `place` — чьё оно: переставить названия местами база не сможет.
    pub fn seal_name(&self, place: &str, name: &str) -> Result<String> {
        let mut text = name.as_bytes().to_vec();
        text.resize(text.len().next_multiple_of(EVEN), 0);
        let sealed = self.sealer("p2call/names/1").seal(place, &text)?;
        Ok(format!("{SEALED}{}", encode(&sealed)))
    }

    pub fn open_name(&self, place: &str, sealed: &str) -> Result<String> {
        let Some(sealed) = sealed.strip_prefix(SEALED) else {
            bail!("название не закрыто")
        };
        let text = self.sealer("p2call/names/1").open(place, &decode(sealed)?)?;
        Ok(String::from_utf8(text)?.trim_end_matches('\0').to_owned())
    }

    /// Группа без базы: общий секрет двух участников, которые не знакомы. Знают его и остальные
    /// участники, поэтому он только для места встречи, а сами сигналы закрыты ключами двоих.
    pub fn pair(&self, circle: &str, one: &str, two: &str) -> Secret {
        let (first, second) = if one < two { (one, two) } else { (two, one) };
        self.secret("p2call/pair/1", &[circle, first, second])
    }

    /// Место, где участники группы без базы узнают друг о друге.
    pub fn door(&self, circle: &str) -> Secret {
        self.secret("p2call/door/1", &[circle])
    }

    fn secret(&self, purpose: &str, fields: &[&str]) -> Secret {
        let code = mac(self.as_bytes(), purpose, fields).finalize().into_bytes();
        Secret::from_bytes(&code).expect("длина верная")
    }

    /// Закрывает слово для всей группы. `place` — где его говорят.
    pub fn seal_word(&self, place: &str, word: &[u8]) -> Result<Vec<u8>> {
        self.sealer("p2call/words/1").seal(place, word)
    }

    pub fn open_word(&self, place: &str, sealed: &[u8]) -> Result<Vec<u8>> {
        self.sealer("p2call/words/1").open(place, sealed)
    }

    /// Передаёт следующий ключ тем, кто знает этот: иначе его мог бы прислать кто угодно.
    pub fn seal_next(&self, server: &str, next: &Self) -> Result<String> {
        Ok(encode(&self.sealer("p2call/next/1").seal(server, next.as_bytes())?))
    }

    pub fn open_next(&self, server: &str, sealed: &str) -> Result<Self> {
        Self::from_bytes(&self.sealer("p2call/next/1").open(server, &decode(sealed)?)?)
    }
}

/// Закрыто ли название ключом сервера.
pub fn is_sealed_name(name: &str) -> bool {
    name.starts_with(SEALED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Identity;

    #[test]
    fn a_pass_fits_one_device_on_one_server() {
        let (hall, other) = (Hall::generate().unwrap(), Hall::generate().unwrap());
        let [anna, eve] = [Identity::generate().unwrap(), Identity::generate().unwrap()];
        let pass = hall.pass("home", "anna", &anna.public);
        assert!(hall.admits("home", "anna", &anna.public, &pass));
        assert!(!hall.admits("home", "anna", &eve.public, &pass));
        assert!(!hall.admits("home", "eve", &anna.public, &pass));
        assert!(!hall.admits("work", "anna", &anna.public, &pass));
        assert!(!other.admits("home", "anna", &anna.public, &pass));
        // Короткий пропуск подобрали бы, а пустой подошёл бы любому.
        for bad in ["", "AA==", "не пропуск"] {
            assert!(!hall.admits("home", "anna", &anna.public, bad), "{bad}");
        }
    }

    #[test]
    fn names_are_closed_and_stay_in_their_places() {
        let hall = Hall::parse(&Hall::generate().unwrap().to_text()).unwrap();
        let [short, long] = ["Дом", "Очень длинное назв"].map(|n| hall.seal_name("a", n).unwrap());
        assert!(is_sealed_name(&short) && !is_sealed_name("Дом"));
        assert_eq!(short.len(), long.len());
        assert_eq!(hall.open_name("a", &short).unwrap(), "Дом");
        assert!(hall.open_name("b", &short).is_err());
        assert!(Hall::generate().unwrap().open_name("a", &short).is_err());
        // Самое длинное название влезает в базу.
        assert!(hall.seal_name("a", &"😀".repeat(60)).unwrap().len() <= 500);
    }

    #[test]
    fn members_of_a_group_meet_where_nobody_else_can() {
        let (hall, other) = (Hall::generate().unwrap(), Hall::generate().unwrap());
        assert!(hall.pair("g", "anna", "eve") == hall.pair("g", "eve", "anna"));
        for else_where in
            [hall.pair("h", "anna", "eve"), other.pair("g", "anna", "eve"), hall.door("g")]
        {
            assert!(hall.pair("g", "anna", "eve") != else_where);
        }
        let word = hall.seal_word("a", b"hi").unwrap();
        assert_eq!(hall.open_word("a", &word).unwrap(), b"hi");
        assert!(hall.open_word("b", &word).is_err() && other.open_word("a", &word).is_err());
    }

    #[test]
    fn the_next_key_is_told_only_by_those_who_know_this_one() {
        let (old, new) = (Hall::generate().unwrap(), Hall::generate().unwrap());
        let sealed = old.seal_next("home", &new).unwrap();
        assert_eq!(old.open_next("home", &sealed).unwrap().to_text(), new.to_text());
        assert!(old.open_next("work", &sealed).is_err());
        assert!(new.open_next("home", &sealed).is_err());
    }
}
