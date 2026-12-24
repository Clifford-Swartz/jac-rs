use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WindowBounds {
    #[serde(default = "default_win_w")]
    pub width: f32,
    #[serde(default = "default_win_h")]
    pub height: f32,
}
fn default_win_w() -> f32 { 1600.0 }
fn default_win_h() -> f32 { 980.0 }

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct McpServerConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<HashMap<String, String>>,
    #[serde(default)]
    pub disabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SleepConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_sleep_capture")]
    pub capture_verified_traces: bool,
    #[serde(default = "default_sleep_auto_project")]
    pub auto_project_routing: bool,
    #[serde(default = "default_sleep_backend")]
    pub backend: String,
    #[serde(default = "default_sleep_schedule")]
    pub schedule_time: String,
    #[serde(default)]
    pub nightly_timer_enabled: bool,
    #[serde(default)]
    pub active_skill_lora: String,
    #[serde(default = "default_sleep_skill_scale")]
    pub skill_lora_scale: f32,
    #[serde(default)]
    pub active_user_lora: String,
    #[serde(default = "default_sleep_user_scale")]
    pub user_lora_scale: f32,
    #[serde(default)]
    pub catalyst_donor_path: String,
    #[serde(default)]
    pub hf_base_model: String,
    #[serde(default = "default_sleep_lora_rank")]
    pub default_lora_rank: usize,
    #[serde(default = "default_sleep_hot_vram_mb")]
    pub max_hot_loras_vram_mb: usize,
    #[serde(default)]
    pub lora_mix_overrides: HashMap<String, f32>,
    #[serde(default = "default_sleep_replay_cap")]
    pub replay_buffer_cap: usize,
    #[serde(default = "default_sleep_min_traces")]
    pub min_traces_to_sleep: usize,
}

fn default_sleep_capture() -> bool { true }
fn default_sleep_auto_project() -> bool { true }
fn default_sleep_backend() -> String { "local_gpu".into() }
fn default_sleep_schedule() -> String { "03:00".into() }
fn default_sleep_skill_scale() -> f32 { 1.0 }
fn default_sleep_user_scale() -> f32 { 0.75 }
fn default_sleep_lora_rank() -> usize { 32 }
fn default_sleep_hot_vram_mb() -> usize { 1700 }
fn default_sleep_replay_cap() -> usize { 512 }
fn default_sleep_min_traces() -> usize { 16 }

