# Contributing to QuickDrop

## Development Setup

### Prerequisites
- Omarchy 4.0+ (`omarchy`, `omarchy-shell`, `qmllint`)
- Rust toolchain (`cargo`, `rustc`) and `protoc` (`protobuf`)
- `bluez` (`bluetoothd`) for Quick Share BLE features
- Optional: `owly` + `owlyd.service` for AirDrop testing

### Building Without Triggering Omarchy's File Watcher

Omarchy recursively watches `~/.config/omarchy/plugins/` and reloads plugins whenever files inside change. **Never run `cargo build` or `cargo test` with `target/` inside the plugin folder.**

Always use `./scripts/build-controller` or set `CARGO_TARGET_DIR`:

```bash
# Run unit tests
CARGO_TARGET_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/omarchy-quickdrop/target" \
  cargo test --manifest-path controller/Cargo.toml

# Build release binary and install to ~/.local/bin/quickdrop-controller-bin
./scripts/build-controller
```

## Validation Checklist

Run these checks before committing changes:

1. **Rust unit tests:**
   ```bash
   CARGO_TARGET_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/omarchy-quickdrop/target" \
     cargo test --manifest-path controller/Cargo.toml
   ```
2. **Omarchy manifest validation:**
   ```bash
   omarchy plugin validate ~/.config/omarchy/plugins/ajn-ash.quickdrop
   ```
3. **Offscreen widget render & QML error check:**
   ```bash
   omarchy agent look plugin ~/.config/omarchy/plugins/ajn-ash.quickdrop
   ```
4. **Live daemon reload & smoke test:**
   ```bash
   pkill -f '[q]uickdrop-controller-bin' || true
   omarchy-shell shell reloadPlugins
   ./bin/quickdrop-controller snapshot
   ```

## Coding & Safety Guidelines

- Keep functions small and shallow (maximum 3 nested blocks per function).
- Never bind untrusted data (remote device names, filenames, diagnostics) to QML `Text` without `textFormat: Text.PlainText`.
- Wrap all QML animations with `Style.duration(ms)`.
- Keep translations in `i18n/` and access them via `Commons.Translations`.
