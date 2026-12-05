# QuickDrop for Omarchy

A native **Omarchy Shell** plugin (`ajn-ash.quickdrop`) for the **right top bar** that unifies **Google Quick Share** (Android / Windows) and **Apple AirDrop** (iOS / macOS) file sharing in a single bar widget and background controller daemon.

## Features

- **Right Top Bar Widget & Native Panel:** Uses Omarchy's `Panel`, `KeyboardPanel`, and theme colors/typography automatically.
- **Unified Send Flow:** Click **Send Files** or **Send Folder** to open the native file chooser (`omarchy-file-select`), automatically scan both Quick Share and AirDrop devices, and click any device to connect and transfer.
- **Protocol Filters:** View **All**, **Quick Share**, or **AirDrop** devices together in one list with device-type icons and transport badges (`Wi-Fi LAN`, `BLE`, `AWDL`).
- **Incoming Transfer Prompts & Notifications:** Desktop notifications via `omarchy-notification-send` and an in-panel **Accept / Decline** card showing sender name, file count/size, and Quick Share 4-digit verification PIN.
- **Live Transfer Activity:** Real-time progress bars, transfer states (`CONNECTING`, `WAITING PIN`, `TRANSFERRING`, `COMPLETE`, `DECLINED`, `CANCELLED`, `FAILED`), and one-click cancellation.
- **Discoverability Toggle & AirDrop Diagnostics:** Toggle receive visibility from the panel header and inspect live `owly doctor` hardware/channel/firewall diagnostics without blocking Quick Share.

## Workflow

```mermaid
flowchart TD
    U[Click QuickDrop on Right Top Bar] --> P[QuickDrop Panel Opens]
    P --> S[Click Send Files or Send Folder]
    S --> FS[omarchy-file-select Opens]
    FS -->|Items Selected| R[Store Selection, Trigger Scan, Re-open Panel]
    R --> QS[Quick Share Engine: mDNS + BLE Scan]
    R --> AD[AirDrop Engine: owly radio up + owly browse]
    QS --> M[Unified Device List]
    AD --> M
    M --> C[Select Target Device]
    C -->|Quick Share| QST[rqs_lib UKEY2 + PIN + TCP/BLE/Wi-Fi Direct Transfer]
    C -->|AirDrop| ADT[owly send + BLE Wake + AWDL /Ask & /Upload]
    QST --> PR[Live Progress in Transfers Section]
    ADT --> PR
```

## Requirements

- **Omarchy 4.0+** (provides `omarchy-shell`, `omarchy-file-select`, `omarchy-notification-send`, and `setpriv`)
- **Rust toolchain (`cargo`, `rustc`) + `protobuf` (`protoc`)** to build `quickdrop-controller-bin`
- **Quick Share:**
  - `bluez` (`bluetoothd`) for Bluetooth LE discovery and L2CAP/GATT advertising
  - Local network mDNS (`_FC9F5ED42C8A._tcp.local.`) or BLE + Wi-Fi Direct
