//! DPAPI: расшифровать может только этот же пользователь на этом же компьютере.

use anyhow::Result;
use p2c_crypto::{decode, encode};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::w;
use zeroize::Zeroizing;

use super::{Key, key};

fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_ptr().cast_mut() }
}

/// Забирает ответ и освобождает память, которую выделила система.
fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    // SAFETY: после успешного вызова в `out` лежит указатель от LocalAlloc нужной длины.
    unsafe {
        let bytes = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let copy = bytes.to_vec();
        bytes.fill(0);
        LocalFree(Some(HLOCAL(out.pbData.cast())));
        copy
    }
}

pub fn protect(key: &Key) -> Result<String> {
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: входные данные живут до конца вызова, система их только читает.
    unsafe {
        let flags = CRYPTPROTECT_UI_FORBIDDEN;
        CryptProtectData(&blob(key.as_slice()), w!("P2Call"), None, None, None, flags, &mut out)?;
    }
    Ok(encode(&take(out)))
}

pub fn restore(token: &str) -> Result<Key> {
    let sealed = Zeroizing::new(decode(token)?);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: как и выше.
    unsafe {
        let flags = CRYPTPROTECT_UI_FORBIDDEN;
        CryptUnprotectData(&blob(&sealed), None, None, None, None, flags, &mut out)?;
    }
    key(take(out))
}

/// Запечатанный ключ лежал только в нашем файле: в системе от него ничего не осталось.
pub fn forget(_token: &str) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_returns_what_it_sealed() {
        let secret = Key::new([7; 32]);
        let token = protect(&secret).unwrap();
        assert_ne!(token, encode(secret.as_slice()));
        assert_eq!(*restore(&token).unwrap(), *secret);
        assert!(restore(&encode(&[0; 64])).is_err());
    }
}
