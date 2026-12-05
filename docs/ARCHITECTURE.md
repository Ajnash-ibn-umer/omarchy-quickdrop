# QuickDrop Architecture

QuickDrop splits UI presentation, session supervision, and protocol transport across three thin layers so the Omarchy shell stays responsive and free of blocking I/O.

## Component Overview

| Layer | File | Responsibility |
| --- | --- | --- |
| **Bar Widget & Panel** | `widget/QuickDropBar.qml` | Right-top bar `Panel` + `KeyboardPanel` UI, protocol filter chips, device rows, incoming prompt card, and transfer progress rows. |
| **Shell Service** | `service/QuickDropService.qml` | Supervises `quickdrop-controller daemon` via `setpriv --pdeathsig TERM`, runs `omarchy-file-select`, queues JSON-RPC CLI calls, polls snapshots, and dispatches `omarchy-notification-send`. |
| **Launcher** | `bin/quickdrop-controller` | Resolves `~/.local/bin/quickdrop-controller-bin` (or cached Cargo release build) and execs it. |
| **Daemon & CLI** | `controller/src/main.rs` | Entrypoint for `daemon` mode and short-lived client RPC subcommands. |
| **IPC Server/Client** | `controller/src/ipc.rs` | Newline-delimited JSON over `$XDG_RUNTIME_DIR/omarchy-quickdrop.sock` (`0600`). |
| **Unified State** | `controller/src/state.rs` | Thread-safe `AppState` merging Quick Share + AirDrop devices (90s TTL), incoming request state, and transfer history (capped at 12 items). |
| **Protocol Models** | `controller/src/protocol.rs` | Shared JSON types, string sanitization (`sanitize_label`, `sanitize_message`), and bounded recursive folder expansion (`MAX_EXPANDED_FILES = 2048`). |
| **Quick Share Engine** | `controller/src/quickshare.rs` | Wraps `rqs_lib::RQS` (mDNS + TCP + BlueZ BLE discovery, GATT/L2CAP receiver, UKEY2, Wi-Fi Direct upgrades). |
| **AirDrop Engine** | `controller/src/airdrop.rs` | Wraps `owly doctor --json`, on-demand `owly radio up` lease management, `owly browse`, `owly send`, and `owly receive`. |

## IPC Protocol

Each CLI subcommand connects to `$XDG_RUNTIME_DIR/omarchy-quickdrop.sock`, writes a single JSON line (`RpcRequest`), and reads one JSON response line (`RpcResponse`).

### Supported Commands

- `snapshot` -> `{ "cmd": "snapshot" }`
  Returns `{ ok: true, result: { daemon, protocols, devices, incoming, transfers } }`.
- `scan` -> `{ "cmd": "scan" }`
  Starts a 20s `rqs_lib` Quick Share discovery burst and, if `owly doctor --json` reports AirDrop ready, acquires an `owly radio up` lease and runs `owly browse --seconds 12`.
- `stop-scan` -> `{ "cmd": "stop-scan" }`
  Cancels active Quick Share and AirDrop scans and releases an idle `owly` radio lease.
- `send --device <id> --path <path>...` -> `{ "cmd": "send", "device": "...", "paths": [...] }`
  Expands any directories into regular file paths and routes to `QuickShareEngine::send_files` (`qs:...`) or `AirDropEngine::send_files` (`ad:...`).
- `accept --request <id>` / `decline --request <id>`
  Immediately clears `state.incoming` to prevent UI lag, then forwards `ConsentAccept` / `ConsentDecline` to `rqs_lib` or writes `y\n` / `n\n` to `owly receive` stdin.
- `cancel --transfer <id>`
  Sends `TransferAction::TransferCancel` to `rqs_lib` or aborts the active `owly send` child process.
- `set-visibility --visible <true|false>`
  Updates Quick Share `Visibility` (`Visible` / `Invisible`) and toggles `owly receive` when AirDrop hardware/radio is ready.
- `check-airdrop`
  Re-runs `owly doctor --json` and updates `protocols.airdrop*` fields immediately.

## Protocol Lifecycle & Graceful Degradation

### Quick Share (`rqs_lib`)
1. On daemon startup, `RQS::run()` binds TCP listeners, mDNS responder, and BlueZ BLE listener/GATT/L2CAP servers (if Bluetooth is powered on).
2. During `scan`, `rqs.discovery(...)` runs mDNS (`_FC9F5ED42C8A._tcp.local.`) and BLE recipient scanning (`0xFEF3`), normalizing discovered peers with `id = "qs:<endpoint_id>"`.
3. Inbound transfers surface in `state.incoming` on `TransferState::WaitingForUserConsent` with optional 4-digit PIN and clear immediately upon consent or transition to `ReceivingFiles`.

### AirDrop (`owly`)
1. `owly doctor --json` checks Wi-Fi driver/mode, channel compatibility, and firewall notes without requiring root.
2. Only when AirDrop is ready does `scan` or `send` spawn `owly radio up` (holding `awdl0` solely for the active operation and killing the child on idle/shutdown).
3. `owly browse` stdout lines (`<instance> "<name>" (<addr>)`) are parsed into `id = "ad:<instance>"` devices.
4. `owly send` progress lines on stderr (`accepted`, `\r<sent> / <total> bytes`, `delivered`, `declined`, `failed: ...`) are split on both `\r` and `\n` for live UI progress updates.

## Security & UI Safety Invariants

- **Untrusted text handling:** Remote peer names, filenames, and CLI diagnostics pass through `sanitize_label` / `sanitize_message` in Rust and `safeRemote()` in QML before entering desktop notifications (`omarchy-notification-send`).
- **Plain-text rendering:** All dynamic `Text` elements in `widget/QuickDropBar.qml` explicitly set `textFormat: Text.PlainText`.
- **No shell interpolation:** Process invocations in both Rust (`tokio::process::Command`) and QML (`Quickshell.Io.Process`) pass argument arrays directly.
- **Socket permissions:** `$XDG_RUNTIME_DIR/omarchy-quickdrop.sock` is explicitly `chmod 0600`.
