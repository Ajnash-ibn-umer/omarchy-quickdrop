use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::task::JoinHandle;

use crate::protocol::{
    DeviceCategory, IncomingRequest, ProtocolKind, TransferDirection, TransferItem, TransferStatus,
    UnifiedDevice, now_ms, sanitize_label, sanitize_message, sum_file_bytes, summarize_paths,
};
use crate::state::{AppState, DeviceEntry};

/// Duration of an `owly browse` discovery pass.
const AIRDROP_BROWSE_SECS: u64 = 12;

/// Parsed subset of `owly doctor --json`.
#[derive(Debug, Clone, Deserialize)]
pub struct OwlyDoctorReport {
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub hardware: bool,
    #[serde(default)]
    pub issues: Vec<String>,
    #[serde(default)]
    pub missing: Vec<OwlyMissingItem>,
}

/// One diagnostic blocker reported by `owly doctor --json`.
#[derive(Debug, Clone, Deserialize)]
pub struct OwlyMissingItem {
    #[serde(default)]
    pub say: String,
}

/// Summary extracted from `owly doctor --json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AirDropDiag {
    pub ready: bool,
    pub driver: Option<String>,
    pub mode: Option<String>,
    pub warning: Option<String>,
    pub firewall_note: Option<String>,
}

/// Parsed receiver entry from `owly browse` stdout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedBrowseLine {
    pub instance: String,
    pub name: String,
    pub addr: String,
}

/// Incremental event parsed from `owly send` stdout/stderr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendProgressEvent {
    Accepted,
    Progress { sent: u64, total: u64 },
    Delivered,
    Declined,
    Failed(String),
}

/// Manages `owly` CLI processes for AirDrop diagnostics, discovery, send, and receive.
pub struct AirDropEngine {
    alias: String,
    download_dir: PathBuf,
    state: AppState,
    radio_child: Option<Child>,
    browse_task: Option<JoinHandle<()>>,
    active_send_id: Option<String>,
    active_send_task: Option<JoinHandle<()>>,
    receive_stdin: Option<ChildStdin>,
    receive_task: Option<JoinHandle<()>>,
}

impl AirDropEngine {
    /// Creates an AirDrop engine bound to `state`.
    pub fn new(alias: String, download_dir: PathBuf, state: AppState) -> Self {
        Self {
            alias,
            download_dir,
            state,
            radio_child: None,
            browse_task: None,
            active_send_id: None,
            active_send_task: None,
            receive_stdin: None,
            receive_task: None,
        }
    }

    /// Runs `owly doctor --json` and updates protocol diagnostics in `state`.
    pub async fn refresh_diagnostics(&self) -> AirDropDiag {
        let diag = run_owly_doctor().await;
        self.state
            .set_airdrop_diag(
                diag.ready,
                diag.driver.clone(),
                diag.mode.clone(),
                diag.warning.clone(),
                diag.firewall_note.clone(),
            )
            .await;
        diag
    }

    /// Starts an AirDrop `owly browse` scan if `owly` hardware/radio checks allow it.
    pub async fn start_scan(&mut self) {
        self.stop_scan().await;
        let diag = self.refresh_diagnostics().await;
        if !diag.ready {
            self.release_radio_if_idle().await;
            return;
        }
        if let Err(err) = self.ensure_radio_up().await {
            self.state
                .set_airdrop_diag(
                    false,
                    diag.driver,
                    diag.mode,
                    Some(err),
                    diag.firewall_note,
                )
                .await;
            return;
        }

        self.state.clear_protocol_devices(ProtocolKind::AirDrop).await;
        self.state.set_protocol_scanning(ProtocolKind::AirDrop, true).await;

        let state = self.state.clone();
        let alias = self.alias.clone();
        self.browse_task = Some(tokio::spawn(async move {
            run_browse_loop(&state, &alias).await;
            state.set_protocol_scanning(ProtocolKind::AirDrop, false).await;
        }));
    }

    /// Stops any in-flight AirDrop browse task.
    pub async fn stop_scan(&mut self) {
        if let Some(handle) = self.browse_task.take() {
            handle.abort();
        }
        self.state.set_protocol_scanning(ProtocolKind::AirDrop, false).await;
        self.release_radio_if_idle().await;
    }

