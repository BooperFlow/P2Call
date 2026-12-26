//! Android Keystore: ключ запечатан другим ключом, который не покидает защищённую память.

use anyhow::Result;
use p2c_calls::platform;
use p2c_crypto::{decode, encode};

use super::{Key, key};

pub fn protect(key: &Key) -> Result<String> {
    platform::seal(encode(key.as_slice()))
}

pub fn restore(token: &str) -> Result<Key> {
    key(decode(&platform::unseal(token.to_owned())?)?)
}

/// Запечатанный ключ лежал только в нашем файле: в системе от него ничего не осталось.
pub fn forget(_token: &str) -> Result<()> {
    Ok(())
}
