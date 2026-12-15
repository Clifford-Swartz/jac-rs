use crate::types::{PanelId, ToolDecl, VoiceStatus};
use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

pub struct VoiceRuntime {
    child: Mutex<Option<Child>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    pub cwd: String,
    pub open_panels: Vec<PanelId>,
}

impl VoiceRuntime {
    /// Locate the local `plato-duplex` Python venv and `jac_voice_bridge.py` script
    /// across Windows (`~/.jac/voice/venv/Scripts/python.exe`) and Linux/macOS (`bin/python`).
    pub fn resolve_paths() -> Result<(PathBuf, PathBuf)> {
        let home = dirs::home_dir().ok_or_else(|| anyhow!("Could not resolve home directory"))?;

        let py_candidates: Vec<PathBuf> = {
            let mut v = Vec::new();
            if let Ok(env_py) = std::env::var("JAC_VOICE_PYTHON") {
                if !env_py.trim().is_empty() {
                    v.push(PathBuf::from(env_py.trim()));
                }
            }
            v.push(home.join(".jac/voice/venv/Scripts/python.exe"));
            v.push(home.join(".jac/voice/venv/bin/python"));
            v.push(home.join("venvs/plato-duplex/Scripts/python.exe"));
            v.push(home.join("venvs/plato-duplex/bin/python"));
            v
        };

        let bridge_candidates: Vec<PathBuf> = {
            let mut v = Vec::new();
            if let Ok(env_br) = std::env::var("JAC_VOICE_BRIDGE") {
                if !env_br.trim().is_empty() {
                    v.push(PathBuf::from(env_br.trim()));
                }
            }
            v.push(home.join(".jac/voice/plato-duplex/scripts/jac_voice_bridge.py"));
            v.push(home.join("Projects/plato-duplex/scripts/jac_voice_bridge.py"));
            v
        };

        let py = py_candidates.into_iter().find(|p| p.is_file()).ok_or_else(|| {
            if cfg!(windows) {
                anyhow!(
                    "Plato full-duplex voice runtime not installed yet. Run in PowerShell: irm https://raw.githubusercontent.com/Clifford-Swartz/plato-duplex/main/install_windows.ps1 | iex"
                )
            } else {
                anyhow!(
                    "Plato voice venv missing (checked ~/.jac/voice/venv and ~/venvs/plato-duplex). See https://github.com/Clifford-Swartz/plato-duplex"
                )
            }
        })?;

        let bridge = bridge_candidates.into_iter().find(|p| p.is_file()).ok_or_else(|| {
            anyhow!(
                "Plato voice bridge missing (checked ~/.jac/voice/plato-duplex/scripts/jac_voice_bridge.py). See https://github.com/Clifford-Swartz/plato-duplex"
            )
        })?;

        Ok((py, bridge))
    }

    pub fn spawn(
        cwd: String,
        open_panels: Vec<PanelId>,
        tools: &[ToolDecl],
        recent_history: &[Value],
    ) -> Result<(Self, ChildStdout)> {
        let (py, bridge) = Self::resolve_paths()?;
        let mut cmd = Command::new(&py);
        cmd.arg(&bridge)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("Failed to spawn {}", bridge.display()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("Failed to capture voice bridge stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("Failed to capture voice bridge stdout"))?;
        if let Some(stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                let log_path = dirs::home_dir().map(|h| {
                    let d = h.join(".jac").join("voice");
                    let _ = std::fs::create_dir_all(&d);
                    d.join("voice_bridge.log")
                });
                let mut log_file = log_path.and_then(|p| std::fs::File::create(p).ok());
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    if let Some(ref mut f) = log_file {
                        let _ = writeln!(f, "{line}");
                        let _ = f.flush();
                    }
                    #[cfg(not(windows))]
                    eprintln!("{line}");
                }
            });
        }

