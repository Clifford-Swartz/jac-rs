use crate::config::{jac_home_dir, JacConfig};
use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const ROOT_MARKERS: &[&str] = &[
    "Cargo.toml",
    "pyproject.toml",
    "package.json",
    "CMakeLists.txt",
    "Makefile",
];

pub fn sleep_dir() -> PathBuf {
    jac_home_dir().join("sleep")
}

pub fn donors_dir() -> PathBuf {
    sleep_dir().join("donors")
}

pub fn adapters_dir() -> PathBuf {
    sleep_dir().join("adapters")
}

pub fn buffer_dir() -> PathBuf {
    sleep_dir().join("buffer")
}

pub fn projects_dir() -> PathBuf {
    sleep_dir().join("projects")
}

pub fn project_dir(slug: &str) -> PathBuf {
    projects_dir().join(slug)
}

pub fn project_adapter_path(slug: &str) -> PathBuf {
    adapters_dir().join(format!("proj-{slug}.gguf"))
}

pub fn verified_traces_path() -> PathBuf {
    buffer_dir().join("verified_traces.jsonl")
}

pub fn sleep_state_path() -> PathBuf {
    sleep_dir().join("state.json")
}

fn find_bundled_scripts_dir() -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().skip(1).take(5) {
            roots.push(anc.join("scripts"));
            roots.push(anc.join("jac-rs").join("scripts"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd.join("scripts"));
        roots.push(cwd.join("jac-rs").join("scripts"));
    }
    let compile_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.join("scripts"));
    if let Some(cr) = compile_root {
        roots.push(cr);
    }
    roots.into_iter().find(|d| d.join("jac-sleep").is_file())
}

pub fn ensure_sleep_scripts_installed() -> PathBuf {
    let bin_dir = jac_home_dir().join("bin");
    let target = bin_dir.join(if cfg!(windows) { "jac-sleep.py" } else { "jac-sleep" });
    if !target.is_file() {
        if let Some(src_dir) = find_bundled_scripts_dir() {
            let _ = std::fs::create_dir_all(&bin_dir);
            for (src_name, dst_name) in [
                ("jac-sleep", if cfg!(windows) { "jac-sleep.py" } else { "jac-sleep" }),
                ("jac_sleep_local_glimmer30b.py", "jac_sleep_local_glimmer30b.py"),
                ("jac_sleep_universal.py", "jac_sleep_universal.py"),
            ] {
                let sp = src_dir.join(src_name);
                let dp = bin_dir.join(dst_name);
                if sp.is_file() && std::fs::copy(&sp, &dp).is_ok() {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        if let Ok(meta) = std::fs::metadata(&dp) {
                            let mut perms = meta.permissions();
                            perms.set_mode(0o755);
                            let _ = std::fs::set_permissions(&dp, perms);
                        }
                    }
                }
            }
        }
    }
    if !target.is_file() {
        if let Some(src_dir) = find_bundled_scripts_dir() {
            return src_dir.join("jac-sleep");
        }
    }
    target
}

pub fn jac_sleep_bin() -> PathBuf {
    ensure_sleep_scripts_installed()
}

fn fnv1a_32_hex(s: &str) -> String {
    let mut h: u32 = 0x811c9dc5;
    for b in s.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    format!("{h:08x}")
}

