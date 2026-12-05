mod airdrop;
mod ipc;
mod protocol;
mod quickshare;
mod state;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::airdrop::AirDropEngine;
use crate::protocol::{RpcRequest, RpcResponse, sanitize_label};
use crate::quickshare::QuickShareEngine;
use crate::state::{AppState, EngineCommand};

#[derive(Parser)]
#[command(name = "quickdrop-controller", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the background QuickDrop daemon (Quick Share + AirDrop).
    Daemon,
    /// Fetch the current unified daemon, protocol, device, and transfer snapshot.
    Snapshot,
    /// Start scanning for nearby Quick Share and AirDrop devices.
    Scan,
    /// Stop active device scanning.
    StopScan,
    /// Send files or folders to a discovered device by ID.
    Send {
        #[arg(long)]
        device: String,
        #[arg(long = "path", required = true)]
        paths: Vec<String>,
    },
    /// Accept an incoming transfer request.
    Accept {
        #[arg(long)]
        request: String,
    },
    /// Decline an incoming transfer request.
    Decline {
        #[arg(long)]
        request: String,
    },
    /// Cancel an active transfer.
    Cancel {
        #[arg(long)]
        transfer: String,
    },
    /// Toggle discoverable visibility (`true` or `false`).
    SetVisibility {
        #[arg(long)]
        visible: String,
    },
    /// Re-run AirDrop hardware/channel diagnostics.
    CheckAirdrop,
}

#[tokio::main]
async fn main() -> ExitCode {
    init_tracing();
    let cli = Cli::parse();

    match cli.command {
        Command::Daemon => match run_daemon().await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                let resp = serde_json::json!({
                    "ok": false,
                    "error": { "code": "daemon_failed", "message": err.to_string() }
                });
                println!("{resp}");
                ExitCode::from(1)
            }
        },
        other => run_client_command(other).await,
    }
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,mdns_sd=warn,bluez_async=warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

async fn run_client_command(cmd: Command) -> ExitCode {
    let req = match cmd {
        Command::Snapshot => RpcRequest::Snapshot,
        Command::Scan => RpcRequest::Scan,
        Command::StopScan => RpcRequest::StopScan,
        Command::Send { device, paths } => RpcRequest::Send { device, paths },
        Command::Accept { request } => RpcRequest::Accept { request },
        Command::Decline { request } => RpcRequest::Decline { request },
        Command::Cancel { transfer } => RpcRequest::Cancel { transfer },
        Command::SetVisibility { visible } => RpcRequest::SetVisibility {
            visible: visible == "true" || visible == "1",
        },
        Command::CheckAirdrop => RpcRequest::CheckAirdrop,
        Command::Daemon => unreachable!(),
    };

    match ipc::send_rpc(&req).await {
        Ok(resp) => {
            println!("{}", serde_json::to_string(&resp).unwrap_or_default());
            if resp.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(err) => {
            let resp = RpcResponse::err("rpc_failed", err.to_string());
            println!("{}", serde_json::to_string(&resp).unwrap_or_default());
            ExitCode::from(1)
        }
    }
}

async fn run_daemon() -> anyhow::Result<()> {
    let alias = resolve_hostname();
    let download_dir = resolve_download_dir();
    let _ = std::fs::create_dir_all(&download_dir);

    let (state, mut cmd_rx) = AppState::new(alias.clone(), download_dir.to_string_lossy().into_owned());
    let ctk = CancellationToken::new();

    let mut qs_engine = QuickShareEngine::new(alias.clone(), download_dir.clone(), state.clone());
    let mut ad_engine = AirDropEngine::new(alias, download_dir, state.clone());

    qs_engine.start(ctk.clone()).await;
    let _ = ad_engine.refresh_diagnostics().await;

    let sock_state = state.clone();
    let sock_ctk = ctk.clone();
    let sock_task = tokio::spawn(async move {
        if let Err(err) = ipc::serve_unix_socket(sock_state, sock_ctk).await {
            tracing::error!("Unix socket server exited: {err}");
        }
    });

    println!(r#"{{"event":"ready","ok":true}}"#);

    run_command_loop(&mut cmd_rx, &mut qs_engine, &mut ad_engine, &ctk).await;

    ctk.cancel();
    qs_engine.shutdown().await;
    ad_engine.shutdown().await;
    let _ = sock_task.await;
    Ok(())
}

async fn run_command_loop(
    cmd_rx: &mut mpsc::Receiver<EngineCommand>,
    qs: &mut QuickShareEngine,
    ad: &mut AirDropEngine,
    ctk: &CancellationToken,
) {
    let mut sigterm =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = wait_sigterm(&mut sigterm) => break,
            _ = ctk.cancelled() => break,
            Some(cmd) = cmd_rx.recv() => handle_engine_command(cmd, qs, ad).await,
        }
    }
}

async fn wait_sigterm(sigterm: &mut Option<tokio::signal::unix::Signal>) {
    match sigterm {
        Some(sig) => {
            let _ = sig.recv().await;
        }
        None => std::future::pending::<()>().await,
    }
}

async fn handle_engine_command(
    cmd: EngineCommand,
    qs: &mut QuickShareEngine,
    ad: &mut AirDropEngine,
) {
    match cmd {
        EngineCommand::StartScan => {
            qs.start_scan().await;
            ad.start_scan().await;
        }
        EngineCommand::StopScan => {
            qs.stop_scan().await;
            ad.stop_scan().await;
        }
        EngineCommand::SendQuickShare {
            transfer_id,
            target,
            files,
        } => {
            qs.send_files(transfer_id, target, files).await;
        }
        EngineCommand::SendAirDrop {
            transfer_id,
            target,
            files,
        } => {
            ad.send_files(transfer_id, target, files).await;
        }
        EngineCommand::ConsentQuickShare { request_id, accept } => {
            qs.send_consent(&request_id, accept).await;
        }
        EngineCommand::ConsentAirDrop { request_id, accept } => {
            ad.answer_incoming(&request_id, accept).await;
        }
        EngineCommand::CancelQuickShare { transfer_id } => {
            qs.cancel_transfer(&transfer_id);
        }
        EngineCommand::CancelAirDrop { transfer_id } => {
            ad.cancel_transfer(&transfer_id).await;
        }
        EngineCommand::SetVisibility { visible } => {
            qs.set_visibility(visible).await;
            ad.set_receive_enabled(visible).await;
        }
        EngineCommand::CheckAirDrop => {
            let _ = ad.refresh_diagnostics().await;
        }
    }
}

fn resolve_hostname() -> String {
    if let Ok(raw) = std::fs::read_to_string("/etc/hostname") {
        let clean = sanitize_label(&raw, "");
        if !clean.is_empty() {
            return clean;
        }
    }
    std::env::var("HOSTNAME")
        .map(|h| sanitize_label(&h, "Omarchy"))
        .unwrap_or_else(|_| "Omarchy".into())
}

fn resolve_download_dir() -> PathBuf {
    dirs::download_dir().unwrap_or_else(|| {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("Downloads")
    })
}
