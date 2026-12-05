use std::path::PathBuf;
use std::time::Duration;

use rqs_lib::channel::{ChannelMessage, Message, TransferAction, TransferKind};
use rqs_lib::hdl::info::{TransferMetadata, TransferPayload, TransferPayloadKind};
use rqs_lib::{DeviceType, EndpointInfo, OutboundPayload, RQS, SendInfo, TransferState, Visibility};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::protocol::{
    DeviceCategory, IncomingRequest, ProtocolKind, TransferDirection, TransferItem, TransferStatus,
    UnifiedDevice, now_ms, sanitize_label, sum_file_bytes, summarize_paths,
};
use crate::state::{AppState, DeviceEntry};

/// Duration of one Quick Share discovery burst before auto-stopping.
const QUICKSHARE_SCAN_SECS: u64 = 20;

/// Manages the embedded `rqs_lib` Quick Share service and discovery tasks.
pub struct QuickShareEngine {
    rqs: RQS,
    state: AppState,
    send_tx: Option<mpsc::Sender<SendInfo>>,
    msg_tx: broadcast::Sender<ChannelMessage>,
    scan_task: Option<JoinHandle<()>>,
    scan_timer: Option<JoinHandle<()>>,
    events_task: Option<JoinHandle<()>>,
    ble_wake_task: Option<JoinHandle<()>>,
}

impl QuickShareEngine {
    /// Creates a new Quick Share engine bound to `state`.
    pub fn new(alias: String, download_dir: PathBuf, state: AppState) -> Self {
        let rqs = RQS::new(Visibility::Visible, None, Some(download_dir), Some(alias));
        let msg_tx = rqs.message_sender.clone();
        Self {
            rqs,
            state,
            send_tx: None,
            msg_tx,
            scan_task: None,
            scan_timer: None,
            events_task: None,
            ble_wake_task: None,
        }
    }

    /// Starts the Quick Share listener (mDNS + TCP + BLE GATT/L2CAP if available).
    pub async fn start(&mut self, ctk: CancellationToken) {
        match self.rqs.run().await {
            Ok((send_tx, ble_rx)) => {
                self.send_tx = Some(send_tx);
                self.state.set_quickshare_status(true, None).await;
                self.spawn_event_loop(ctk.clone());
                self.spawn_ble_wake_loop(ble_rx, ctk);
            }
            Err(err) => {
                tracing::warn!("Quick Share failed to start: {err}");
                self.state
                    .set_quickshare_status(false, Some(format!("Quick Share unavailable: {err}")))
                    .await;
            }
        }
    }