    /// Starts an AirDrop send transfer using `owly send`.
    pub async fn send_files(
        &mut self,
        transfer_id: String,
        target: DeviceEntry,
        files: Vec<String>,
    ) {
        let total_bytes = sum_file_bytes(&files);
        self.state
            .upsert_transfer(TransferItem {
                id: transfer_id.clone(),
                protocol: ProtocolKind::AirDrop,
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
            })
            .await;

        if let Err(err) = self.ensure_radio_up().await {
            self.state.fail_transfer_if_active(&transfer_id, err).await;
            return;
        }

        if let Some(prev) = self.active_send_task.take() {
            prev.abort();
        }
        self.active_send_id = Some(transfer_id.clone());
        let state = self.state.clone();
        let alias = self.alias.clone();
        self.active_send_task = Some(tokio::spawn(async move {
            execute_owly_send(&state, &transfer_id, &alias, &target, &files).await;
        }));
    }

    /// Cancels the active AirDrop send task if its ID matches.
    pub async fn cancel_transfer(&mut self, transfer_id: &str) {
        if self.active_send_id.as_deref() != Some(transfer_id) {
            return;
        }
        if let Some(handle) = self.active_send_task.take() {
            handle.abort();
        }
        self.active_send_id = None;
        self.state
            .update_transfer(transfer_id, |item| {
                item.state = TransferStatus::Cancelled;
            })
            .await;
        self.release_radio_if_idle().await;
    }

    /// Enables or disables the AirDrop receiver if the radio is ready.
    pub async fn set_receive_enabled(&mut self, enabled: bool) {
        if !enabled {
            self.stop_receiver().await;
            return;
        }
        if self.receive_task.is_some() {
            return;
        }
        let diag = self.refresh_diagnostics().await;
        if !diag.ready || self.ensure_radio_up().await.is_err() {
            return;
        }
        self.spawn_receiver().await;
    }

    /// Answers an active AirDrop receive prompt with `y` or `n`.
    pub async fn answer_incoming(&mut self, request_id: &str, accept: bool) {
        let Some(stdin) = &mut self.receive_stdin else {
            self.state.clear_incoming_if(request_id).await;
            return;
        };
        let reply = if accept { b"y\n" } else { b"n\n" };
        let _ = stdin.write_all(reply).await;
        let _ = stdin.flush().await;
        self.state.clear_incoming_if(request_id).await;
    }

    /// Stops all AirDrop tasks and releases any held `awdl0` radio lease.
    pub async fn shutdown(&mut self) {
        if let Some(handle) = self.browse_task.take() {
            handle.abort();
        }
        if let Some(handle) = self.active_send_task.take() {
            handle.abort();
        }
        self.stop_receiver().await;
        self.stop_radio().await;
    }