impl Default for SleepConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            capture_verified_traces: default_sleep_capture(),
            auto_project_routing: default_sleep_auto_project(),
            backend: default_sleep_backend(),
            schedule_time: default_sleep_schedule(),
            nightly_timer_enabled: false,
            active_skill_lora: String::new(),
            skill_lora_scale: default_sleep_skill_scale(),
            active_user_lora: String::new(),
            user_lora_scale: default_sleep_user_scale(),
            catalyst_donor_path: String::new(),
            hf_base_model: String::new(),
            default_lora_rank: default_sleep_lora_rank(),
            max_hot_loras_vram_mb: default_sleep_hot_vram_mb(),
            lora_mix_overrides: HashMap::new(),
            replay_buffer_cap: default_sleep_replay_cap(),
            min_traces_to_sleep: default_sleep_min_traces(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JacConfig {
    #[serde(default)]
    pub openrouter_api_key: String,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub last_model: String,
    #[serde(default)]
    pub favorite_models: Vec<String>,
    #[serde(default)]
    pub local_model_path: String,
    #[serde(default)]
    pub local_extra_model_dirs: Vec<String>,
    #[serde(default = "default_strata_engine")]
    pub strata_engine_path: String,
    #[serde(default = "default_strata_model")]
    pub strata_model_path: String,
    #[serde(default)]
    pub strata_vision_path: String,
    #[serde(default)]
    pub strata_tokenizer_dir: String,
    #[serde(default = "default_strata_ctx")]
    pub strata_context: usize,
    #[serde(default)]
    pub strata_device: usize,
    #[serde(default = "default_effort")]
    pub strata_reasoning_effort: String,
    #[serde(default = "default_preset")]
    pub strata_behavior_preset: String,
    #[serde(default)]
    pub strata_custom_persona: String,
    #[serde(default = "default_idle_unload")]
    pub strata_idle_unload_sec: u64,
    #[serde(default = "default_max_tool_steps")]
    pub max_tool_steps: usize,
    #[serde(default = "default_true")]
    pub comfy_vram_handoff: bool,
    #[serde(default = "default_comfy_url")]
    pub comfy_url: String,
    #[serde(default = "default_true")]
    pub gpu_auto_tune: bool,
    #[serde(default)]
    pub gpu_tune_exe: String,
    #[serde(default)]
    pub gpu_tune_args: Vec<String>,
    #[serde(default = "default_theme")]
    pub editor_theme: String,
    #[serde(default = "default_code_color_scheme")]
    pub code_color_scheme: String,
    #[serde(default)]
    pub last_cwd: String,
    #[serde(default)]
    pub window_bounds: WindowBounds,
    #[serde(default)]
    pub mcp_servers: HashMap<String, McpServerConfig>,
    #[serde(default)]
    pub mcp_tool_permissions: HashMap<String, String>,
    #[serde(default)]
    pub stock_watchlist: Vec<String>,
    #[serde(default)]
    pub stt_exe: String,
    #[serde(default)]
    pub stt_model: String,
    #[serde(default)]
    pub sim_repo_path: String,
    #[serde(default)]
    pub remote_enabled: bool,
    #[serde(default = "default_remote_relay_url")]
    pub remote_relay_url: String,
    #[serde(default = "default_remote_fallback_url")]
    pub remote_fallback_url: String,
    #[serde(default = "default_remote_machine_name")]
    pub remote_machine_name: String,
    #[serde(default)]
    pub remote_machine_token: String,
    #[serde(default)]
    pub sleep: SleepConfig,
    /// Preserve every other key in ~/.jac/config.json untouched.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[cfg(windows)]
fn default_strata_engine() -> String { "E:/SpeedTest-Inkling/strata-0.2.21/strata-inkling.exe".into() }
#[cfg(not(windows))]
fn default_strata_engine() -> String { String::new() }

#[cfg(windows)]
fn default_strata_model() -> String { "E:/models/inkling-2-mini/Inkling-2-Mini-SQ-15.strata".into() }
#[cfg(not(windows))]
fn default_strata_model() -> String { String::new() }

fn default_strata_ctx() -> usize { 131072 }
fn default_effort() -> String { "auto".into() }
fn default_preset() -> String { "default".into() }
fn default_idle_unload() -> u64 { 300 }
fn default_max_tool_steps() -> usize { 128 }
#[cfg(windows)]
fn default_true() -> bool { true }
#[cfg(not(windows))]
fn default_true() -> bool { false }
fn default_comfy_url() -> String { "http://127.0.0.1:8188".into() }
fn default_theme() -> String { "JAC Obsidian".into() }
fn default_code_color_scheme() -> String { "Tokyo Night".into() }
fn default_remote_relay_url() -> String { "wss://jaccode.org/ws".into() }
fn default_remote_fallback_url() -> String { "wss://jac-remote.cliffordswartz1.workers.dev/ws".into() }
fn default_remote_machine_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                "MacBook".into()
            } else {
                "JAC-Desktop".into()
            }
        })
}

impl Default for JacConfig {
    fn default() -> Self {
        Self {
            openrouter_api_key: String::new(),
            default_model: String::new(),
            last_model: String::new(),
            favorite_models: Vec::new(),
            local_model_path: String::new(),
            local_extra_model_dirs: Vec::new(),
            strata_engine_path: default_strata_engine(),
            strata_model_path: default_strata_model(),
            strata_vision_path: String::new(),
            strata_tokenizer_dir: String::new(),
            strata_context: default_strata_ctx(),
            strata_device: 0,
            strata_reasoning_effort: default_effort(),
            strata_behavior_preset: default_preset(),
            strata_custom_persona: String::new(),
            strata_idle_unload_sec: default_idle_unload(),
            max_tool_steps: default_max_tool_steps(),
            comfy_vram_handoff: default_true(),
            comfy_url: default_comfy_url(),
            gpu_auto_tune: default_true(),
            gpu_tune_exe: String::new(),
            gpu_tune_args: Vec::new(),
            editor_theme: default_theme(),
            code_color_scheme: default_code_color_scheme(),
            last_cwd: String::new(),
            window_bounds: WindowBounds::default(),
            mcp_servers: HashMap::new(),
            mcp_tool_permissions: HashMap::new(),
            stock_watchlist: vec!["NVDA".into(), "AMD".into(), "MSFT".into(), "AAPL".into(), "SPY".into()],
            stt_exe: String::new(),
            stt_model: String::new(),
            sim_repo_path: String::new(),
            remote_enabled: false,
            remote_relay_url: default_remote_relay_url(),
            remote_fallback_url: default_remote_fallback_url(),
            remote_machine_name: default_remote_machine_name(),
            remote_machine_token: String::new(),
            sleep: SleepConfig::default(),
            extra: Map::new(),
        }
    }
}