    /// Starts a bounded Quick Share discovery scan (mDNS + BLE).
    pub async fn start_scan(&mut self) {
        if self.send_tx.is_none() {
            return;
        }
        self.stop_scan().await;
        self.state.clear_protocol_devices(ProtocolKind::Quickshare).await;
        let (ep_tx, mut ep_rx) = broadcast::channel::<EndpointInfo>(32);
        if let Err(err) = self.rqs.discovery(ep_tx) {
            tracing::warn!("Quick Share discovery failed: {err}");
            return;
        }
        self.state.set_protocol_scanning(ProtocolKind::Quickshare, true).await;

        let state = self.state.clone();
        self.scan_task = Some(tokio::spawn(async move {
            while let Ok(ep) = ep_rx.recv().await {
                handle_endpoint_event(&state, ep).await;
            }
        }));

        let state_timer = self.state.clone();
        self.scan_timer = Some(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(QUICKSHARE_SCAN_SECS)).await;
            let _ = state_timer
                .dispatch(crate::state::EngineCommand::StopScan)
                .await;
        }));
    }

    /// Stops any active Quick Share discovery scan.
    pub async fn stop_scan(&mut self) {
        self.rqs.stop_discovery();
        if let Some(handle) = self.scan_timer.take() {
            handle.abort();
        }
        if let Some(handle) = self.scan_task.take() {
            handle.abort();
        }
        self.state.set_protocol_scanning(ProtocolKind::Quickshare, false).await;
    }

    /// Updates discoverable visibility (`Visible` vs `Invisible`).
    pub async fn set_visibility(&mut self, visible: bool) {
        let vis = if visible {
            Visibility::Visible
        } else {
            Visibility::Invisible
        };
        self.rqs.change_visibility(vis);
    }

    /// Dispatches an outbound Quick Share file transfer to `target`.
    pub async fn send_files(
        &self,
        transfer_id: String,
        target: DeviceEntry,
        files: Vec<String>,
    ) {
        let Some(send_tx) = &self.send_tx else {
            self.state
                .fail_transfer_if_active(&transfer_id, "Quick Share engine is not running".into())
                .await;
            return;
        };
        let total_bytes = sum_file_bytes(&files);
        let item = TransferItem {
            id: transfer_id.clone(),
            protocol: ProtocolKind::Quickshare,
            direction: TransferDirection::Outgoing,
            peer_name: target.ui.name.clone(),
            title: summarize_paths(&files),
            file_count: files.len(),
            total_bytes,
            transferred_bytes: 0,
            state: TransferStatus::Preparing,
            pin_code: None,
            error: None,
            updated_at_ms: now_ms(),
        };
        self.state.upsert_transfer(item).await;

        let info = SendInfo {
            id: target.raw_target,
            name: target.raw_name,
            addr: target.ui.address,
            ob: OutboundPayload::Files(files),
            ble: target.ui.ble,
        };
        if let Err(err) = send_tx.send(info).await {
            self.state
                .fail_transfer_if_active(&transfer_id, format!("Send queue failed: {err}"))
                .await;
        }
    }

    /// Sends user consent (`Accept` or `Decline`) for an inbound Quick Share request.
    pub async fn send_consent(&self, request_id: &str, accept: bool) {
        let action = if accept {
            TransferAction::ConsentAccept
        } else {
            TransferAction::ConsentDecline
        };
        let _ = self.msg_tx.send(ChannelMessage {
            id: request_id.to_string(),
            msg: Message::Lib { action },
        });
        self.state.clear_incoming_if(request_id).await;
    }

    /// Sends a cancellation signal for an active Quick Share transfer.
    pub fn cancel_transfer(&self, transfer_id: &str) {
        let _ = self.msg_tx.send(ChannelMessage {
            id: transfer_id.to_string(),
            msg: Message::Lib {
                action: TransferAction::TransferCancel,
            },
        });
    }

    /// Gracefully stops background Quick Share tasks and listeners.
    pub async fn shutdown(&mut self) {
        self.stop_scan().await;
        if let Some(handle) = self.events_task.take() {
            handle.abort();
        }
        if let Some(handle) = self.ble_wake_task.take() {
            handle.abort();
        }
        self.rqs.stop().await;
    }

    fn spawn_event_loop(&mut self, ctk: CancellationToken) {
        let mut rx = self.msg_tx.subscribe();
        let state = self.state.clone();
        self.events_task = Some(tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = ctk.cancelled() => break,
                    res = rx.recv() => {
                        match res {
                            Ok(msg) => process_channel_message(&state, msg).await,
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        }));
    }

    fn spawn_ble_wake_loop(
        &mut self,
        mut ble_rx: broadcast::Receiver<()>,
        ctk: CancellationToken,
    ) {
        self.ble_wake_task = Some(tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = ctk.cancelled() => break,
                    res = ble_rx.recv() => {
                        if matches!(res, Err(broadcast::error::RecvError::Closed)) {
                            break;
                        }
                    }
                }
            }
        }));
    }
}

