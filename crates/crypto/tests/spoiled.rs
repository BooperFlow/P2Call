//! Ничего испорченного не открывается, и ничто испорченное не роняет приложение.

#[path = "../../spoil.rs"]
mod spoil;

use p2c_crypto::*;
use spoil::spoil;

const ROUNDS: usize = 2000;

#[test]
fn a_spoiled_letter_never_opens() {
    let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let at = Binding { id: "1", place: "p", from_device: "a", to_device: "b" };
    let signal = a.seal_signal(&b.public, at, b"offer").unwrap();
    spoil(&signal, ROUNDS, |bad| assert!(b.open_signal(&a.public, at, bad).is_err()));
    let hello = seal_hello(&b.public, b"ends", "Анна").unwrap();
    spoil(&hello, ROUNDS, |bad| assert!(b.open_hello(b"ends", bad).is_err()));

    let vault = Sealer::new(&[7; 32]);
    let sealed = vault.seal("place", b"secret").unwrap();
    spoil(&sealed, ROUNDS, |bad| assert!(vault.open("place", bad).is_err()));

    let key = CallKey::new(vec![7; 256]);
    let (mut one, mut two) = (Tunnel::new(&key, true), Tunnel::new(&key, false));
    let packet = one.seal(b"voice").unwrap();
    spoil(&packet, ROUNDS, |bad| assert!(two.open(bad).is_err()));
    assert_eq!(two.open(&packet).unwrap(), b"voice", "подделки закрыли дорогу настоящему");
}

#[test]
fn a_spoiled_meeting_does_not_come_true() {
    let link = Secret::generate().unwrap();
    let (guest, host) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let word = guest.meet(Some(&link), true).unwrap().write(b"").unwrap();
    spoil(&word, 300, |bad| {
        assert!(host.meet(Some(&link), false).unwrap().read(bad).is_err());
    });
}

#[test]
fn spoiled_text_is_refused_calmly() {
    let key = Identity::generate().unwrap().public;
    let code = friend_code("anna", &key);
    spoil(code.as_bytes(), ROUNDS, |bad| {
        let bad = String::from_utf8_lossy(bad);
        if let Ok((login, Some(mark))) = read_friend_code(&bad) {
            // Дефисы и похожие буквы ничего не значат, остальное значит.
            let letters = |text: &str| {
                let text = text.to_ascii_uppercase().replace('O', "0");
                let text = text.replace(|c: char| c == '-' || c.is_whitespace(), "");
                text.replace(['I', 'L'], "1")
            };
            let same =
                letters(bad.split_once('#').unwrap().1) == letters(code.split_once('#').unwrap().1);
            assert_eq!(mark.fits("anna", &key), same, "{bad}");
            assert!(login == "anna" || !mark.fits(&login, &key));
        }
    });
    for good in [key.to_text(), Secret::generate().unwrap().to_text()] {
        spoil(good.as_bytes(), ROUNDS, |bad| {
            let bad = String::from_utf8_lossy(bad);
            let _ = (PublicKey::parse(&bad), Secret::parse(&bad), Hall::parse(&bad));
        });
    }
}
