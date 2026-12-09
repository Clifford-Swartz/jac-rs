# JAC (`jac-rs`)

Native Rust desktop AI workbench built with `egui` / `eframe` (`wgpu`) — agentic chat, tool calling, MCP servers, local & OpenRouter LLMs, desktop computer-use, CAD/PCB/electronics simulation panels, and zero-port-forwarding remote pairing via `jaccode.org`.

## Download (No Rust Required)

Grab the latest pre-built desktop binary from **[GitHub Releases](https://github.com/Clifford-Swartz/jac-rs/releases/latest)**:

- **Windows (x64):** Download **`JAC-Windows-x64.exe`** (or **`JAC-Windows-x64.zip`**) and run it *(SmartScreen: click **More info → Run anyway**)*.
- **macOS (Apple Silicon M1/M2/M3/M4):** Download **`JAC-macOS-AppleSilicon.zip`**, unzip, drag **`JAC.app`** to `/Applications`, and run `xattr -cr /Applications/JAC.app` once before opening.

---

## Configuration & Remote Pairing (`jaccode.org`)

Configuration is stored locally at `~/.jac/config.json` (never committed to git):
- **Models:** Add an OpenRouter API key or point to your local GGUF / LM Studio / Ollama / Strata engine in **Settings**.
- **Remote Access:** Open **Settings → Remote Access** and click **Pair with jaccode.org** for 1-click browser approval (creates an outbound encrypted `wss://` relay with no port forwarding required).

---

## Build from Source

### Prerequisites
- **Rust toolchain** (`rustup` / `cargo` 1.85+): https://rustup.rs/
- **Windows:** Visual Studio Build Tools with *Desktop development with C++*
- **macOS:** Xcode Command Line Tools (`xcode-select --install`)

### Windows
```powershell
git clone https://github.com/Clifford-Swartz/jac-rs.git
cd jac-rs
cargo build --release
.\target\release\jac-rs.exe
```

### macOS
```bash
git clone https://github.com/Clifford-Swartz/jac-rs.git
cd jac-rs
bash scripts/build_macos_app.sh
```
