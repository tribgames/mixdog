/// Device keys (docs/remote-transport.md "Device identity"): the PC offers each phone a device key to bind its credential to,
/// approves a claim only for a device key's id and with an approval secret, and keeps its own record of the paired devices
/// (`devices.json`, `devices.made`, the `deviceBook` member of `clients.json`). Off in 1.5.6, which pairs, approves, lists,
/// unpairs and keeps its files as 1.5.5 did; only a runtime built with `with_device_keys(true)` (the tests of that code) runs it.
pub const DEVICE_KEYS: bool = false;

pub mod access;
pub mod bridge;
pub mod clients;
mod dial;
pub mod e2ee;
pub mod ice;
pub mod identity;
pub mod leg;
pub mod media;
pub mod pair_code;
pub mod push;
pub mod registry;
pub mod section;
pub mod transport;
pub mod web_page;
pub mod webrtc;