        let panel_labels: Vec<&str> = open_panels.iter().map(|p| p.label()).collect();
        let tools_json: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                })
            })
            .collect();

        let rt = Self {
            child: Mutex::new(Some(child)),
            stdin: Arc::new(Mutex::new(Some(stdin))),
            cwd: cwd.clone(),
            open_panels,
        };

        rt.send_json(&json!({
            "type": "start",
            "cwd": cwd,
            "open_panels": panel_labels,
            "tools": tools_json,
            "history": recent_history.iter().rev().take(6).rev().cloned().collect::<Vec<_>>(),
            "yield_threshold": 0.25,
            "mic_gain": 2.5,
            "greet": true,
        }))?;

        Ok((rt, stdout))
    }

    pub fn send_json(&self, msg: &Value) -> Result<()> {
        let mut guard = self.stdin.lock().map_err(|_| anyhow!("voice stdin lock poisoned"))?;
        let Some(ref mut w) = *guard else {
            return Err(anyhow!("voice bridge stdin already closed"));
        };
        let line = serde_json::to_string(msg)?;
        w.write_all(line.as_bytes())?;
        w.write_all(b"\n")?;
        w.flush()?;
        Ok(())
    }

    pub fn is_alive(&self) -> bool {
        if let Ok(mut g) = self.child.lock() {
            if let Some(ref mut c) = *g {
                return matches!(c.try_wait(), Ok(None));
            }
        }
        false
    }

    pub fn shutdown(&self) {
        let _ = self.send_json(&json!({ "type": "stop" }));
        if let Ok(mut g) = self.stdin.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.child.lock() {
            if let Some(mut c) = g.take() {
                for _ in 0..12 {
                    if let Ok(Some(_)) = c.try_wait() {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

impl Drop for VoiceRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn parse_voice_status(s: &str) -> VoiceStatus {
    match s {
        "loading" => VoiceStatus::Loading,
        "listening" => VoiceStatus::Listening,
        "speaking" => VoiceStatus::Speaking,
        "muted" => VoiceStatus::Muted,
        _ => VoiceStatus::Off,
    }
}

/// Full Gear-2 local JAC toolset exposed to `op == 3` (`qwen4_fast_iq_hip_714` + DFlash2).
/// Includes `jac__use_toolkit` (for dynamic PCB / Sim / MCP toolkit expansion) plus all
/// local Linux shell, file, UI panel, Microchip silicon/datasheet, PCB, Sim, and MCP tools.
pub fn voice_tools_subset(all_core_tools: &[ToolDecl], mcp_tools: &[ToolDecl]) -> Vec<ToolDecl> {
    let mut out: Vec<ToolDecl> = all_core_tools.to_vec();
    out.extend(mcp_tools.iter().cloned());
    out
}

pub fn build_voice_system_prompt(
    cwd: &str,
    _open_panels: &[PanelId],
    recent_history: &[Value],
    tools: &[ToolDecl],
) -> String {
    let host_desc = if cwd.contains("blackmamba") || cwd.contains("Black Mamba") {
        if cfg!(windows) {
            "Cliff's Windows desktop (Black Mamba)"
        } else {
            "Cliff's Linux desktop (Black Mamba)"
        }
    } else if cfg!(windows) {
        "the user's Windows desktop"
    } else if cfg!(target_os = "macos") {
        "the user's macOS desktop"
    } else {
        "the user's Linux desktop"
    };
    let mut prompt = format!(
        "You are Plato, a helpful local voice assistant running on {host_desc} inside JAC. \
         Answer directly and concisely by voice. Workspace: {cwd}."
    );

    // Seed up to 4 recent chat turns (short, so we stay well inside 2048 training slots)
    let mut ctx_lines: Vec<String> = Vec::new();
    for msg in recent_history.iter().rev().take(4).rev() {
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if role != "user" && role != "assistant" {
            continue;
        }
        let text = match msg.get("content") {
            Some(Value::String(s)) => s.trim().to_string(),
            _ => continue,
        };
        if text.is_empty() {
            continue;
        }
        let clipped: String = text.chars().take(140).collect();
        let who = if role == "user" { "User" } else { "Assistant" };
        ctx_lines.push(format!("{who}: {clipped}"));
    }
    if !ctx_lines.is_empty() {
        prompt.push_str("\nRecent chat:\n");
        prompt.push_str(&ctx_lines.join("\n"));
    }

    // Compact Qwen4 native <tools> schema block
    if !tools.is_empty() {
        prompt.push_str("\n\n<tools>\n");
        for t in tools {
            let spec = json!({
                "type": "function",
                "function": {
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                }
            });
            if let Ok(s) = serde_json::to_string(&spec) {
                prompt.push_str(&s);
                prompt.push('\n');
            }
        }
        prompt.push_str(
            "</tools>\nTo call a tool: <tool_call>\n<function=NAME>\n<parameter=KEY>\nVALUE\n</parameter>\n</function>\n</tool_call>",
        );
    }

    prompt
}
