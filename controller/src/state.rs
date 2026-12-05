use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{RwLock, mpsc};

use crate::protocol::{
    DaemonSummary, IncomingRequest, ProtocolDiagnostics, ProtocolKind, Snapshot, TransferItem,
    TransferStatus, UnifiedDevice, now_ms,
};

/// Maximum number of recent transfers kept in snapshot history.
const MAX_TRANSFERS: usize = 12;

/// Stale timeout for devices when not actively scanning (90 seconds).
const DEVICE_TTL_MS: u64 = 90_000;

/// Internal device record pairing UI fields with raw backend identifiers.
#[derive(Debug, Clone)]
pub struct DeviceEntry {
    pub ui: UnifiedDevice,
    /// Raw endpoint identifier used by Quick Share (`ip:port` / `id`) or AirDrop (`instance` / `name`).
    pub raw_target: String,
    /// Original unsanitized peer name (needed for AirDrop `--to` or BLE re-scan).
    pub raw_name: String,
}

/// Commands dispatched from RPC handlers into the Quick Share & AirDrop engines.
#[derive(Debug, Clone)]
pub enum EngineCommand {
    StartScan,
    StopScan,
    SendQuickShare {
        transfer_id: String,
        target: DeviceEntry,
        files: Vec<String>,
    },
    SendAirDrop {
        transfer_id: String,
        target: DeviceEntry,
        files: Vec<String>,
    },
    ConsentQuickShare {
        request_id: String,
        accept: bool,
    },
    ConsentAirDrop {
        request_id: String,
        accept: bool,
    },
    CancelQuickShare {
        transfer_id: String,
    },
    CancelAirDrop {
        transfer_id: String,
    },
    SetVisibility {
        visible: bool,
    },
    CheckAirDrop,
}

/// Shared state protected by an async RwLock.
#[derive(Debug)]
pub struct InnerControllerState {
    pub alias: String,
    pub destination: String,
    pub visible: bool,
    pub scanning: bool,
    pub protocols: ProtocolDiagnostics,
    pub devices: HashMap<String, DeviceEntry>,
    pub incoming: Option<IncomingRequest>,
    pub transfers: Vec<TransferItem>,
}

/// Thread-safe handle to unified daemon state and command channel.
#[derive(Clone)]
pub struct AppState {
    inner: Arc<RwLock<InnerControllerState>>,
    cmd_tx: mpsc::Sender<EngineCommand>,
}

impl AppState {
    /// Creates initial controller state and returns `(AppState, command_receiver)`.
    pub fn new(
        alias: String,
        destination: String,
    ) -> (Self, mpsc::Receiver<EngineCommand>) {
        let (cmd_tx, cmd_rx) = mpsc::channel(32);
        let inner = InnerControllerState {
            alias,
            destination,
            visible: true,
            scanning: false,
            protocols: ProtocolDiagnostics::default(),
            devices: HashMap::new(),
            incoming: None,
            transfers: Vec::new(),
        };
        (
            Self {
                inner: Arc::new(RwLock::new(inner)),
                cmd_tx,
            },
            cmd_rx,
        )
    }

    /// Sends an asynchronous engine command.
    pub async fn dispatch(&self, cmd: EngineCommand) -> anyhow::Result<()> {
        self.cmd_tx
            .send(cmd)
            .await
            .map_err(|_| anyhow::anyhow!("Controller engine channel closed"))
    }

    /// Inserts or refreshes a discovered device in the unified registry.
    pub async fn upsert_device(&self, entry: DeviceEntry) {
        let mut guard = self.inner.write().await;
        guard.devices.insert(entry.ui.id.clone(), entry);
    }

    /// Marks an existing device offline or removes it.
    pub async fn remove_device(&self, id: &str) {
        let mut guard = self.inner.write().await;
        guard.devices.remove(id);
    }

    /// Removes all devices belonging to a given protocol before a fresh scan.
    pub async fn clear_protocol_devices(&self, protocol: ProtocolKind) {
        let mut guard = self.inner.write().await;
        guard.devices.retain(|_, entry| entry.ui.protocol != protocol);
    }

    /// Looks up a device by its unified ID.
    pub async fn get_device(&self, id: &str) -> Option<DeviceEntry> {
        let guard = self.inner.read().await;
        guard.devices.get(id).cloned()
    }

    /// Updates Quick Share readiness/error flags.
    pub async fn set_quickshare_status(&self, ready: bool, error: Option<String>) {
        let mut guard = self.inner.write().await;
        guard.protocols.quickshare_ready = ready;
        guard.protocols.quickshare_error = error;
    }

    /// Updates scanning state for one protocol and recomputes aggregate `scanning`.
    pub async fn set_protocol_scanning(&self, protocol: ProtocolKind, active: bool) {
        let mut guard = self.inner.write().await;
        match protocol {
            ProtocolKind::Quickshare => guard.protocols.quickshare_scanning = active,
            ProtocolKind::AirDrop => guard.protocols.airdrop_scanning = active,
        }
        guard.scanning =
            guard.protocols.quickshare_scanning || guard.protocols.airdrop_scanning;
    }

    /// Replaces AirDrop diagnostic fields produced by `owly doctor --json`.
    pub async fn set_airdrop_diag(
        &self,
        ready: bool,
        driver: Option<String>,
        mode: Option<String>,
        warning: Option<String>,
        firewall_note: Option<String>,
    ) {
        let mut guard = self.inner.write().await;
        guard.protocols.airdrop_ready = ready;
        guard.protocols.airdrop_driver = driver;
        guard.protocols.airdrop_mode = mode;
        guard.protocols.airdrop_warning = warning;
        guard.protocols.airdrop_firewall_note = firewall_note;
    }