/// Converts an `rqs_lib` discovery event into a `UnifiedDevice` entry.
async fn handle_endpoint_event(state: &AppState, ep: EndpointInfo) {
    let unified_id = format!("qs:{}", ep.id);
    if ep.present != Some(true) {
        state.remove_device(&unified_id).await;
        return;
    }
    let raw_name = ep.name.clone().unwrap_or_else(|| "Quick Share Device".into());
    let ble = ep.ble_addr.is_some();
    let address = match (&ep.ip, &ep.port) {
        (Some(ip), Some(port)) => format!("{ip}:{port}"),
        _ => ep.ble_addr.clone().unwrap_or_default(),
    };
    let transport = if ble && ep.ip.is_none() {
        "BLE"
    } else {
        "Wi-Fi LAN"
    };
    let entry = DeviceEntry {
        ui: UnifiedDevice {
            id: unified_id,
            protocol: ProtocolKind::Quickshare,
            name: sanitize_label(&raw_name, "Quick Share Device"),
            device_type: map_device_type(ep.rtype),
            transport: transport.to_string(),
            online: true,
            address,
            ble,
            last_seen_ms: now_ms(),
        },
        raw_target: ep.id,
        raw_name,
    };
    state.upsert_device(entry).await;
}

/// Processes a `ChannelMessage` emitted by `rqs_lib` inbound/outbound state machines.
async fn process_channel_message(state: &AppState, msg: ChannelMessage) {
    let Some(client) = msg.msg.as_client() else {
        return;
    };
    let Some(t_state) = client.state.clone() else {
        return;
    };
    let meta = client.metadata.clone();
    if client.kind == TransferKind::Inbound && t_state == TransferState::WaitingForUserConsent {
        update_incoming_prompt(state, &msg.id, meta.as_ref()).await;
    } else if client.kind == TransferKind::Inbound {
        state.clear_incoming_if(&msg.id).await;
    }
    update_transfer_record(state, &msg.id, &client.kind, &t_state, meta.as_ref()).await;
}

async fn update_incoming_prompt(
    state: &AppState,
    id: &str,
    meta: Option<&TransferMetadata>,
) {
    let sender_name = meta
        .and_then(|m| m.source.as_ref())
        .map(|s| sanitize_label(&s.name, "Quick Share Device"))
        .unwrap_or_else(|| "Quick Share Device".into());
    let device_type = meta
        .and_then(|m| m.source.as_ref())
        .map(|s| map_device_type(Some(s.device_type.clone())))
        .unwrap_or(DeviceCategory::Phone);
    let file_names = extract_file_names(meta);
    let file_count = file_names.len();
    let total_bytes = meta.map(|m| m.total_bytes).unwrap_or(0);
    let pin_code = meta.and_then(|m| m.pin_code.clone());
    let text_preview = meta
        .and_then(|m| m.payload_preview.as_deref())
        .map(|s| sanitize_label(s, ""));

    state
        .set_incoming(Some(IncomingRequest {
            id: id.to_string(),
            protocol: ProtocolKind::Quickshare,
            sender_name,
            device_type,
            pin_code,
            file_names,
            file_count,
            total_bytes,
            text_preview,
        }))
        .await;
}

async fn update_transfer_record(
    state: &AppState,
    id: &str,
    kind: &TransferKind,
    t_state: &TransferState,
    meta: Option<&TransferMetadata>,
) {
    let status = map_transfer_status(t_state);
    let existing = state.get_transfer(id).await;
    let direction = match kind {
        TransferKind::Inbound => TransferDirection::Incoming,
        TransferKind::Outbound => TransferDirection::Outgoing,
    };
    let peer_name = meta
        .and_then(|m| m.source.as_ref())
        .map(|s| sanitize_label(&s.name, "Quick Share Device"))
        .or_else(|| existing.as_ref().map(|e| e.peer_name.clone()))
        .unwrap_or_else(|| "Quick Share Device".into());

    let files = extract_file_names(meta);
    let title = derive_title(meta, &files, existing.as_ref());
    let file_count = if files.is_empty() {
        existing.as_ref().map(|e| e.file_count).unwrap_or(1)
    } else {
        files.len()
    };
    let total_bytes = meta
        .map(|m| m.total_bytes)
        .filter(|&b| b > 0)
        .or_else(|| existing.as_ref().map(|e| e.total_bytes))
        .unwrap_or(0);
    let transferred_bytes = meta
        .map(|m| m.ack_bytes)
        .or_else(|| existing.as_ref().map(|e| e.transferred_bytes))
        .unwrap_or(0);
    let pin_code = meta
        .and_then(|m| m.pin_code.clone())
        .or_else(|| existing.as_ref().and_then(|e| e.pin_code.clone()));

    let item = TransferItem {
        id: id.to_string(),
        protocol: ProtocolKind::Quickshare,
        direction,
        peer_name,
        title,
        file_count,
        total_bytes,
        transferred_bytes: if status == TransferStatus::Completed && total_bytes > 0 {
            total_bytes
        } else {
            transferred_bytes
        },
        state: status,
        pin_code,
        error: None,
        updated_at_ms: now_ms(),
    };
    state.upsert_transfer(item).await;
}

