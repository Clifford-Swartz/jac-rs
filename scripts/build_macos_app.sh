#!/usr/bin/env bash
# Build native Apple Silicon JAC.app bundle optimized for macOS (Metal + Unified Memory).
# Run on an Apple Silicon Mac (M1/M2/M3/M4):
#   bash scripts/build_macos_app.sh
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

echo "=== [1/4] Checking macOS toolchain ==="
uname -m
if ! command -v cargo >/dev/null 2>&1; then
  echo "ERROR: Rust/cargo not found. Install via: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
  exit 1
fi

if ! command -v llama-server >/dev/null 2>&1; then
  echo "NOTE: llama-server not found (optional for local Metal GGUF inference)."
  echo "      Install Apple Silicon Metal engine via: brew install llama.cpp"
fi

echo "=== [2/4] Compiling jac-rs (release) ==="
if [ -n "${JAC_RUSTFLAGS:-}" ]; then
  RUSTFLAGS="$JAC_RUSTFLAGS" cargo build --release --bin jac-rs
elif [ "$(uname -m)" = "arm64" ]; then
  RUSTFLAGS="-C target-cpu=apple-m1" cargo build --release --bin jac-rs
else
  cargo build --release --bin jac-rs
fi

APP_DIR="$ROOT/dist/JAC.app"
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"

cp "$ROOT/target/release/jac-rs" "$APP_DIR/Contents/MacOS/jac-rs"
chmod +x "$APP_DIR/Contents/MacOS/jac-rs"

if [ -f "$ROOT/assets/icon.ico" ]; then
  cp "$ROOT/assets/icon.ico" "$APP_DIR/Contents/Resources/icon.ico"
fi

echo "=== [3/4] Writing Retina + Privacy Info.plist ==="
cat > "$APP_DIR/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key>
  <string>JAC</string>
  <key>CFBundleDisplayName</key>
  <string>JAC</string>
  <key>CFBundleIdentifier</key>
  <string>com.smoothovalrock.jac</string>
  <key>CFBundleVersion</key>
  <string>0.4.0</string>
  <key>CFBundleShortVersionString</key>
  <string>0.4.0</string>
  <key>CFBundleExecutable</key>
  <string>jac-rs</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key>
  <true/>
  <key>NSScreenCaptureUsageDescription</key>
  <string>JAC captures screenshots to inspect UI state and assist with desktop computer-use tasks.</string>
  <key>NSAccessibilityUsageDescription</key>
  <string>JAC reads the macOS Accessibility tree and sends mouse/keyboard events when you ask it to automate desktop apps.</string>
</dict>
</plist>
PLIST

if command -v codesign >/dev/null 2>&1; then
  echo "=== Ad-hoc signing JAC.app ==="
  codesign --force --deep --sign - "$APP_DIR"
fi

echo "=== [4/4] Creating ~/.jac/models drop folder ==="
mkdir -p "$HOME/.jac/models"

echo ""
echo "DONE: Built $APP_DIR"
echo "  - Drop any .gguf (+ sibling mmproj-BF16.gguf for Qwen4 Vision) into ~/.jac/models or ~/Models"
echo "  - Or run LM Studio (:1234), Ollama (:11434), or mlx_lm.server (:8080) — JAC auto-detects all of them!"
echo "  - Drag dist/JAC.app to /Applications, then grant Screen Recording + Accessibility when prompted."