    /// Updates discoverable visibility flag.
    pub async fn set_visible(&self, visible: bool) {
        let mut guard = self.inner.write().await;
        guard.visible = visible;
    }

    /// Sets or clears the current incoming transfer prompt.
    pub async fn set_incoming(&self, incoming: Option<IncomingRequest>) {
        let mut guard = self.inner.write().await;
        guard.incoming = incoming;
    }

    /// Reads the current incoming request if present.
    pub async fn get_incoming(&self) -> Option<IncomingRequest> {
        let guard = self.inner.read().await;
        guard.incoming.clone()
    }

    /// Inserts or updates a transfer entry and trims history to `MAX_TRANSFERS`.
    pub async fn upsert_transfer(&self, item: TransferItem) {
        let mut guard = self.inner.write().await;
        if let Some(existing) = guard.transfers.iter_mut().find(|t| t.id == item.id) {
            *existing = item;
        } else {
            guard.transfers.insert(0, item);
        }
        guard.transfers.truncate(MAX_TRANSFERS);
    }

    /// Mutates an existing transfer in place if found.
    pub async fn update_transfer<F>(&self, id: &str, updater: F)
    where
        F: FnOnce(&mut TransferItem),
    {
        let mut guard = self.inner.write().await;
        if let Some(item) = guard.transfers.iter_mut().find(|t| t.id == id) {
            updater(item);
            item.updated_at_ms = now_ms();
        }
    }

    /// Looks up a transfer by ID.
    pub async fn get_transfer(&self, id: &str) -> Option<TransferItem> {
        let guard = self.inner.read().await;
        guard.transfers.iter().find(|t| t.id == id).cloned()
    }

    /// Builds a complete JSON-serializable snapshot, pruning stale offline devices.
    pub async fn snapshot(&self) -> Snapshot {
        let mut guard = self.inner.write().await;
        let cutoff = now_ms().saturating_sub(DEVICE_TTL_MS);
        guard.devices.retain(|_, d| d.ui.last_seen_ms >= cutoff);

        let mut devices: Vec<UnifiedDevice> =
            guard.devices.values().map(|d| d.ui.clone()).collect();
        devices.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));

        let status = if guard.protocols.quickshare_ready || guard.protocols.airdrop_ready {
            "running"
        } else {
            "starting"
        };

        Snapshot {
            daemon: DaemonSummary {
                status: status.to_string(),
                alias: guard.alias.clone(),
                visible: guard.visible,
                scanning: guard.scanning,
                destination: guard.destination.clone(),
            },
            protocols: guard.protocols.clone(),
            devices,
            incoming: guard.incoming.clone(),
            transfers: guard.transfers.clone(),
        }
    }

    /// Marks any active incoming prompt as resolved if its ID matches.
    pub async fn clear_incoming_if(&self, id: &str) {
        let mut guard = self.inner.write().await;
        let matches = guard.incoming.as_ref().is_some_and(|req| req.id == id);
        if matches {
            guard.incoming = None;
        }
    }

    /// Marks any in-flight AirDrop transfer as failed on unexpected process exit.
    pub async fn fail_transfer_if_active(&self, id: &str, reason: String) {
        let mut guard = self.inner.write().await;
        if let Some(item) = guard.transfers.iter_mut().find(|t| t.id == id) {
            if item.state.is_active() {
                item.state = TransferStatus::Failed;
                item.error = Some(reason);
                item.updated_at_ms = now_ms();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{DeviceCategory, TransferDirection};

    fn sample_device(id: &str, protocol: ProtocolKind, name: &str) -> DeviceEntry {
        DeviceEntry {
            ui: UnifiedDevice {
                id: id.to_string(),
                protocol,
                name: name.to_string(),
                device_type: DeviceCategory::Phone,
                transport: "Wi-Fi LAN".to_string(),
                online: true,
                address: "192.168.1.10:40000".to_string(),
                ble: false,
                last_seen_ms: now_ms(),
            },
            raw_target: "192.168.1.10:40000".to_string(),
            raw_name: name.to_string(),
        }
    }

    #[tokio::test]
    async fn snapshot_merges_and_sorts_both_protocols() {
        let (state, _rx) = AppState::new("Arch".into(), "/tmp".into());
        state
            .upsert_device(sample_device("qs:pixel", ProtocolKind::Quickshare, "Pixel 9"))
            .await;
        state
            .upsert_device(sample_device("ad:iphone", ProtocolKind::AirDrop, "Ash's iPhone"))
            .await;
        let snap = state.snapshot().await;
        assert_eq!(snap.devices.len(), 2);
        assert_eq!(snap.devices[0].name, "Ash's iPhone");
        assert_eq!(snap.devices[1].name, "Pixel 9");
    }

    #[tokio::test]
    async fn transfer_history_caps_at_twelve() {
        let (state, _rx) = AppState::new("Arch".into(), "/tmp".into());
        for idx in 0..16 {
            state
                .upsert_transfer(TransferItem {
                    id: format!("t-{idx}"),
                    protocol: ProtocolKind::Quickshare,
                    direction: TransferDirection::Outgoing,
                    peer_name: "Pixel".into(),
                    title: "file.txt".into(),
                    file_count: 1,
                    total_bytes: 100,
                    transferred_bytes: 100,
                    state: TransferStatus::Completed,
                    pin_code: None,
                    error: None,
                    updated_at_ms: now_ms(),
                })
                .await;
        }
        let snap = state.snapshot().await;
        assert_eq!(snap.transfers.len(), 12);
        assert_eq!(snap.transfers[0].id, "t-15");
    }
}
