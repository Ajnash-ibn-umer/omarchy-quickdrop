use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio_util::sync::CancellationToken;

use crate::protocol::{ProtocolKind, RpcRequest, RpcResponse, expand_paths};
use crate::state::{AppState, EngineCommand};

/// Resolves the private per-user Unix domain socket path.
pub fn socket_path() -> PathBuf {
    if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !runtime_dir.is_empty() {
            return PathBuf::from(runtime_dir).join("omarchy-quickdrop.sock");
        }
    }
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    home.join(".local/state/omarchy-quickdrop.sock")
}

/// Runs the Unix socket server until `ctk` is cancelled.
pub async fn serve_unix_socket(state: AppState, ctk: CancellationToken) -> anyhow::Result<()> {
    let sock = socket_path();
    if let Some(parent) = sock.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if sock.exists() {
        let _ = std::fs::remove_file(&sock);
    }

    let listener = UnixListener::bind(&sock)?;
    std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600))?;

    loop {
        tokio::select! {
            _ = ctk.cancelled() => break,
            res = listener.accept() => {
                let Ok((stream, _)) = res else { continue };
                let st = state.clone();
                tokio::spawn(async move {
                    handle_connection(st, stream).await;
                });
            }
        }
    }

    let _ = std::fs::remove_file(&sock);
    Ok(())
}

/// Sends one JSON-RPC request to the running daemon and returns its response.
pub async fn send_rpc(req: &RpcRequest) -> anyhow::Result<RpcResponse> {
    let sock = socket_path();
    let stream = UnixStream::connect(&sock)
        .await
        .map_err(|e| anyhow::anyhow!("Cannot connect to QuickDrop daemon ({}): {e}", sock.display()))?;
    let (reader, mut writer) = stream.into_split();

    let mut payload = serde_json::to_vec(req)?;
    payload.push(b'\n');
    writer.write_all(&payload).await?;
    writer.flush().await?;

    let mut line = String::new();
    let mut buf = BufReader::new(reader);
    buf.read_line(&mut line).await?;
    let resp: RpcResponse = serde_json::from_str(line.trim())?;
    Ok(resp)
}

async fn handle_connection(state: AppState, stream: UnixStream) {
    let (reader, mut writer) = stream.into_split();
    let mut line = String::new();
    let mut buf = BufReader::new(reader);
    if buf.read_line(&mut line).await.is_err() {
        return;
    }

    let response = match serde_json::from_str::<RpcRequest>(line.trim()) {
        Ok(req) => dispatch_rpc(&state, req).await,
        Err(err) => RpcResponse::err("bad_request", format!("Invalid JSON RPC: {err}")),
    };

    if let Ok(mut out) = serde_json::to_vec(&response) {
        out.push(b'\n');
        let _ = writer.write_all(&out).await;
    }
}

async fn dispatch_rpc(state: &AppState, req: RpcRequest) -> RpcResponse {
    match req {
        RpcRequest::Snapshot => {
            let snap = state.snapshot().await;
            RpcResponse::success(serde_json::to_value(snap).unwrap_or_default())
        }
        RpcRequest::Scan => {
            if let Err(err) = state.dispatch(EngineCommand::StartScan).await {
                return RpcResponse::err("dispatch_failed", err.to_string());
            }
            RpcResponse::success(serde_json::json!({ "scanning": true }))
        }
        RpcRequest::StopScan => {
            let _ = state.dispatch(EngineCommand::StopScan).await;
            RpcResponse::success(serde_json::json!({ "scanning": false }))
        }
        RpcRequest::Send { device, paths } => handle_send(state, device, paths).await,
        RpcRequest::Accept { request } => handle_consent(state, request, true).await,
        RpcRequest::Decline { request } => handle_consent(state, request, false).await,
        RpcRequest::Cancel { transfer } => handle_cancel(state, transfer).await,
        RpcRequest::SetVisibility { visible } => {
            state.set_visible(visible).await;
            let _ = state.dispatch(EngineCommand::SetVisibility { visible }).await;
            RpcResponse::success(serde_json::json!({ "visible": visible }))
        }
        RpcRequest::CheckAirdrop => {
            let _ = state.dispatch(EngineCommand::CheckAirDrop).await;
            RpcResponse::success(serde_json::json!({ "checking": true }))
        }
    }
}

async fn handle_send(state: &AppState, device_id: String, paths: Vec<String>) -> RpcResponse {
    let Some(target) = state.get_device(&device_id).await else {
        return RpcResponse::err("device_not_found", "Selected device is no longer available");
    };
    let files = match expand_paths(&paths) {
        Ok(f) => f,
        Err(err) => return RpcResponse::err("invalid_paths", err.to_string()),
    };

    let transfer_id = format!("tx-{}", uuid::Uuid::new_v4());
    let cmd = match target.ui.protocol {
        ProtocolKind::Quickshare => EngineCommand::SendQuickShare {
            transfer_id: transfer_id.clone(),
            target,
            files,
        },
        ProtocolKind::AirDrop => EngineCommand::SendAirDrop {
            transfer_id: transfer_id.clone(),
            target,
            files,
        },
    };
    if let Err(err) = state.dispatch(cmd).await {
        return RpcResponse::err("dispatch_failed", err.to_string());
    }
    RpcResponse::success(serde_json::json!({ "transferId": transfer_id }))
}

async fn handle_consent(state: &AppState, request_id: String, accept: bool) -> RpcResponse {
    let incoming = state.get_incoming().await;
    let is_airdrop = incoming
        .as_ref()
        .is_some_and(|r| r.id == request_id && r.protocol == ProtocolKind::AirDrop)
        || request_id.starts_with("ad-in-");

    let cmd = if is_airdrop {
        EngineCommand::ConsentAirDrop {
            request_id: request_id.clone(),
            accept,
        }
    } else {
        EngineCommand::ConsentQuickShare {
            request_id: request_id.clone(),
            accept,
        }
    };
    if let Err(err) = state.dispatch(cmd).await {
        return RpcResponse::err("dispatch_failed", err.to_string());
    }
    state.clear_incoming_if(&request_id).await;
    RpcResponse::success(serde_json::json!({ "accepted": accept }))
}

async fn handle_cancel(state: &AppState, transfer_id: String) -> RpcResponse {
    let is_airdrop = state
        .get_transfer(&transfer_id)
        .await
        .is_some_and(|t| t.protocol == ProtocolKind::AirDrop)
        || transfer_id.starts_with("tx-");

    let mut dispatched = false;
    if is_airdrop {
        let _ = state
            .dispatch(EngineCommand::CancelAirDrop {
                transfer_id: transfer_id.clone(),
            })
            .await;
        dispatched = true;
    }
    if !dispatched || !transfer_id.starts_with("ad-") {
        let _ = state
            .dispatch(EngineCommand::CancelQuickShare { transfer_id })
            .await;
    }
    RpcResponse::success(serde_json::json!({ "cancelling": true }))
}
