# JAC (`jac-rs`)

<p align="center">
  <strong>Native Rust Desktop AI & Hardware Engineering Workbench</strong><br/>
  <code>egui</code> · <code>eframe</code> · <code>wgpu</code> · Local W4A8 + DFlash-2 + ViT-G/14 LLMs · 80ms Full-Duplex Voice · KiCad 3D PCB EDA · Renode Silicon Twins · Cross-Platform Computer-Use · <a href="https://jaccode.org">jaccode.org</a> Remote Pairing
</p>

<p align="center">
  <a href="https://github.com/Clifford-Swartz/jac-rs/releases/latest"><img src="https://img.shields.io/github/v/release/Clifford-Swartz/jac-rs?style=flat-square&label=Latest%20Release&color=3b82f6" alt="Latest Release"/></a>
  <img src="https://img.shields.io/badge/Rust-2021%20Edition-f97316?style=flat-square&logo=rust" alt="Rust"/>
  <img src="https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Linux-10b981?style=flat-square" alt="Platforms"/>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/License-MITNC--1.0-8b5cf6?style=flat-square" alt="MITNC-1.0 License"/></a>
</p>

![JAC Native Parallel Search & Local Muse Glimmer 1.5 W4A8 + DFlash-2 Inference](docs/screenshots/01_agent_search_glimmer15.png)

---

## Overview

**JAC (`jac-rs`)** is a single-binary, GPU-accelerated (`wgpu`) native Rust engineering workbench built for low-latency local & cloud AI workflows, bare-metal MCU/silicon inspection, schematic & multi-layer 3D PCB layout, Renode + SPICE digital-twin simulation, 3D parametric CAD, full-duplex voice, and desktop GUI automation across **Windows**, **macOS (Apple Silicon)**, and **Linux (Wayland & X11)**.

Unlike Electron wrappers, `jac-rs` compiles down to a ~36 MB native executable with instant startup, active-leaf dynamic toolkit mounting (keeping idle prompt overhead under ~6K tokens even with 18 panels available), and zero external Python daemons required for core chat, code editing, PDF viewing, web search, or codebase grep.

---

## Pre-Built Downloads (No Rust Required)

