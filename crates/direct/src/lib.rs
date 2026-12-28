//! Прямая доставка сообщений между двумя устройствами, без сервера.
//!
//! Устройства обмениваются адресами через сервер, а дальше шлют пакеты UDP друг другу. Роутер
//! пропускает чужие пакеты, только если мы сами недавно писали на тот же адрес, поэтому обе
//! стороны стучатся одновременно, пока не услышат друг друга. Содержимое пакетов и сам факт, что
//! пакет наш, защищает [`Tunnel`].

mod bridge;
mod bulk;
mod doors;
mod link;
mod near;
mod relay;
mod stun;
mod swarm;
mod wire;

#[cfg(test)]
#[path = "../../spoil.rs"]
mod spoil;

pub use bridge::Bridge;
pub use bulk::{FileId, Gone, PIECE, Portion, Wish};
pub use doors::{Doors, GuestPass, Plan, Way, here, home};
pub use link::{Carrier, Detour, Event, Giver, Link, Receipt};
pub use near::{Near, Scope};
pub use p2c_crypto::Tunnel;
pub use relay::{Relay, RelayServer};

#[cfg(test)]
mod nat;