fn extract_file_names(meta: Option<&TransferMetadata>) -> Vec<String> {
    let Some(TransferPayload::Files(files)) = meta.and_then(|m| m.payload.as_ref()) else {
        return Vec::new();
    };
    files
        .iter()
        .map(|f| sanitize_label(f, "file"))
        .collect()
}

fn derive_title(
    meta: Option<&TransferMetadata>,
    files: &[String],
    existing: Option<&TransferItem>,
) -> String {
    if files.len() == 1 {
        return files[0].clone();
    }
    if files.len() > 1 {
        return format!("{} files", files.len());
    }
    if let Some(m) = meta {
        return match m.payload_kind {
            TransferPayloadKind::Text => "Shared text".into(),
            TransferPayloadKind::Url => "Shared link".into(),
            TransferPayloadKind::WiFi => "Wi-Fi credentials".into(),
            TransferPayloadKind::Files => existing
                .map(|e| e.title.clone())
                .unwrap_or_else(|| "Quick Share transfer".into()),
        };
    }
    existing
        .map(|e| e.title.clone())
        .unwrap_or_else(|| "Quick Share transfer".into())
}

fn map_device_type(rtype: Option<DeviceType>) -> DeviceCategory {
    match rtype {
        Some(DeviceType::Phone) => DeviceCategory::Phone,
        Some(DeviceType::Tablet) => DeviceCategory::Tablet,
        Some(DeviceType::Laptop) => DeviceCategory::Laptop,
        _ => DeviceCategory::Unknown,
    }
}

fn map_transfer_status(s: &TransferState) -> TransferStatus {
    match s {
        TransferState::WaitingForUserConsent => TransferStatus::Waiting,
        TransferState::ReceivingFiles | TransferState::SendingFiles => {
            TransferStatus::Transferring
        }
        TransferState::Finished => TransferStatus::Completed,
        TransferState::Rejected => TransferStatus::Declined,
        TransferState::Cancelled => TransferStatus::Cancelled,
        TransferState::Disconnected => TransferStatus::Failed,
        _ => TransferStatus::Preparing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rqs_lib::channel::MessageClient;
    use rqs_lib::utils::RemoteDeviceInfo;

    fn sample_inbound_msg(id: &str, state: TransferState) -> ChannelMessage {
        ChannelMessage {
            id: id.to_string(),
            msg: Message::Client(MessageClient {
                kind: TransferKind::Inbound,
                state: Some(state),
                metadata: Some(TransferMetadata {
                    id: id.to_string(),
                    source: Some(RemoteDeviceInfo {
                        name: "Pixel 9".into(),
                        device_type: DeviceType::Phone,
                    }),
                    pin_code: Some("1234".into()),
                    payload_kind: TransferPayloadKind::Files,
                    payload_preview: None,
                    payload: Some(TransferPayload::Files(vec!["photo.jpg".into()])),
                    destination: None,
                    saved_paths: None,
                    total_bytes: 2048,
                    ack_bytes: 0,
                }),
            }),
        }
    }

    #[tokio::test]
    async fn inbound_receiving_files_clears_incoming_prompt() {
        let (state, _rx) = AppState::new("Arch".into(), "/tmp".into());
        process_channel_message(
            &state,
            sample_inbound_msg("req-1", TransferState::WaitingForUserConsent),
        )
        .await;
        assert!(state.get_incoming().await.is_some());

        process_channel_message(
            &state,
            sample_inbound_msg("req-1", TransferState::ReceivingFiles),
        )
        .await;
        assert!(state.get_incoming().await.is_none());
    }
}
