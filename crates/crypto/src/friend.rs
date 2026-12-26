//! Код друга: логин и отпечаток ключа. Передают его мимо сервера, поэтому подменить ключ при первом
//! знакомстве сервер уже не может.

use crate::{PublicKey, digest};

/// Без букв, которые путают с цифрами и друг с другом: алфавит Крокфорда.
const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// 130 бит: подобрать другой ключ с таким же отпечатком нельзя.
const LENGTH: usize = 26;

fn mark(login: &str, key: &PublicKey) -> String {
    let hash = digest(format!("p2call/friend/1\n{login}\n{}", key.to_text()).as_bytes());
    let bit = |at: usize| usize::from(hash[at / 8] >> (7 - at % 8) & 1);
    let letter = |at: usize| (0..5).fold(0, |sum, step| sum << 1 | bit(at * 5 + step));
    (0..LENGTH).map(|at| char::from(LETTERS[letter(at)])).collect()
}

/// Код, по которому добавят это устройство: `anna#7K3QM-…`.
pub fn friend_code(login: &str, key: &PublicKey) -> String {
    let mark = mark(login, key);
    let groups = [&mark[..7], &mark[7..13], &mark[13..19], &mark[19..]];
    format!("{login}#{}", groups.join("-"))
}

/// Логин и отпечаток из того, что ввёл человек. `None` вместо отпечатка — это просто логин, а
/// ошибка — отпечаток есть, но набран не целиком.
pub fn read_friend_code(text: &str) -> Result<(String, Option<FriendMark>), &'static str> {
    let (login, code) = match text.trim().trim_start_matches('@').split_once('#') {
        Some((login, code)) => (login, Some(code)),
        None => (text.trim().trim_start_matches('@'), None),
    };
    let login = login.trim().to_lowercase();
    let Some(code) = code else { return Ok((login, None)) };
    let letters = code.chars().filter(|c| !c.is_whitespace() && *c != '-');
    let letters: String = letters
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        })
        .collect();
    let good = letters.len() == LENGTH && letters.bytes().all(|c| LETTERS.contains(&c));
    good.then_some((login, Some(FriendMark(letters)))).ok_or("Код друга набран не целиком")
}

/// Отпечаток ключа из кода друга.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FriendMark(String);

impl FriendMark {
    pub fn fits(&self, login: &str, key: &PublicKey) -> bool {
        mark(login, key) == self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Identity;

    #[test]
    fn a_code_fits_only_its_login_and_key() {
        let (anna, other) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let code = friend_code("anna", &anna.public);
        let typed = format!("  @{} ", code.to_lowercase().replace('-', " ").replace('0', "o"));
        let (login, mark) = read_friend_code(&typed).unwrap();
        let mark = mark.unwrap();
        assert_eq!(login, "anna");
        assert!(mark.fits("anna", &anna.public));
        assert!(!mark.fits("boris", &anna.public) && !mark.fits("anna", &other.public));
        assert_eq!(read_friend_code("@Anna").unwrap(), ("anna".to_owned(), None));
        assert!(read_friend_code(&code[..code.len() - 1]).is_err());
        assert!(read_friend_code("anna#").is_err());
    }
}
