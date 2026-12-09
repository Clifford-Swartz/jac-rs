# JAC (`jac-rs`)

Native Rust desktop AI workbench built with `egui` / `eframe` (`wgpu`) — agentic chat, tool calling, MCP servers, local & OpenRouter LLMs, desktop computer-use, CAD/PCB/electronics simulation panels, and zero-port-forwarding remote pairing via `jaccode.org`.

## Prerequisites

- **Rust toolchain** (`rustup` / `cargo` 1.85+): https://rustup.rs/
- **Windows:** Visual Studio Build Tools with *Desktop development with C++*
- **macOS:** Xcode Command Line Tools (`xcode-select --install`)

## Build & Run

### Windows
```powershell
git clone https://github.com/Clifford-Swartz/jac-rs.git
cd jac-rs
cargo build --release
.\target\release\jac-rs.exe
```
*(Or double-click `Launch JAC Rust.cmd` after building.)*

### macOS
```bash
git clone https://github.com/Clifford-Swartz/jac-rs.git
cd jac-rs
./scripts/build_macos_app.sh
```

## Configuration & Remote Pairing (`jaccode.org`)

Configuration is stored locally at `~/.jac/config.json` (never committed to git):
- **Models:** Add an OpenRouter API key or point to your local GGUF / Strata engine in **Settings**.
- **Remote Access:** Open **Settings → Remote Access** and click **Pair with jaccode.org** for 1-click browser approval (creates an outbound encrypted `wss://` relay with no port forwarding required).