Grab the latest pre-built desktop release from **[GitHub Releases](https://github.com/Clifford-Swartz/jac-rs/releases/latest)**:

| Platform | Asset | First-Run Note |
| :--- | :--- | :--- |
| **Windows (x64)** | **`JAC-Windows-x64.exe`** / **`JAC-Windows-x64.zip`** | Standalone single-file binary. If SmartScreen prompts: **More info → Run anyway**. |
| **macOS (Apple Silicon M1–M4)** | **`JAC-macOS-AppleSilicon.zip`** | Unzip, drag **`JAC.app`** to `/Applications`, then run `xattr -cr /Applications/JAC.app` once. |
| **Linux (x86_64 — Wayland/X11)** | **`JAC-Linux-x86_64.tar.gz`** | `tar xzf JAC-Linux-x86_64.tar.gz && ./JAC-Linux-x86_64/jac-rs` (links only `glibc` + `libasound2`). |

---

## Highlights & Visual Tour

### 1. High-Throughput Local Inference (`Strata` · `W4A8` · `DFlash-2` · `ViT-G/14` · `GGUF` · `Ollama`)
- **4-Gear Reasoning Effort Router (`Off` / `Low` / `Med` / `High` / `Auto`):** Automatically classifies Turn-1 prompt complexity so quick questions hit sub-second reflex latency while architecture, formal verification, and multi-file builds engage deep reasoning.
- **Bare-Metal ROCm / Vulkan / Metal Acceleration:** First-class support for [`Muse-Glimmer-1.5-30B-Plato-v2`](https://huggingface.co/smoothovalrock/Muse-Glimmer-1.5-30B-Plato-v2-GGUF) (`W4A8 NT+U8` + `Plato-v3 DFlash-2` 16-token block speculative decoding + `ViT-G/14` vision at **127–400 tok/s** on a single 24 GB Radeon RX 7900 XTX) and [`Qwen4-35B-A3B`](https://github.com/Clifford-Swartz/qwen4-radeon-500-tok-sec) (**500+ tok/s**), plus any local `.gguf`, `Ollama` (`:11434`), or OpenRouter frontier model.
- **Automatic ComfyUI & Voice VRAM Handoff:** Cleanly unloads idle LLM weights before diffusion renders or full-duplex voice sessions and hot-reloads from NVMe on demand.

![JAC Local Models Catalog](docs/screenshots/04_local_models_strata.png)

### 2. KiCad 10 3D STEP PCB Layout & Compiled Rust PathFinder Router (`jac-router`)
- **End-to-End Schematic & Multi-Layer PCB EDA:** Interactive 2-layer and 4-layer copper editor, **compiled Rust N-layer PathFinder & 90 Ω differential-pair router** (`crates/jac-router`), 45° octilinear traces, push-and-shove component moves, copper pours & split DGND/AGND planes, LCSC part lookup, and JLCPCB/OSH Park fab rule profiles.
- **Real KiCad 10 3D STEP Viewer & DRC/ERC Loop:** Live 3D STEP component meshes, orbit/pan/enclosure clearance checks, KiCad 9/10 `kicad-cli` ERC/DRC verification, and 1-click starter MCU drop (`jac__drop_mcu_to_pcb`) with decoupling caps, reset pull-up, SWD/UPDI/ICSP debug header, and USB-C power.

![JAC Interactive 3D STEP PCB Viewer](docs/screenshots/02_pcb_3d_step.png)

### 3. Silicon Inspection, Native PDF Datasheet Viewer & 90-Board Renode Digital Twin
- **Zero-Hallucination Silicon XML Engine (`dfp.rs` / `microchip.rs`):** Reads installed `.atdf` / `.PIC` silicon packs directly across ~3,790 MCUs & MPUs for exact memory maps, peripheral instance counts, base addresses, hex register/bitfield masks, pinmux tables, and CR2032/AA/LiPo duty-cycle battery life budgets (`jac__inspect_silicon`, `jac__power_budget`, `jac__compare_microchip_power`).
- **Built-In Datasheet PDF Viewer:** Auto-resolves or downloads official datasheets (1,200+ pages), indexes full text in milliseconds (`jac__search_datasheet`), and opens split-view beside Chat jumped directly to the matching electrical characteristics or register page.
- **Live Renode + `ngspice` Co-Simulation ([Peripheral Pretender](https://github.com/Clifford-Swartz/peripheral-pretender)):** 90 simulated dev boards + 38 mikroBUS Click boards + on-demand Any-Chip synthesizer (`jac__simulate_any_chip`), live UART VCOM console, logic analyzer trace view, fault injection, and in-app `arm-none-eabi-gcc` compile & hot-flash.

![JAC Native PDF Datasheet Search & Power Budget](docs/screenshots/03_datasheet_silicon.png)

### 4. Native Zero-Daemon Search, BM25 Memory, Voice & Cross-Platform Computer-Use
- **Zero-Dependency Native Rust Search (`search.rs` & `storage.rs`):**
  - `jac__web_search` — Tiered pure-Rust `reqwest` web search (Brave API if configured → local `:8889` proxy if running → anonymous Startpage `200 OK` parser → concurrent GitHub / Hacker News / Wikipedia API fallback).
  - `jac__fetch_url` — Streaming 2 MiB HTML-to-Markdown / JSON reader with script/nav/footer stripping and entity decoding.
  - `jac__grep` & **BFS `Ctrl+P` Quick Open** — Fast regex/literal workspace search respecting `.gitignore`/build exclusions, plus breadth-first Quick Open fuzzy file jump.
  - `jac__recall` — Tokenized **Okapi BM25** search across 200 past conversations (user, assistant, and tool outputs) with match-centered snippets.
- **80ms Full-Duplex Voice ([`plato-duplex`](https://github.com/Clifford-Swartz/plato-duplex)):** Live barge-in voice pill wired directly to JAC's full local & MCP toolset.
- **Native Desktop Computer-Use (`desktop.rs` / `win_native.rs`):** Live accessibility tree extraction (AT-SPI on Linux, AX on macOS, UIAutomation on Windows) + numbered `[1][2][3]` Set-of-Mark vision screenshots (`jac__desktop_observe`, `jac__desktop_act`, `jac__desktop_crop`).
- **Environment Readiness Matrix (`Setup` Panel):** Instant check and 1-click guided setup for local GPU runtimes, vision projectors, KiCad CLI, CAD servers, and voice models.

![JAC Hardware & Runtime Setup Matrix](docs/screenshots/05_setup_readiness.png)

---

## Workspace Architecture

```text
jac-rs/
├── crates/
│   ├── jac-core/     # Agent loop, Strata/GGUF/OpenRouter engines, native search, BM25 storage,
│   │                 # MCP stdio/HTTP client, DFP silicon XML parser, PDF text engine, computer-use,
│   │                 # Plato full-duplex voice bridge, and jaccode.org outbound WebSocket relay
│   ├── jac-router/   # Compiled Rust N-layer PathFinder & differential-pair PCB autorouter
│   ├── jac-ui/       # Custom wgpu/egui dark theme, CJK font fallback, streaming Markdown + KaTeX-style
│   │                 # math chat renderer, Syntect VS Code-themed code editor, and native PDF viewer
│   ├── jac-panels/   # 18 dockable engineering panels (Chat, Browser, PCB 2D/3D, Schematic, Simulator,
│   │                 # CAD, Local Models, MCP, Audio Capture, Music, Neuro Steering, Zeldovich,
│   │                 # Vesuvius, Stocks, Workflow, Projects, Setup, Settings)
│   └── jac-app/      # Dockable eframe desktop shell, BFS Ctrl+P Quick Open, headless relay mode,
│                     # and localhost :5055 JSON control server
└── scripts/
    └── build_macos_app.sh
```

---

## Configuration & Remote Pairing (`jaccode.org`)

All runtime state lives locally in `~/.jac/` (never committed to git) with atomic write-and-rename corruption recovery:
- **`~/.jac/config.json`** — Model keys, local model directories, editor color scheme (Tokyo Night, Catppuccin Mocha, One Dark Pro, Dracula, Nord, Monokai Pro, GitHub Dark/Light), MCP server definitions, and tool permissions.
- **Zero-Port-Forward Remote Pairing:** Open **Settings → Remote Access** and click **Pair with `jaccode.org`** (or run `jac-rs --headless-relay` on a headless workstation) to control your desktop agent, models, and workspace from phone or browser over an outbound encrypted `wss://` tunnel.

---

## Build from Source

### Prerequisites
- **Rust toolchain** (`rustup` / `cargo` 1.85+): https://rustup.rs/
- **Windows:** Visual Studio Build Tools (*Desktop development with C++*)
- **macOS:** Xcode Command Line Tools (`xcode-select --install`)
- **Linux (Debian / Ubuntu / Pop!_OS):**
  ```bash
  sudo apt-get install -y pkg-config libasound2-dev libwayland-dev libxkbcommon-dev
  ```

### Compile & Run
```bash
git clone https://github.com/Clifford-Swartz/jac-rs.git
cd jac-rs
cargo test
cargo build --release --bin jac-rs
./target/release/jac-rs
```

On **macOS**, build a signed `.app` bundle with:
```bash
bash scripts/build_macos_app.sh
open dist/JAC.app
```

---

## Related Projects
- **[`platos-key`](https://github.com/Clifford-Swartz/platos-key)** — Distillation & bare-metal RDNA3 (`gfx1100`) `W4A8` + `DFlash-2` kernels powering local `Muse-Glimmer-1.5-30B-Plato-v2` inference inside JAC.
- **[`qwen4-radeon-500-tok-sec`](https://github.com/Clifford-Swartz/qwen4-radeon-500-tok-sec)** — 500+ tok/s `Qwen4-35B-A3B` ROCm 7.14 HIP engine integrated with JAC Strata.
- **[`plato-duplex`](https://github.com/Clifford-Swartz/plato-duplex)** — 80ms full-duplex local voice runtime integrated with JAC's Voice pill.
- **[`peripheral-pretender`](https://github.com/Clifford-Swartz/peripheral-pretender)** — Silicon-verified Renode + `ngspice` MCU & Click board digital-twin simulator powering JAC's Simulator panel.

---

## License

Released under the **[MIT + NO CLAUDE License (`MITNC-1.0`)](./LICENSE)** — Copyright (c) 2026 Clifford Swartz.