- **AirDrop (optional):**
  - [`owly`](https://github.com/t4t5/owly) (`owly` CLI + `owlyd.service`) installed and running
  - Wi-Fi hardware/mode supported by `owly doctor` (in `shared` mode, your Wi-Fi AP must be on channel `6`, `44`, or `149`)
  - If receiving over AirDrop with UFW enabled, allow TCP port `8771` from `fe80::/10` on `awdl0`

> QuickDrop degrades gracefully: if `owly` is unavailable or your Wi-Fi card is on an incompatible channel for AirDrop `shared` mode, QuickDrop surfaces the `owly doctor` warning in the panel while **Quick Share** continues to work normally.

## Installation

1. Add and enable the plugin from GitHub:

   ```bash
   omarchy plugin add https://github.com/Ajnash-ibn-umer/omarchy-quickdrop --enable --yes
   ```

2. Build and install the Rust controller binary (`~/.local/bin/quickdrop-controller-bin`):

   ```bash
   ~/.config/omarchy/plugins/ajn-ash.quickdrop/scripts/build-controller
   ```

3. Place the widget on the right top bar and reload Omarchy plugins:

   ```bash
   omarchy bar put ajn-ash.quickdrop --section right
   omarchy-shell shell reloadPlugins
   ```

## Usage

### Sending Files

1. Click the **QuickDrop** icon (`󰒗`) in the right top bar (or run `omarchy-shell -q shell summon ajn-ash.quickdrop`).
2. Click **Send Files** (`f`) or **Send Folder** (`d`).
3. Pick files or a folder in the file chooser. QuickDrop automatically starts scanning for nearby **Quick Share** and **AirDrop** receivers and re-opens the panel.
4. Click a discovered device to connect and transfer.

You can also click any already-listed device first when no files are selected to pick files and send directly to that device.

### Keyboard Shortcuts & IPC

| Key / Action | Effect |
| --- | --- |
| `f` | Choose files and scan nearby devices |
| `d` | Choose a folder and scan nearby devices |
| `r` | Scan / rescan nearby Quick Share & AirDrop devices |
| `Tab` | Switch to neighbouring bar panel |
| `Esc` | Close the QuickDrop panel |
| Middle-click bar icon | Trigger an immediate device scan |

Shell IPC targets on `ajn-ash.quickdrop`:

```bash
omarchy-shell -q shell summon ajn-ash.quickdrop
omarchy-shell -q shell call ajn-ash.quickdrop scan
```

## Flea File Manager Integration

QuickDrop bundles a native **[Flea](https://github.com/thisisgm/flea)** plugin (`flea-plugin/`, Protocol v1) providing both a **Send to -> QuickDrop** target list and a **Share with QuickDrop…** file menu action.

### Install & Enable in Flea

```bash
flea plugin validate ~/.config/omarchy/plugins/ajn-ash.quickdrop/flea-plugin
flea plugin add ~/.config/omarchy/plugins/ajn-ash.quickdrop/flea-plugin
flea plugin enable ajn-ash.quickdrop
```

### Flea Workflows

- **Direct Send (`send-target`):** Right-click selected files/folders in Flea, expand **QuickDrop**, and click any nearby Quick Share or AirDrop device to send directly with live progress in Flea.
- **Interactive Panel (`menu-action`):** Right-click selected files/folders and click **Share with QuickDrop…** to stage the selection (`FLEA` badge in the QuickDrop panel), scan both protocols, and choose a device.
- **Optional Keyboard Shortcut (`~/.config/flea/keys.toml`):**

  ```toml
  [[ctrlshift]]
  key = "Q"
  action = "ajn-ash.quickdrop:open-quickdrop"
  ```

## Runtime Data & Security

- **Control socket:** `$XDG_RUNTIME_DIR/omarchy-quickdrop.sock` (permissions `0600`)
- **Compiled binary:** `~/.local/bin/quickdrop-controller-bin`
- **Cargo build cache:** `${XDG_CACHE_HOME:-$HOME/.cache}/omarchy-quickdrop/target` (kept outside the plugin tree so Omarchy's file watcher is not triggered by build artifacts)
- **Incoming directory:** XDG Downloads directory (typically `~/Downloads`)
- **Explicit consent:** Incoming transfers never auto-accept; users must explicitly click **Accept**.
- **UI safety:** Remote device names, filenames, and diagnostics are sanitized before notifications and rendered with `textFormat: Text.PlainText`.

## Documentation

- [Architecture & RPC Reference](docs/ARCHITECTURE.md)
- [Contributing & Development Guide](CONTRIBUTING.md)
- [License (MIT)](LICENSE)

## Open-Source References

QuickDrop builds on and integrates with the Linux open-source sharing ecosystem:

- **Quick Share protocol core (`rqs_lib`):** [`ignotusbucius/open-quickshare`](https://github.com/ignotusbucius/open-quickshare) (fork/continuation of [`Martichou/rquickshare`](https://github.com/Martichou/rquickshare) and [`nozwock/packet`](https://github.com/nozwock/packet))
- **AirDrop AWDL radio & CLI (`owly` / `owlyd`):** [`t4t5/owly`](https://github.com/t4t5/owly) (referenced by [`netmojo-systems/omdrop-plugin`](https://github.com/netmojo-systems/omdrop-plugin))
- **Omarchy service + controller architecture reference:** [`cryptobredda/omarchy-localsend`](https://github.com/cryptobredda/omarchy-localsend)
