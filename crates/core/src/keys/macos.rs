//! Связка ключей macOS и iOS: запись отдают только этой же программе этого же человека.

use anyhow::{Context, Result};
use p2c_crypto::random;
use security_framework::passwords::{
    delete_generic_password, get_generic_password, set_generic_password,
};

use super::{Key, key};

/// Под этим именем запись видна в «Связке ключей».
const SERVICE: &str = "P2Call";

pub fn protect(key: &Key) -> Result<String> {
    // У каждой установки свой номер: старая запись не должна пропасть.
    let id = random::<8>()?.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    set_generic_password(SERVICE, &id, key.as_slice())?;
    Ok(id)
}

pub fn restore(id: &str) -> Result<Key> {
    let secret = get_generic_password(SERVICE, id).context("в связке ключей нет записи P2Call")?;
    key(secret)
}

pub fn forget(id: &str) -> Result<()> {
    Ok(delete_generic_password(SERVICE, id)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keychain_returns_what_was_stored() {
        let secret = Key::new([7; 32]);
        let id = protect(&secret).unwrap();
        assert_eq!(*restore(&id).unwrap(), *secret);
        assert!(restore("missing").is_err());

        forget(&id).unwrap();
        assert!(restore(&id).is_err());
    }
}