    async fn ensure_radio_up(&mut self) -> Result<(), String> {
        if Path::new("/sys/class/net/awdl0").exists() {
            return Ok(());
        }
        if let Some(child) = &mut self.radio_child {
            if child.try_wait().ok().flatten().is_none() {
                return wait_for_awdl0(child).await;
            }
            self.radio_child = None;
        }
        let mut child = Command::new("owly")
            .args(["radio", "up"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("Failed to start owly radio: {e}"))?;
        let res = wait_for_awdl0(&mut child).await;
        if res.is_err() {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return res;
        }
        self.radio_child = Some(child);
        Ok(())
    }

    async fn release_radio_if_idle(&mut self) {
        let browse_busy = self.browse_task.as_ref().is_some_and(|h| !h.is_finished());
        let send_busy = self.active_send_task.as_ref().is_some_and(|h| !h.is_finished());
        let recv_busy = self.receive_task.as_ref().is_some_and(|h| !h.is_finished());
        if !browse_busy && !send_busy && !recv_busy {
            self.stop_radio().await;
        }
    }

    async fn stop_radio(&mut self) {
        if let Some(mut child) = self.radio_child.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }

    async fn spawn_receiver(&mut self) {
        let Ok(mut child) = Command::new("owly")
            .args(["receive", "--name", &self.alias, "--dir"])
            .arg(&self.download_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
        else {
            return;
        };
        self.receive_stdin = child.stdin.take();
        let state = self.state.clone();
        self.receive_task = Some(tokio::spawn(async move {
            monitor_owly_receive(&state, child).await;
        }));
    }

    async fn stop_receiver(&mut self) {
        self.receive_stdin = None;
        if let Some(handle) = self.receive_task.take() {
            handle.abort();
        }
        self.release_radio_if_idle().await;
    }
}

async fn run_owly_doctor() -> AirDropDiag {
    let output = Command::new("owly")
        .args(["doctor", "--json"])
        .output()
        .await;
    match output {
        Ok(out) if !out.stdout.is_empty() => {
            let text = String::from_utf8_lossy(&out.stdout);
            parse_doctor_json(&text)
        }
        Ok(out) => AirDropDiag {
            ready: false,
            driver: None,
            mode: None,
            warning: Some(sanitize_message(&String::from_utf8_lossy(&out.stderr))),
            firewall_note: None,
        },
        Err(err) => AirDropDiag {
            ready: false,
            driver: None,
            mode: None,
            warning: Some(format!("owly CLI unavailable: {err}")),
            firewall_note: None,
        },
    }
}

async fn wait_for_awdl0(child: &mut Child) -> Result<(), String> {
    for _ in 0..45 {
        if Path::new("/sys/class/net/awdl0").exists() {
            return Ok(());
        }
        if let Ok(Some(status)) = child.try_wait() {
            let msg = read_child_stderr(child).await;
            let detail = if msg.is_empty() {
                format!("owly radio exited ({status})")
            } else {
                msg
            };
            return Err(detail);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err("Timed out waiting for awdl0 interface".into())
}

async fn read_child_stderr(child: &mut Child) -> String {
    let Some(mut stderr) = child.stderr.take() else {
        return String::new();
    };
    let mut buf = String::new();
    let _ = stderr.read_to_string(&mut buf).await;
    sanitize_message(&buf)
}

async fn run_browse_loop(state: &AppState, alias: &str) {
    let Ok(mut child) = Command::new("owly")
        .args([
            "browse",
            "--name",
            alias,
            "--seconds",
            &AIRDROP_BROWSE_SECS.to_string(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    else {
        return;
    };

    let Some(stdout) = child.stdout.take() else {
        return;
    };
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if let Some(parsed) = parse_browse_line(&line) {
            upsert_airdrop_device(state, parsed).await;
        }
    }
    let _ = child.wait().await;
}

async fn upsert_airdrop_device(state: &AppState, parsed: ParsedBrowseLine) {
    let clean_name = sanitize_label(&parsed.name, "Apple Device");
    let category = infer_apple_category(&clean_name);
    let entry = DeviceEntry {
        ui: UnifiedDevice {
            id: format!("ad:{}", parsed.instance),
            protocol: ProtocolKind::AirDrop,
            name: clean_name,
            device_type: category,
            transport: "AWDL".to_string(),
            online: true,
            address: parsed.addr,
            ble: false,
            last_seen_ms: now_ms(),
        },
        raw_target: parsed.instance,
        raw_name: parsed.name,
    };
    state.upsert_device(entry).await;
}

async fn execute_owly_send(
    state: &AppState,
    transfer_id: &str,
    alias: &str,
    target: &DeviceEntry,
    files: &[String],
) {
    let target_arg = if target.raw_name.is_empty() {
        target.raw_target.as_str()
    } else {
        target.raw_name.as_str()
    };
    let mut cmd = Command::new("owly");
    cmd.args(["send", "--name", alias, "--to", target_arg, "--seconds", "30", "--"]);
    cmd.args(files);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);

    let Ok(mut child) = cmd.spawn() else {
        state
            .fail_transfer_if_active(transfer_id, "Failed to launch owly send".into())
            .await;
        return;
    };

    let stdout_task = child.stdout.take().map(|out| {
        let st = state.clone();
        let tid = transfer_id.to_string();
        tokio::spawn(async move { read_send_stream(&st, &tid, out).await })
    });
    let stderr_task = child.stderr.take().map(|err| {
        let st = state.clone();
        let tid = transfer_id.to_string();
        tokio::spawn(async move { read_send_stream(&st, &tid, err).await })
    });

    let status = child.wait().await;
    if let Some(t) = stdout_task {
        let _ = t.await;
    }
    if let Some(t) = stderr_task {
        let _ = t.await;
    }
    finalize_owly_send(state, transfer_id, status.ok().map(|s| s.success())).await;
}

async fn finalize_owly_send(
    state: &AppState,
    transfer_id: &str,
    succeeded: Option<bool>,
) {
    if succeeded == Some(true) {
        state
            .update_transfer(transfer_id, |item| {
                if item.state.is_active() {
                    item.state = TransferStatus::Completed;
                    item.transferred_bytes = item.total_bytes;
                }
            })
            .await;
        return;
    }
    state
        .fail_transfer_if_active(transfer_id, "AirDrop transfer did not complete".into())
        .await;
}

/// Reads `owly send` chunks splitting on both `\r` and `\n` for live progress.
async fn read_send_stream<R: tokio::io::AsyncRead + Unpin>(
    state: &AppState,
    transfer_id: &str,
    mut reader: R,
) {
    let mut buf = [0u8; 1024];
    let mut acc = String::new();
    while let Ok(n) = reader.read(&mut buf).await {
        if n == 0 {
            break;
        }
        acc.push_str(&String::from_utf8_lossy(&buf[..n]));
        drain_send_segments(state, transfer_id, &mut acc).await;
    }
    if !acc.trim().is_empty() {
        apply_send_line(state, transfer_id, acc.trim()).await;
    }
}

async fn drain_send_segments(state: &AppState, transfer_id: &str, acc: &mut String) {
    while let Some(pos) = acc.find(['\r', '\n']) {
        let segment = acc[..pos].trim().to_string();
        *acc = acc[pos + 1..].to_string();
        if !segment.is_empty() {
            apply_send_line(state, transfer_id, &segment).await;
        }
    }
}

async fn apply_send_line(state: &AppState, transfer_id: &str, line: &str) {
    let Some(ev) = parse_send_chunk(line) else {
        return;
    };
    state
        .update_transfer(transfer_id, |item| match ev {
            SendProgressEvent::Accepted => {
                item.state = TransferStatus::Transferring;
            }
            SendProgressEvent::Progress { sent, total } => {
                item.state = TransferStatus::Transferring;
                item.transferred_bytes = sent;
                if total > 0 {
                    item.total_bytes = total;
                }
            }
            SendProgressEvent::Delivered => {
                item.state = TransferStatus::Completed;
                item.transferred_bytes = item.total_bytes;
            }
            SendProgressEvent::Declined => {
                item.state = TransferStatus::Declined;
            }
            SendProgressEvent::Failed(reason) => {
                item.state = TransferStatus::Failed;
                item.error = Some(reason);
            }
        })
        .await;
}

async fn monitor_owly_receive(state: &AppState, mut child: Child) {
    let Some(stderr) = child.stderr.take() else {
        let _ = child.wait().await;
        return;
    };
    let mut lines = BufReader::new(stderr).lines();
    let mut current_id: Option<String> = None;
    let mut pending_sender = String::from("Apple Device");
    let mut pending_files: Vec<String> = Vec::new();
    let mut pending_bytes: u64 = 0;

    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if let Some(sender) = trimmed.strip_suffix(" wants to send:") {
            pending_sender = sanitize_label(sender.trim_matches('"'), "Apple Device");
            pending_files.clear();
            pending_bytes = 0;
            continue;
        }
        if trimmed.starts_with("accept? [y/N]") {
            let id = format!("ad-in-{}", uuid::Uuid::new_v4());
            current_id = Some(id.clone());
            state
                .set_incoming(Some(IncomingRequest {
                    id,
                    protocol: ProtocolKind::AirDrop,
                    sender_name: pending_sender.clone(),
                    device_type: infer_apple_category(&pending_sender),
                    pin_code: None,
                    file_names: pending_files.clone(),
                    file_count: pending_files.len().max(1),
                    total_bytes: pending_bytes,
                    text_preview: None,
                }))
                .await;
            continue;
        }
        if trimmed.contains("withdrawn") || trimmed.contains("timed out") {
            if let Some(id) = current_id.take() {
                state.clear_incoming_if(&id).await;
            }
            continue;
        }
        if let Some((name, size)) = parse_receive_offer_line(trimmed) {
            pending_files.push(name);
            pending_bytes = pending_bytes.saturating_add(size);
        }
    }
    let _ = child.wait().await;
}

fn parse_receive_offer_line(trimmed: &str) -> Option<(String, u64)> {
    if !trimmed.starts_with('"') {
        return None;
    }
    let end_quote = trimmed[1..].find('"')?;
    let name = sanitize_label(&trimmed[1..=end_quote], "file");
    let size = trimmed
        .strip_suffix(" bytes")
        .and_then(|s| s.split_whitespace().last())
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(0);
    Some((name, size))
}

/// Parses `owly doctor --json` into a clean UI diagnostic summary.
pub fn parse_doctor_json(raw: &str) -> AirDropDiag {
    let Ok(report) = serde_json::from_str::<OwlyDoctorReport>(raw) else {
        return AirDropDiag {
            ready: false,
            driver: None,
            mode: None,
            warning: Some("Could not parse owly doctor output".into()),
            firewall_note: None,
        };
    };

    let missing_msgs: Vec<String> = report
        .missing
        .iter()
        .map(|m| sanitize_message(&m.say))
        .filter(|s| !s.is_empty())
        .collect();
    let warning = if !report.hardware && missing_msgs.is_empty() {
        Some("Wi-Fi hardware does not support AWDL".into())
    } else if missing_msgs.is_empty() {
        None
    } else {
        Some(missing_msgs.join(" "))
    };
    let firewall_note = report
        .issues
        .first()
        .map(|s| sanitize_message(s))
        .filter(|s| !s.is_empty());

    AirDropDiag {
        ready: report.hardware && report.missing.is_empty(),
        driver: report.driver,
        mode: report.mode,
        warning,
        firewall_note,
    }
}

/// Parses one stdout line emitted by `owly browse`: `<instance> "<name>" (<addr>)`.
pub fn parse_browse_line(line: &str) -> Option<ParsedBrowseLine> {
    let trimmed = line.trim();
    let first_space = trimmed.find(char::is_whitespace)?;
    let instance = trimmed[..first_space].trim().to_string();
    let rest = trimmed[first_space..].trim_start();
    if !rest.starts_with('"') {
        return None;
    }
    let open_paren = rest.rfind(" (")?;
    if !rest.ends_with(')') {
        return None;
    }
    let quoted_name = rest[..open_paren].trim();
    let addr = rest[open_paren + 2..rest.len() - 1].trim().to_string();
    let name: String = serde_json::from_str(quoted_name)
        .unwrap_or_else(|_| quoted_name.trim_matches('"').to_string());
    if instance.is_empty() || addr.is_empty() {
        return None;
    }
    Some(ParsedBrowseLine {
        instance,
        name,
        addr,
    })
}

/// Parses one trimmed progress/status segment from `owly send`.
pub fn parse_send_chunk(segment: &str) -> Option<SendProgressEvent> {
    let trimmed = segment.trim();
    if trimmed == "accepted" {
        return Some(SendProgressEvent::Accepted);
    }
    if trimmed == "delivered" {
        return Some(SendProgressEvent::Delivered);
    }
    if trimmed == "declined" {
        return Some(SendProgressEvent::Declined);
    }
    if let Some(reason) = trimmed.strip_prefix("failed:") {
        return Some(SendProgressEvent::Failed(sanitize_message(reason)));
    }
    let nums = trimmed.strip_suffix(" bytes")?;
    let (sent_str, total_str) = nums.split_once('/')?;
    let sent = sent_str.trim().parse::<u64>().ok()?;
    let total = total_str.trim().parse::<u64>().ok()?;
    Some(SendProgressEvent::Progress { sent, total })
}

fn infer_apple_category(name: &str) -> DeviceCategory {
    let lower = name.to_lowercase();
    if lower.contains("ipad") {
        return DeviceCategory::Tablet;
    }
    if lower.contains("mac") {
        return DeviceCategory::Laptop;
    }
    DeviceCategory::Phone
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_doctor_json_reports_channel_blocker() {
        let json = r#"{
            "driver": "rtw89_8852be",
            "hardware": true,
            "issues": ["UFW is on."],
            "missing": [{"id": "radio", "say": "Move router to ch 6, 44 or 149."}],
            "mode": "shared"
        }"#;
        let diag = parse_doctor_json(json);
        assert!(!diag.ready);
        assert_eq!(diag.driver.as_deref(), Some("rtw89_8852be"));
        assert_eq!(diag.warning.as_deref(), Some("Move router to ch 6, 44 or 149."));
        assert_eq!(diag.firewall_note.as_deref(), Some("UFW is on."));
    }

    #[test]
    fn parse_doctor_json_reports_ready_when_clear() {
        let json = r#"{
            "driver": "rtw89_8852be",
            "hardware": true,
            "issues": [],
            "missing": [],
            "mode": "shared"
        }"#;
        let diag = parse_doctor_json(json);
        assert!(diag.ready);
        assert!(diag.warning.is_none());
    }

    #[test]
    fn parse_browse_line_handles_spaces_and_quotes() {
        let line = r#"a1b2c3d4e5f6   "Ash’s iPhone" ([fe80::1234%awdl0]:8770)"#;
        let parsed = parse_browse_line(line).expect("should parse browse line");
        assert_eq!(parsed.instance, "a1b2c3d4e5f6");
        assert_eq!(parsed.name, "Ash’s iPhone");
        assert_eq!(parsed.addr, "[fe80::1234%awdl0]:8770");
    }

    #[test]
    fn parse_send_chunk_handles_progress_and_outcomes() {
        assert_eq!(
            parse_send_chunk("accepted"),
            Some(SendProgressEvent::Accepted)
        );
        assert_eq!(
            parse_send_chunk("1048576 / 2097152 bytes"),
            Some(SendProgressEvent::Progress {
                sent: 1048576,
                total: 2097152
            })
        );
        assert_eq!(
            parse_send_chunk("delivered"),
            Some(SendProgressEvent::Delivered)
        );
        assert_eq!(
            parse_send_chunk("declined"),
            Some(SendProgressEvent::Declined)
        );
        assert_eq!(
            parse_send_chunk("failed: connection reset"),
            Some(SendProgressEvent::Failed("connection reset".into()))
        );
    }
}
