use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum length allowed for untrusted remote labels and filenames.
const MAX_LABEL_LEN: usize = 120;

/// Maximum number of files allowed when expanding folders recursively.
pub const MAX_EXPANDED_FILES: usize = 2048;

/// Supported peer sharing protocols.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProtocolKind {
    Quickshare,
    AirDrop,
}

/// Device category reported by Quick Share or inferred for AirDrop peers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceCategory {
    Phone,
    Tablet,
    Laptop,
    Unknown,
}

/// Lifecycle state of an inbound or outbound transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransferStatus {
    Preparing,
    Waiting,
    Transferring,
    Completed,
    Declined,
    Cancelled,
    Failed,
}

impl TransferStatus {
    /// Returns true if the transfer is still running or awaiting user action.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Preparing | Self::Waiting | Self::Transferring)
    }
}

/// Direction of a transfer relative to this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransferDirection {
    Incoming,
    Outgoing,
}

/// Unified nearby device entry shown in the QuickDrop panel.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedDevice {
    pub id: String,
    pub protocol: ProtocolKind,
    pub name: String,
    pub device_type: DeviceCategory,
    pub transport: String,
    pub online: bool,
    pub address: String,
    pub ble: bool,
    pub last_seen_ms: u64,
}

/// Incoming transfer request awaiting Accept or Decline.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingRequest {
    pub id: String,
    pub protocol: ProtocolKind,
    pub sender_name: String,
    pub device_type: DeviceCategory,
    pub pin_code: Option<String>,
    pub file_names: Vec<String>,
    pub file_count: usize,
    pub total_bytes: u64,
    pub text_preview: Option<String>,
}

/// Transfer entry tracked in the Activity section.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferItem {
    pub id: String,
    pub protocol: ProtocolKind,
    pub direction: TransferDirection,
    pub peer_name: String,
    pub title: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub transferred_bytes: u64,
    pub state: TransferStatus,
    pub pin_code: Option<String>,
    pub error: Option<String>,
    pub updated_at_ms: u64,
}

/// Per-protocol readiness and diagnostics exposed to the panel.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolDiagnostics {
    pub quickshare_ready: bool,
    pub quickshare_scanning: bool,
    pub quickshare_error: Option<String>,
    pub airdrop_ready: bool,
    pub airdrop_scanning: bool,
    pub airdrop_driver: Option<String>,
    pub airdrop_mode: Option<String>,
    pub airdrop_warning: Option<String>,
    pub airdrop_firewall_note: Option<String>,
}

/// Top-level daemon status metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonSummary {
    pub status: String,
    pub alias: String,
    pub visible: bool,
    pub scanning: bool,
    pub destination: String,
}

/// Complete snapshot returned by the `snapshot` RPC command.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub daemon: DaemonSummary,
    pub protocols: ProtocolDiagnostics,
    pub devices: Vec<UnifiedDevice>,
    pub incoming: Option<IncomingRequest>,
    pub transfers: Vec<TransferItem>,
}

/// JSON-RPC request sent over the Unix socket.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum RpcRequest {
    Snapshot,
    Scan,
    StopScan,
    Send {
        device: String,
        paths: Vec<String>,
    },
    Accept {
        request: String,
    },
    Decline {
        request: String,
    },
    Cancel {
        transfer: String,
    },
    SetVisibility {
        visible: bool,
    },
    CheckAirdrop,
}

/// JSON-RPC error payload.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

/// JSON-RPC response wrapper matching Omarchy service conventions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl RpcResponse {
    /// Builds a successful response containing a JSON value.
    pub fn success(value: serde_json::Value) -> Self {
        Self {
            ok: true,
            result: Some(value),
            error: None,
        }
    }

    /// Builds an error response with a machine code and human message.
    pub fn err(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            ok: false,
            result: None,
            error: Some(RpcError {
                code: code.into(),
                message: message.into(),
            }),
        }
    }
}

/// Returns current UNIX epoch time in milliseconds.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Strips control characters and angle brackets from untrusted remote strings.
pub fn sanitize_label(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|&c| c != '<' && c != '>' && c != '&')
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return fallback.to_string();
    }
    collapsed.chars().take(MAX_LABEL_LEN).collect()
}

/// Sanitizes an error or diagnostic message without stripping harmless symbols.
pub fn sanitize_message(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(240).collect()
}

/// Expands files and directories into a bounded flat list of existing file paths.
pub fn expand_paths(inputs: &[String]) -> anyhow::Result<Vec<String>> {
    let mut files = Vec::new();
    for raw in inputs {
        let path = std::path::Path::new(raw);
        if !path.exists() {
            anyhow::bail!("Path does not exist: {}", sanitize_label(raw, "unknown"));
        }
        collect_path(path, &mut files)?;
    }
    if files.is_empty() {
        anyhow::bail!("No files found in selection");
    }
    Ok(files)
}

/// Recursively collects regular files up to `MAX_EXPANDED_FILES`.
fn collect_path(path: &std::path::Path, out: &mut Vec<String>) -> anyhow::Result<()> {
    if out.len() >= MAX_EXPANDED_FILES {
        anyhow::bail!("Selection exceeds {} file limit", MAX_EXPANDED_FILES);
    }
    if path.is_file() {
        out.push(path.to_string_lossy().into_owned());
        return Ok(());
    }
    if !path.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        collect_path(&entry.path(), out)?;
    }
    Ok(())
}

/// Computes total byte size across a list of regular files.
pub fn sum_file_bytes(paths: &[String]) -> u64 {
    paths
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum()
}

/// Builds a concise display title for a list of selected file paths.
pub fn summarize_paths(paths: &[String]) -> String {
    if paths.len() == 1 {
        let name = std::path::Path::new(&paths[0])
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("1 file");
        return sanitize_label(name, "1 file");
    }
    format!("{} files", paths.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_label_strips_markup_and_controls() {
        let dirty = "Pixel\n\t<img src=x>&\x07 Phone";
        assert_eq!(sanitize_label(dirty, "Unknown"), "Pixel img src=x Phone");
    }

    #[test]
    fn sanitize_label_uses_fallback_when_empty() {
        assert_eq!(sanitize_label("   <>\n", "Device"), "Device");
    }
}
