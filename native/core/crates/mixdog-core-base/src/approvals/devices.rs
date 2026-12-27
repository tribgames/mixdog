//! The real [`Devices`]: connection → device and kind, read from the remote crate's registry.

use std::sync::Arc;

use mixdog_core_api::ids::ConnectionId;
use mixdog_protocol::ConnectionKind;
use mixdog_remote::registry::{DeviceRegistry, LinkKind, LocalKind};

use super::{DeviceInfo, Devices};

/// Stamped on a decision from a connection the registry does not know (never registered, or a
/// relay peer that was unpaired meanwhile): Node's fallback for a connection with no device
/// name (remote-session-methods.ts:42).
pub const UNKNOWN_DEVICE: &str = mixdog_remote::registry::DEFAULT_DEVICE_NAME;

pub struct RegistryDevices(Arc<DeviceRegistry>);

impl RegistryDevices {
    pub fn new(registry: Arc<DeviceRegistry>) -> Self {
        Self(registry)
    }
}

impl Devices for RegistryDevices {
    fn describe(&self, connection: ConnectionId) -> DeviceInfo {
        let Some(found) = self.0.describe(connection.0) else {
            return DeviceInfo { device: UNKNOWN_DEVICE.into(), kind: ConnectionKind::Cli };
        };
        let kind = match found.kind {
            LinkKind::RemoteDesktop => ConnectionKind::RemoteDesktop,
            LinkKind::Phone => ConnectionKind::Phone,
            LinkKind::Local(LocalKind::Desktop) => ConnectionKind::Desktop,
            LinkKind::Local(LocalKind::Tui) => ConnectionKind::Tui,
            LinkKind::Local(LocalKind::Cli) => ConnectionKind::Cli,
            LinkKind::Local(LocalKind::ChannelBridge) => ConnectionKind::ChannelBridge,
        };
        DeviceInfo { device: found.device, kind }
    }
}