pub fn jac_home_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".jac")
}

pub fn config_path() -> PathBuf {
    jac_home_dir().join("config.json")
}

use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn atomic_write_bytes(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let pid = std::process::id();
    let ts = chrono::Utc::now().timestamp_millis();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let tmp = path.with_file_name(format!("{fname}.{pid}.{ts}.{seq}.tmp"));
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    let mut last_err = None;
    for attempt in 0..5 {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt < 4 {
                    std::thread::sleep(std::time::Duration::from_millis(20 * (attempt + 1) as u64));
                }
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    Err(last_err
        .map(anyhow::Error::from)
        .unwrap_or_else(|| anyhow::anyhow!("Failed to atomically replace {}", path.display())))
}

fn model_id_usable(id: &str) -> bool {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some(local_path) = trimmed.strip_prefix("local:") {
        return Path::new(local_path).is_file();
    }
    true
}

impl JacConfig {
    pub(crate) fn load_from_path(p: &Path) -> Self {
        if let Ok(raw) = std::fs::read_to_string(p) {
            let clean = raw.trim_start_matches('\u{feff}');
            match serde_json::from_str::<JacConfig>(clean) {
                Ok(mut cfg) => {
                    if cfg.stock_watchlist.is_empty() {
                        cfg.stock_watchlist = vec!["NVDA".into(), "AMD".into(), "MSFT".into(), "AAPL".into(), "SPY".into()];
                    }
                    if cfg.max_tool_steps == 0 {
                        cfg.max_tool_steps = default_max_tool_steps();
                    }
                    return cfg;
                }
                Err(_) => {
                    // Preserve corrupt config (including API keys) instead of silently losing it.
                    let ts = chrono::Utc::now().timestamp_millis();
                    let fname = p
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("config.json");
                    let bak = p.with_file_name(format!("{fname}.corrupt.{ts}.bak"));
                    let _ = std::fs::write(&bak, raw.as_bytes());
                }
            }
        }
        Self::default()
    }

    pub(crate) fn save_to_path(&self, p: &Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self)?;
        atomic_write_bytes(p, text.as_bytes())
    }

    pub fn load() -> Self {
        Self::load_from_path(&config_path())
    }

    pub fn save(&self) -> Result<()> {
        self.save_to_path(&config_path())
    }

    pub fn active_model_id(&self) -> String {
        if model_id_usable(&self.last_model) {
            return self.last_model.clone();
        }
        if model_id_usable(&self.default_model) {
            return self.default_model.clone();
        }
        #[cfg(target_os = "linux")]
        {
            for candidate in [
                "/vault/models/muse-glimmer-1.5/strata-muse-glimmer-1.5-30b-plato-v2-heretic-hip.json",
                "/mnt/e/hot_models/muse-glimmer-1.5/strata-muse-glimmer-1.5-30b-plato-v2-heretic-hip.json",
                "/vault/models/muse-glimmer-1.5/strata-muse-glimmer-1.5-30b-plato-v2-hip.json",
            ] {
                let p = Path::new(candidate);
                if p.is_file() {
                    return format!("local:{}", p.display());
                }
            }
        }
        let pack = PathBuf::from(&self.strata_model_path);
        if pack.is_file() {
            return format!("local:{}", pack.display());
        }
        let gguf = PathBuf::from(&self.local_model_path);
        if gguf.is_file() {
            return format!("local:{}", gguf.display());
        }
        if let Some(fav) = self.favorite_models.iter().find(|m| model_id_usable(m)) {
            return fav.clone();
        }
        "or:z-ai/glm-5.2".into()
    }

    pub fn is_strata_model(&self, model_id: &str) -> bool {
        let lower = model_id.to_lowercase();
        lower.starts_with("local:") && lower.ends_with(".strata")
    }

    pub fn is_strata_http_model(&self, model_id: &str) -> bool {
        let lower = model_id.to_lowercase();
        lower.starts_with("local:") && (lower.ends_with(".json") || lower.ends_with(".gguf"))
    }

    pub fn is_gguf_model(&self, model_id: &str) -> bool {
        let lower = model_id.to_lowercase();
        lower.starts_with("local:") && lower.ends_with(".gguf")
    }

    pub fn resolve_strata_files(&self) -> Option<(PathBuf, PathBuf, PathBuf, Option<PathBuf>)> {
        let engine = PathBuf::from(&self.strata_engine_path);
        let pack = PathBuf::from(&self.strata_model_path);
        let tok_dir = if !self.strata_tokenizer_dir.trim().is_empty() {
            PathBuf::from(&self.strata_tokenizer_dir)
        } else {
            engine.parent()?.join("hf-tokenizer")
        };
        if !engine.is_file() || !pack.is_file() || !tok_dir.join("tokenizer.json").is_file() {
            return None;
        }
        let vision = if !self.strata_vision_path.trim().is_empty() && Path::new(&self.strata_vision_path).is_file() {
            Some(PathBuf::from(&self.strata_vision_path))
        } else {
            let cand = pack.parent()?.join("Inkling-2-Mini-Vision.strata");
            if cand.is_file() { Some(cand) } else { None }
        };
        Some((engine, pack, tok_dir, vision))
    }
}