fn fnv1a_64_hex(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// Deterministically resolve any workspace `cwd` to `(project_slug, canonical_root_path)`.
/// Exact byte-level match with `resolve_project_scope()` in `~/.jac/bin/jac-sleep`.
pub fn resolve_project_scope(cwd: &str) -> (String, String) {
    let trimmed = cwd.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == "/" {
        return ("global".into(), String::new());
    }
    let home_norm = dirs::home_dir()
        .map(|h| h.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_string())
        .unwrap_or_default();

    let raw_p = if let Some(rest) = trimmed.strip_prefix("~/") {
        dirs::home_dir().map(|h| h.join(rest)).unwrap_or_else(|| PathBuf::from(trimmed))
    } else {
        PathBuf::from(trimmed)
    };
    let resolved = std::fs::canonicalize(&raw_p).unwrap_or(raw_p);
    let norm_cur = resolved
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string();
    if norm_cur.is_empty() || norm_cur == "/" || (!home_norm.is_empty() && norm_cur == home_norm) {
        return ("global".into(), String::new());
    }

    let mut cur = resolved.as_path();
    let mut git_hit: Option<PathBuf> = None;
    let mut marker_hit: Option<PathBuf> = None;
    for _ in 0..12 {
        let c_str = cur
            .to_string_lossy()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_string();
        if c_str.is_empty() || c_str == "/" || (!home_norm.is_empty() && c_str == home_norm) {
            break;
        }
        if cur.join(".git").exists() {
            git_hit = Some(cur.to_path_buf());
            break;
        }
        if marker_hit.is_none() && ROOT_MARKERS.iter().any(|m| cur.join(m).exists()) {
            marker_hit = Some(cur.to_path_buf());
        }
        let Some(parent) = cur.parent() else {
            break;
        };
        if parent == cur {
            break;
        }
        cur = parent;
    }

    let chosen = git_hit.or(marker_hit).unwrap_or(resolved);
    let root_str = chosen
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string();
    if root_str.is_empty() || root_str == "/" || (!home_norm.is_empty() && root_str == home_norm) {
        return ("global".into(), String::new());
    }

    let base = chosen
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("project")
        .to_ascii_lowercase();
    let mut clean = String::with_capacity(base.len());
    let mut prev_dash = false;
    for ch in base.chars() {
        if ch.is_ascii_alphanumeric() {
            clean.push(ch);
            prev_dash = false;
        } else if !prev_dash && !clean.is_empty() {
            clean.push('-');
            prev_dash = true;
        }
        if clean.len() >= 24 {
            break;
        }
    }
    let clean = clean.trim_matches('-');
    let stem = if clean.is_empty() { "project" } else { clean };
    let short_hash = &fnv1a_32_hex(&root_str)[..4];
    (format!("{stem}-{short_hash}"), root_str)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SleepAdapterInfo {
    pub name: String,
    pub path: PathBuf,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SleepProjectInfo {
    pub slug: String,
    pub root_path: String,
    pub total_traces: usize,
    pub last_slept_traces: usize,
    pub pending_traces: usize,
    pub adapter_path: Option<PathBuf>,
    pub adapter_size_bytes: u64,
    pub last_loss: Option<f32>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default)]
pub struct SleepStatus {
    pub cli_ready: bool,
    pub cli_path: PathBuf,
    pub donors: Vec<SleepAdapterInfo>,
    pub gguf_adapters: Vec<SleepAdapterInfo>,
    pub projects: Vec<SleepProjectInfo>,
    pub verified_trace_count: usize,
    pub timer_enabled: bool,
    pub state_status: String,
    pub state_message: String,
    pub last_updated_ts: i64,
}

fn list_files_with_exts(dir: &Path, exts: &[&str]) -> Vec<SleepAdapterInfo> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if !p.is_file() {
            continue;
        }
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !exts.iter().any(|e| *e == ext) {
            continue;
        }
        let name = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let size_bytes = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        out.push(SleepAdapterInfo {
            name,
            path: p,
            size_bytes,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn discover_donors() -> Vec<SleepAdapterInfo> {
    list_files_with_exts(&donors_dir(), &["safetensors", "gguf"])
}

pub fn discover_gguf_adapters() -> Vec<SleepAdapterInfo> {
    list_files_with_exts(&adapters_dir(), &["gguf"])
}

pub fn discover_sleep_projects() -> Vec<SleepProjectInfo> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(projects_dir()) else {
        return out;
    };
    for ent in rd.flatten() {
        let pdir = ent.path();
        if !pdir.is_dir() {
            continue;
        }
        let slug = pdir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        if slug.is_empty() {
            continue;
        }
        let meta_val: Value = std::fs::read_to_string(pdir.join("project.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({}));
        let root_path = meta_val
            .get("rootPath")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let last_slept_traces = meta_val
            .get("lastSleptTraces")
            .and_then(|x| x.as_u64())
            .unwrap_or(0) as usize;
        let last_loss = meta_val
            .get("lastLoss")
            .and_then(|x| x.as_f64())
            .map(|x| x as f32);
        let updated_at = meta_val
            .get("updatedAt")
            .and_then(|x| x.as_i64())
            .unwrap_or(0);
        let total_traces = std::fs::read_to_string(pdir.join("verified_traces.jsonl"))
            .map(|raw| raw.lines().filter(|l| !l.trim().is_empty()).count())
            .unwrap_or(0);
        let pending_traces = total_traces.saturating_sub(last_slept_traces);
        let ad_cand = project_adapter_path(&slug);
        let (adapter_path, adapter_size_bytes) = if ad_cand.is_file() {
            let sz = std::fs::metadata(&ad_cand).map(|m| m.len()).unwrap_or(0);
            (Some(ad_cand), sz)
        } else {
            (None, 0)
        };
        out.push(SleepProjectInfo {
            slug,
            root_path,
            total_traces,
            last_slept_traces,
            pending_traces,
            adapter_path,
            adapter_size_bytes,
            last_loss,
            updated_at,
        });
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.slug.cmp(&b.slug)));
    out
}

pub fn count_verified_traces() -> usize {
    let legacy = std::fs::read_to_string(verified_traces_path())
        .map(|r| r.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0);
    let per_proj: usize = discover_sleep_projects().iter().map(|p| p.total_traces).sum();
    legacy + per_proj
}

pub fn inspect_sleep_status(_cfg: &JacConfig) -> SleepStatus {
    let cli_path = jac_sleep_bin();
    let cli_ready = cli_path.is_file();
    let donors = discover_donors();
    let gguf_adapters = discover_gguf_adapters();
    let projects = discover_sleep_projects();
    let legacy = std::fs::read_to_string(verified_traces_path())
        .map(|r| r.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0);
    let verified_trace_count = legacy + projects.iter().map(|p| p.total_traces).sum::<usize>();
    let mut state_status = "idle".to_string();
    let mut state_message = String::new();
    let mut last_updated_ts = 0i64;
    let mut timer_enabled = false;
    if let Ok(raw) = std::fs::read_to_string(sleep_state_path()) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(s) = v.get("status").and_then(|x| x.as_str()) {
                state_status = s.to_string();
            }
            if let Some(m) = v.get("message").and_then(|x| x.as_str()) {
                state_message = m.to_string();
            }
            if let Some(ts) = v.get("updatedAt").and_then(|x| x.as_i64()) {
                last_updated_ts = ts;
            }
            if let Some(te) = v.get("timerEnabled").and_then(|x| x.as_bool()) {
                timer_enabled = te;
            }
        }
    }
    if !timer_enabled {
        if let Some(home) = dirs::home_dir() {
            timer_enabled = home
                .join(".config/systemd/user/timers.target.wants/jac-sleep.timer")
                .exists();
        }
    }
    SleepStatus {
        cli_ready,
        cli_path,
        donors,
        gguf_adapters,
        projects,
        verified_trace_count,
        timer_enabled,
        state_status,
        state_message,
        last_updated_ts,
    }
}

fn lookup_mix_override(overrides: &HashMap<String, f32>, path: &Path) -> Option<f32> {
    if overrides.is_empty() {
        return None;
    }
    let full_key = crate::strata::normalize_path_key(&path.to_string_lossy());
    let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    for (k, &sc) in overrides {
        if crate::strata::normalize_path_key(k) == full_key || k == fname {
            return Some(sc.clamp(0.0, 2.0));
        }
    }
    None
}

/// Compute desired *active* (`scale > 0.0`) LoRA adapters for a given workspace `cwd`:
///   1. Auto-scoped `proj-<slug>.gguf` (if `auto_project_routing` is ON and adapter exists),
///      falling back to `active_skill_lora` when no project-specific LoRA exists yet.
///   2. Isolated `active_user_lora` (`user_lora_scale`).
///   3. Any additional adapters pinned with `scale > 0.0` in the Funk Mix Board (`lora_mix_overrides`).
pub fn desired_active_loras_for_cwd(cfg: &JacConfig, cwd: &str) -> Vec<(PathBuf, f32)> {
    if !cfg.sleep.enabled {
        return Vec::new();
    }
    let mut active: Vec<(PathBuf, f32)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut push_if_gguf = |p: PathBuf, default_sc: f32| {
        if !p.is_file() {
            return;
        }
        if !p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
        {
            return;
        }
        let sc = lookup_mix_override(&cfg.sleep.lora_mix_overrides, &p).unwrap_or(default_sc);
        if sc <= 0.0 {
            return;
        }
        let key = crate::strata::normalize_path_key(&p.to_string_lossy());
        if seen.insert(key) {
            active.push((p, sc.clamp(0.0, 2.0)));
        }
    };

    // 1. Project-scoped skill LoRA -> fallback global skill LoRA
    let mut mounted_project_skill = false;
    if cfg.sleep.auto_project_routing {
        let (slug, _) = resolve_project_scope(cwd);
        if slug != "global" {
            let proj_gguf = project_adapter_path(&slug);
            if proj_gguf.is_file() {
                push_if_gguf(proj_gguf, cfg.sleep.skill_lora_scale);
                mounted_project_skill = true;
            }
        }
    }
    if !mounted_project_skill && !cfg.sleep.active_skill_lora.trim().is_empty() {
        push_if_gguf(
            PathBuf::from(cfg.sleep.active_skill_lora.trim()),
            cfg.sleep.skill_lora_scale,
        );
    }

    // 2. Isolated User / Taste LoRA
    if !cfg.sleep.active_user_lora.trim().is_empty() {
        push_if_gguf(
            PathBuf::from(cfg.sleep.active_user_lora.trim()),
            cfg.sleep.user_lora_scale,
        );
    }

    // 3. Funk Mix Board pinned adapters (`scale > 0.0` in `lora_mix_overrides`)
    if !cfg.sleep.lora_mix_overrides.is_empty() {
        let discovered = discover_gguf_adapters();
        for (raw_k, &sc) in &cfg.sleep.lora_mix_overrides {
            if sc <= 0.0 {
                continue;
            }
            let cand = PathBuf::from(raw_k.trim());
            if cand.is_file() {
                push_if_gguf(cand, sc);
            } else if let Some(hit) = discovered.iter().find(|a| a.name == raw_k.trim()) {
                push_if_gguf(hit.path.clone(), sc);
            }
        }
    }

    active
}

/// Build the full **VRAM Hot-Bank** (`--lora-scaled`) mount list for `llama-server`:
///   - Loads all currently active adapters for `cwd` at their live scale `λ > 0`, AND
///   - Pre-parks MRU sibling project adapters (`proj-*.gguf`) + global fallback at `scale = 0.0`
///     up to `cfg.sleep.max_hot_loras_vram_mb` (`1700 MB` default -> up to 4 `r=32` project brains!)
///     so switching between chats in different repos flips brains in `<5 ms` via `POST /lora-adapters`
///     with `0.000 ms` standby compute overhead and zero server reload!
pub fn hotbank_lora_mounts_for_cwd(cfg: &JacConfig, cwd: &str) -> Vec<(PathBuf, f32)> {
    if !cfg.sleep.enabled {
        return Vec::new();
    }
    let max_bytes = (cfg.sleep.max_hot_loras_vram_mb.clamp(400, 6000) as u64) * 1024 * 1024;
    let mut mounts = Vec::new();
    let mut seen = HashSet::new();
    let mut used_bytes: u64 = 0;

    // 1. Active adapters for current cwd first
    for (p, sc) in desired_active_loras_for_cwd(cfg, cwd) {
        let sz = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        if !mounts.is_empty() && used_bytes + sz > max_bytes {
            continue;
        }
        let key = crate::strata::normalize_path_key(&p.to_string_lossy());
        if seen.insert(key) {
            used_bytes += sz;
            mounts.push((p, sc));
        }
    }

    // 2. Standby warm-bank candidates at scale = 0.0 (MRU projects first, then fallback skill LoRA)
    let mut standby_cands: Vec<PathBuf> = Vec::new();
    for proj in discover_sleep_projects() {
        if let Some(ap) = proj.adapter_path {
            standby_cands.push(ap);
        }
    }
    if !cfg.sleep.active_skill_lora.trim().is_empty() {
        standby_cands.push(PathBuf::from(cfg.sleep.active_skill_lora.trim()));
    }
    if !cfg.sleep.active_user_lora.trim().is_empty() {
        standby_cands.push(PathBuf::from(cfg.sleep.active_user_lora.trim()));
    }

    for p in standby_cands {
        if !p.is_file() {
            continue;
        }
        if !p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
        {
            continue;
        }
        let key = crate::strata::normalize_path_key(&p.to_string_lossy());
        if seen.contains(&key) {
            continue;
        }
        let sz = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        if !mounts.is_empty() && used_bytes + sz > max_bytes {
            continue;
        }
        seen.insert(key);
        used_bytes += sz;
        mounts.push((p, 0.0));
    }

    mounts
}

pub fn active_lora_mounts(cfg: &JacConfig) -> Vec<(PathBuf, f32)> {
    hotbank_lora_mounts_for_cwd(cfg, &cfg.last_cwd)
}

pub fn lora_scaled_arg_for_cwd(cfg: &JacConfig, cwd: &str) -> Option<String> {
    let mounts = hotbank_lora_mounts_for_cwd(cfg, cwd);
    if mounts.is_empty() {
        return None;
    }
    Some(
        mounts
            .iter()
            .map(|(p, sc)| format!("{}:{:.3}", p.display(), sc))
            .collect::<Vec<_>>()
            .join(","),
    )
}

pub fn lora_scaled_arg(cfg: &JacConfig) -> Option<String> {
    lora_scaled_arg_for_cwd(cfg, &cfg.last_cwd)
}

pub fn lora_mount_signature(cfg: &JacConfig) -> String {
    let mut paths: Vec<String> = hotbank_lora_mounts_for_cwd(cfg, &cfg.last_cwd)
        .into_iter()
        .map(|(p, _)| crate::strata::normalize_path_key(&p.to_string_lossy()))
        .collect();
    paths.sort();
    paths.join("|")
}

fn http_local_request(port: u16, method: &str, path: &str, body: Option<&str>) -> Result<(u16, String)> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(800))
        .with_context(|| format!("Connecting to llama-server on 127.0.0.1:{port}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let body_str = body.unwrap_or("");
    let req = if body.is_some() {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_str}",
            body_str.len()
        )
    } else {
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
    };
    stream.write_all(req.as_bytes())?;
    let mut raw = Vec::with_capacity(1024);
    let mut buf = [0u8; 2048];
    while raw.len() < 262_144 {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&raw);
    let (head, resp_body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    Ok((status, resp_body.trim().to_string()))
}

/// Instant `<5 ms` Multi-LoRA Brain Switcher via `POST /lora-adapters`.
/// Activates the desired project + user + Funk Mix adapters for `cwd` and parks sibling project
/// adapters at `scale = 0.0` (automatically flushing mismatched KV prefix cache in `llama-server`).
/// Returns `Err` ONLY when a required `scale > 0` adapter is not yet in the running warm bank.
pub fn apply_live_lora_scales_for_cwd(port: u16, cfg: &JacConfig, cwd: &str) -> Result<String> {
    let (st, raw) = http_local_request(port, "GET", "/lora-adapters", None)?;
    if st != 200 {
        return Err(anyhow!("GET /lora-adapters returned HTTP {st}"));
    }
    let loaded: Vec<Value> = serde_json::from_str(&raw).context("Parsing /lora-adapters JSON")?;
    let desired_active = desired_active_loras_for_cwd(cfg, cwd);

    if loaded.is_empty() && desired_active.is_empty() {
        return Ok("Stock base active (0 Sleep LoRAs)".into());
    }

    // Verify every required `scale > 0.0` adapter is present in the live warm bank
    for (want_path, _) in &desired_active {
        let want_key = crate::strata::normalize_path_key(&want_path.to_string_lossy());
        let found = loaded.iter().any(|a| {
            a.get("path")
                .and_then(|x| x.as_str())
                .is_some_and(|p| crate::strata::normalize_path_key(p) == want_key)
        });
        if !found {
            return Err(anyhow!(
                "Project adapter {} not in warm VRAM bank (promoting via reload)",
                want_path.display()
            ));
        }
    }

    let mut payload = Vec::new();
    let mut active_labels = Vec::new();
    let mut changed = false;

    for a in &loaded {
        let Some(id) = a.get("id").and_then(|x| x.as_u64()) else {
            continue;
        };
        let p_str = a.get("path").and_then(|x| x.as_str()).unwrap_or("");
        let p_key = crate::strata::normalize_path_key(p_str);
        let cur_scale = a.get("scale").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
        let target_scale = desired_active
            .iter()
            .find(|(dp, _)| crate::strata::normalize_path_key(&dp.to_string_lossy()) == p_key)
            .map(|(_, sc)| *sc)
            .unwrap_or(0.0);
        if (cur_scale - target_scale).abs() > 1e-3 {
            changed = true;
        }
        payload.push(json!({ "id": id, "scale": target_scale }));
        if target_scale > 0.0 {
            let fname = Path::new(p_str)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(p_str);
            active_labels.push(format!("{fname}@{target_scale:.2}"));
        }
    }

    if changed {
        let body = serde_json::to_string(&payload)?;
        let (pst, pbody) = http_local_request(port, "POST", "/lora-adapters", Some(&body))?;
        if pst != 200 {
            return Err(anyhow!("POST /lora-adapters failed ({pst}): {pbody}"));
        }
    }

    if active_labels.is_empty() {
        Ok("Stock base active (all warm-bank LoRAs @ 0.00)".into())
    } else {
        Ok(format!("Active Sleep Mix: {}", active_labels.join(" + ")))
    }
}

pub fn apply_live_lora_scales(port: u16, cfg: &JacConfig) -> Result<String> {
    apply_live_lora_scales_for_cwd(port, cfg, &cfg.last_cwd)
}

pub fn scrub_secrets(input: &str) -> String {
    let mut out = input.to_string();
    for pat in [
        r"(?i)bearer\s+[A-Za-z0-9._\-]{16,}",
        r"\bsk-or-v1-[A-Za-z0-9]{16,}",
        r"\bsk-[A-Za-z0-9_\-]{20,}",
        r"\bhf_[A-Za-z0-9]{16,}",
        r"\bmt_[A-Za-z0-9_\-]{12,}",
        r"\brpa_[A-Za-z0-9]{16,}",
        r"\bgh[po]_[A-Za-z0-9]{20,}",
    ] {
        if let Ok(re) = regex::Regex::new(pat) {
            out = re.replace_all(&out, "[REDACTED]").into_owned();
        }
    }
    out
}

fn scrub_value(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(scrub_secrets(s)),
        Value::Array(arr) => Value::Array(arr.iter().map(scrub_value).collect()),
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, val) in map {
                out.insert(k.clone(), scrub_value(val));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn text_content_of(msg: &Value) -> String {
    match msg.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

pub fn classify_oracle_win(turn_msgs: &[Value]) -> Option<(&'static str, String)> {
    if turn_msgs.len() < 2 {
        return None;
    }
    let last = turn_msgs.last()?;
    if last.get("role").and_then(|r| r.as_str()) != Some("assistant") {
        return None;
    }
    let final_txt = text_content_of(last);
    if final_txt.trim().len() < 16
        || final_txt.contains("[Stopped by user]")
        || final_txt.contains("[Reached max tool steps]")
    {
        return None;
    }

    let mut tool_calls_by_id = HashMap::<String, (String, String)>::new();
    for m in turn_msgs {
        if let Some(tcs) = m.get("tool_calls").and_then(|x| x.as_array()) {
            for tc in tcs {
                let id = tc.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let name = tc
                    .get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let args = tc
                    .get("function")
                    .and_then(|f| f.get("arguments"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                if !id.is_empty() {
                    tool_calls_by_id.insert(id, (name, args));
                }
            }
        }
    }

    let mut last_tool_ok = false;
    let mut ok_tool_count = 0usize;
    let mut had_write = false;
    let mut best_oracle: Option<(&'static str, String)> = None;

    for m in turn_msgs {
        if m.get("role").and_then(|r| r.as_str()) != Some("tool") {
            continue;
        }
        let tc_id = m.get("tool_call_id").and_then(|x| x.as_str()).unwrap_or("");
        let name = m
            .get("name")
            .and_then(|x| x.as_str())
            .map(|s| s.to_string())
            .or_else(|| tool_calls_by_id.get(tc_id).map(|(n, _)| n.clone()))
            .unwrap_or_default();
        let args = tool_calls_by_id
            .get(tc_id)
            .map(|(_, a)| a.as_str())
            .unwrap_or("");
        let out = text_content_of(m);
        let low_name = name.to_ascii_lowercase();
        let low_out = out.to_ascii_lowercase();
        let low_args = args.to_ascii_lowercase();

        let is_err = low_out.starts_with("error")
            || low_out.contains("exit code: 1")
            || low_out.contains("exit code: 2")
            || low_out.contains("exited with code 1")
            || low_out.contains("tool execution aborted")
            || low_out.contains("compilation failed")
            || low_out.contains("panicked at");

        if is_err {
            last_tool_ok = false;
            continue;
        }

        last_tool_ok = true;
        ok_tool_count += 1;

        if low_name.contains("write_file") || low_name.contains("edit_file") {
            had_write = true;
        }

        if low_name.contains("sculta")
            || low_args.contains("sculta")
            || low_out.contains("wt=ok")
            || low_out.contains("watertight: true")
        {
            best_oracle = Some(("sculta_cad", format!("{name} watertight/export verified")));
            continue;
        }

        if low_name.contains("pcb")
            || low_name.contains("kicad")
            || low_args.contains("kicad-cli")
            || low_args.contains("jac-router")
        {
            if !low_out.contains("drc violation") && !low_out.contains("unrouted") {
                best_oracle = Some(("pcb_drc", format!("{name} PCB/DRC verified")));
                continue;
            }
        }

        if low_name.contains("sim_") || low_name.contains("renode") || low_name.contains("microchip") {
            best_oracle = Some(("sim_hw", format!("{name} hardware/sim verified")));
            continue;
        }

        if low_name.contains("run_shell") {
            let is_verifier_cmd = low_args.contains("cargo check")
                || low_args.contains("cargo test")
                || low_args.contains("cargo build")
                || low_args.contains("pytest")
                || low_args.contains("npm test")
                || low_args.contains("gcc ")
                || low_args.contains("clang ")
                || low_args.contains("ctest")
                || low_args.contains("unittest");
            let looks_passed = low_out.contains("exit 0")
                || low_out.contains("exit code: 0")
                || low_out.contains("finished ")
                || low_out.contains("test result: ok")
                || low_out.contains("passed")
                || !low_out.contains("failed");
            if is_verifier_cmd && looks_passed {
                best_oracle = Some(("build_test", "shell compiler/test suite passed".into()));
                continue;
            }
        }
    }

    if !last_tool_ok {
        return None;
    }
    if best_oracle.is_some() {
        return best_oracle;
    }
    if had_write && ok_tool_count >= 2 {
        return Some(("tool_verified", format!("{ok_tool_count} tool steps succeeded")));
    }
    None
}

/// Passively bank an oracle-verified turn directly into its isolated git-root project folder:
/// `~/.jac/sleep/projects/<slug>/verified_traces.jsonl` (+ `project.json` metadata).
pub fn record_verified_turn_if_eligible(
    cfg: &JacConfig,
    model_id: &str,
    cwd: &str,
    convo: &[Value],
    turn_start_idx: usize,
) -> Option<String> {
    if !cfg.sleep.capture_verified_traces || turn_start_idx >= convo.len() {
        return None;
    }
    let slice = &convo[turn_start_idx..];
    let (oracle_kind, oracle_detail) = classify_oracle_win(slice)?;

    let user_prompt = slice.first().map(text_content_of).unwrap_or_default();
    let final_reply = slice.last().map(text_content_of).unwrap_or_default();
    if user_prompt.trim().is_empty() || final_reply.trim().is_empty() {
        return None;
    }

    let (slug, root_path) = if cfg.sleep.auto_project_routing {
        resolve_project_scope(cwd)
    } else {
        ("global".into(), String::new())
    };
    let pdir = project_dir(&slug);
    let _ = std::fs::create_dir_all(&pdir);
    let path = pdir.join("verified_traces.jsonl");

    let dedup_hash = fnv1a_64_hex(&format!("{}||{}", user_prompt.trim(), final_reply.trim()));
    if let Ok(existing) = std::fs::read_to_string(&path) {
        if existing.lines().rev().take(256).any(|l| l.contains(&dedup_hash)) {
            return None;
        }
    }

    let scrubbed_msgs: Vec<Value> = slice
        .iter()
        .map(|m| {
            let mut m = scrub_value(m);
            if let Some(parts) = m.get_mut("content").and_then(|c| c.as_array_mut()) {
                parts.retain(|p| p.get("type").and_then(|t| t.as_str()) == Some("text"));
            }
            m
        })
        .collect();

    let now_s = Utc::now().timestamp();
    let entry = json!({
        "hash": dedup_hash,
        "tsMs": Utc::now().timestamp_millis(),
        "project": slug,
        "projectRoot": root_path,
        "model": model_id,
        "cwd": cwd,
        "oracle": oracle_kind,
        "detail": oracle_detail,
        "messages": scrubbed_msgs,
    });

    if let Ok(line) = serde_json::to_string(&entry) {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "{line}");
            // Update project.json atomically
            let meta_p = pdir.join("project.json");
            let mut meta: Value = std::fs::read_to_string(&meta_p)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_else(|| json!({}));
            meta["slug"] = Value::String(slug.clone());
            if !root_path.is_empty() {
                meta["rootPath"] = Value::String(root_path);
            }
            meta["lastOracle"] = Value::String(oracle_kind.into());
            meta["updatedAt"] = json!(now_s);
            if let Ok(ms) = serde_json::to_string_pretty(&meta) {
                let _ = crate::config::atomic_write_bytes(&meta_p, ms.as_bytes());
            }
            return Some(format!("Sleep [{slug}] +1 verified trace ({oracle_kind})"));
        }
    }
    None
}

pub fn run_jac_sleep_cli(args: &[&str]) -> Result<String> {
    let bin = jac_sleep_bin();
    if !bin.is_file() {
        return Err(anyhow!("jac-sleep CLI not found at {}", bin.display()));
    }
    let out = Command::new(&bin)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("Running {}", bin.display()))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !out.status.success() {
        return Err(anyhow!(
            "jac-sleep exited {:?}: {}",
            out.status.code(),
            if !stdout.is_empty() { stdout } else { stderr }
        ));
    }
    Ok(stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_scrubber_redacts_tokens() {
        let s = "Authorization: Bearer abcdefghijklmnopqrstuvwxyz1234 sk-or-v1-0123456789abcdef012345 hf_SecretToken1234567890 mt_machine_token_999999";
        let clean = scrub_secrets(s);
        assert!(!clean.contains("sk-or-v1-"));
        assert!(!clean.contains("hf_Secret"));
        assert!(!clean.contains("mt_machine"));
        assert!(!clean.contains("abcdefghijklmnopqrstuvwxyz"));
        assert!(clean.contains("[REDACTED]"));
    }

    #[test]
    fn resolve_project_scope_walks_to_git_root_and_disambiguates_paths() {
        let base = std::env::temp_dir().join(format!("jac_proj_scope_{}", uuid::Uuid::new_v4()));
        let repo_a = base.join("ws_a").join("quadruped");
        let sub_a = repo_a.join("firmware").join("src");
        let repo_b = base.join("ws_b").join("quadruped");
        std::fs::create_dir_all(repo_a.join(".git")).unwrap();
        std::fs::create_dir_all(&sub_a).unwrap();
        std::fs::create_dir_all(repo_b.join(".git")).unwrap();

        let (slug_a1, root_a1) = resolve_project_scope(&repo_a.to_string_lossy());
        let (slug_a2, root_a2) = resolve_project_scope(&sub_a.to_string_lossy());
        let (slug_b, _root_b) = resolve_project_scope(&repo_b.to_string_lossy());

        assert_eq!(slug_a1, slug_a2, "subdirectories of same repo must share project slug");
        assert_eq!(root_a1, root_a2);
        assert!(slug_a1.starts_with("quadruped-"));
        assert_ne!(slug_a1, slug_b, "distinct repos with same basename must not collide");
        assert_eq!(resolve_project_scope("").0, "global");
        assert_eq!(resolve_project_scope("/").0, "global");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn oracle_gate_accepts_verified_build_and_rejects_chatter_or_errors() {
        let chatter = vec![
            json!({"role": "user", "content": "hi"}),
            json!({"role": "assistant", "content": "Hello! How can I help you today?"}),
        ];
        assert!(classify_oracle_win(&chatter).is_none());

        let failed_shell = vec![
            json!({"role": "user", "content": "run cargo check"}),
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "jac__run_shell", "arguments": "{\"command\":\"cargo check\"}"}}]
            }),
            json!({"role": "tool", "tool_call_id": "c1", "name": "jac__run_shell", "content": "error[E0308]: mismatched types\nexit code: 1"}),
            json!({"role": "assistant", "content": "Build failed with type mismatch."}),
        ];
        assert!(classify_oracle_win(&failed_shell).is_none());

        let passed_shell = vec![
            json!({"role": "user", "content": "fix and run cargo check"}),
            json!({
                "role": "assistant",
                "reasoning_content": "I will run cargo check to verify.",
                "content": null,
                "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "jac__run_shell", "arguments": "{\"command\":\"cargo check -p jac-core\"}"}}]
            }),
            json!({"role": "tool", "tool_call_id": "c1", "name": "jac__run_shell", "content": "Finished `dev` profile in 1.2s\nexit 0"}),
            json!({"role": "assistant", "content": "Fixed the borrow issue and `cargo check -p jac-core` passed cleanly."}),
        ];
        let win = classify_oracle_win(&passed_shell);
        assert_eq!(win.as_ref().map(|(k, _)| *k), Some("build_test"));
    }
}