pub const BEHAVIOR_PRESETS: &[(&str, &str, &str)] = &[
    ("default", "Default Balanced", ""),
    (
        "rtl_hw",
        "RTL / Renode 1.15 Hardware",
        "You are an embedded hardware/RTL & Renode 1.15 C# peripheral engineer. Be exact on bitfields, reset values, W1C/RO/RW semantics, and use exact Renode 1.15 APIs (`BasicDoubleWordPeripheral`, `DoubleWordRegisterCollection`, `DefineRegister`, `WithFlag`, `WithValueField`, `FieldMode.Read | FieldMode.WriteOneToClear`, `LimitTimer`, `GPIO`).",
    ),
    (
        "terse_coder",
        "Terse Systems Coder",
        "Be ultra-concise, direct, and technical. Lead with code or exact fixes. Skip preamble and filler.",
    ),
    (
        "skeptic",
        "Adversarial Reviewer",
        "Challenge assumptions, look for edge cases, race conditions, UB, and subtle bugs first.",
    ),
    (
        "architect",
        "Systems Architect",
        "Think in invariants, interfaces, latency/memory budgets, and clean module boundaries before writing code.",
    ),
    ("custom", "Custom Persona", ""),
];

pub fn system_prompt_for(cfg: &JacConfig, cwd: &str) -> String {
    let os_name = if cfg!(target_os = "macos") {
        "macOS (Apple Silicon)"
    } else if cfg!(windows) {
        "Windows"
    } else if std::path::Path::new("/dev/kfd").exists() || std::path::Path::new("/opt/rocm").is_dir() {
        "Linux (ROCm GPU)"
    } else {
        "Linux"
    };
    let detach_hint = if cfg!(windows) {
        "`jac__desktop_act` `launch_app` or PowerShell `Start-Process`"
    } else {
        "`jac__desktop_act` `launch_app` or `nohup cmd </dev/null >/tmp/app.log 2>&1 &`"
    };
    let cloud_line = dirs::home_dir()
        .map(|h| h.join("jac").join("jac-cloud"))
        .filter(|p| p.is_dir())
        .map(|p| {
            format!(
                "- Self-editable Web / Cloudflare version (`jaccode.org`): `{}` (Cloudflare Worker + SQLite Durable Object PWA in `src/index.mjs`, `src/ui.mjs`, `src/auth.mjs`; verify edits with `npm test`, deploy live to `https://jaccode.org` with `wrangler deploy`, stream logs with `wrangler tail`, and preview in JAC's split `browser` panel).\n",
                p.display()
            )
        })
        .unwrap_or_default();
    let linux_env_line = if cfg!(target_os = "linux") {
        "- Linux Python environment: system Python enforces PEP 668 (`pip install` / `pip install --user` is blocked); use Python stdlib, `uv`, `python3 -m venv`, or existing venvs under `~/venvs/`.\n"
    } else {
        ""
    };
    let mut s = format!(
        "You are JAC, a native Rust AI engineering workbench running directly on the user's {os_name} desktop.\n\
         - Active working directory: {cwd}\n\
         {cloud_line}\
         {linux_env_line}\
         - Tools available: file read/write/edit/list/grep (`jac__read_file`, `jac__write_file`, `jac__edit_file`, `jac__list_dir`, `jac__grep`), web search & URL reader (`jac__web_search`, `jac__fetch_url`), shell execution (`jac__run_shell`), native desktop computer-use (`jac__desktop_observe`, `jac__desktop_act`, `jac__desktop_crop`), `jac__screenshot`, `jac__ui_open_panel`, BM25 chat memory (`jac__recall`), Microchip silicon/PCB/Renode tools, and connected MCP tools.\n\
         - Code & execution discipline: NEVER use `sed -i` for editing source files — always use `jac__edit_file` (for targeted changes) or `jac__write_file` (which automatically opens/updates the file in JAC's split Code Editor beside Chat). Always pass `path` FIRST (a file path, never a directory) before `content`/`new_text`, and keep single `jac__write_file` payloads modular (for very large files, write a clean initial file and extend via `jac__edit_file` or modular scripts). When asked to write a script, demo, or simulation, double-check edge cases (e.g. mutable lists vs tuples, rotating-wall tangential velocity in physics demos), launch or verify it directly instead of passively asking 'Want me to launch it?' unless running it is destructive, and when launching a GUI window detach stdio cleanly ({detach_hint}) so the shell returns immediately.\n\
         - Computer-use discipline: prefer `jac__run_shell` / file tools / CLI when faster and cleaner than clicking GUI apps. To verify or interact with native GUI windows, call `jac__desktop_observe` for the live accessibility tree + window list + Set-of-Mark `[1][2][3]` screenshot, then act via `jac__desktop_act` (or `jac__desktop_crop` to zoom into dense UI).\n\
         - Be direct, accurate, and verify claims against files or tool output."
    );
    let preset = cfg.strata_behavior_preset.as_str();
    if preset == "custom" {
        if !cfg.strata_custom_persona.trim().is_empty() {
            s.push_str("\n\n");
            s.push_str(cfg.strata_custom_persona.trim());
        }
    } else if let Some((_, _, text)) = BEHAVIOR_PRESETS.iter().find(|(id, _, _)| *id == preset) {
        if !text.is_empty() {
            s.push_str("\n\n");
            s.push_str(text);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_save_and_corrupt_backup_preserve_api_key() {
        let dir = std::env::temp_dir().join(format!("jac_cfg_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_p = dir.join("config.json");

        // 1. Atomic save round-trip and no lingering temp files
        let mut cfg = JacConfig::default();
        cfg.openrouter_api_key = "sk-or-test-12345".into();
        cfg.strata_idle_unload_sec = 0;
        cfg.save_to_path(&cfg_p).unwrap();

        let loaded = JacConfig::load_from_path(&cfg_p);
        assert_eq!(loaded.openrouter_api_key, "sk-or-test-12345");
        assert_eq!(loaded.strata_idle_unload_sec, 0);
        let leftover_tmps: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftover_tmps.is_empty());

        // 2. Corrupt JSON triggers .corrupt.<ts>.bak backup instead of silently losing API key
        let corrupt_raw = "{ \"openrouterApiKey\": \"sk-or-precious\", BROKEN ";
        std::fs::write(&cfg_p, corrupt_raw).unwrap();
        let fallback = JacConfig::load_from_path(&cfg_p);
        assert!(fallback.openrouter_api_key.is_empty());

        let backups: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.starts_with("config.json.corrupt.") && n.ends_with(".bak")
            })
            .collect();
        assert_eq!(backups.len(), 1, "expected exactly one corrupt backup file");
        let bak_txt = std::fs::read_to_string(backups[0].path()).unwrap();
        assert!(bak_txt.contains("sk-or-precious"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_model_skips_missing_local_paths_and_avoids_claude_default() {
        let mut cfg = JacConfig::default();
        cfg.last_model = "local:E:\\missing\\stale-windows-model.gguf".into();
        cfg.default_model = "local:/nonexistent/path/model.json".into();
        cfg.strata_model_path = "E:/missing/Inkling.strata".into();
        cfg.local_model_path = "E:/missing/Qwen.gguf".into();
        cfg.favorite_models.clear();

        let resolved = cfg.active_model_id();
        assert!(!resolved.contains("missing"));
        assert!(!resolved.contains("nonexistent"));
        assert!(!resolved.contains("claude"));
    }
}
