use crate::config::{jac_home_dir, JacConfig};
use crate::types::EffortMode;
use anyhow::{anyhow, Context, Result};
use image::imageops::FilterType;
use minijinja::value::Kwargs;
use minijinja::{Environment, Error as MjError, ErrorKind as MjErrorKind, Value as MjValue};
use parking_lot::Mutex as SyncMutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokenizers::Tokenizer;

const MAX_VISION_EDGE: u32 = 1536;
const STDERR_RING_CAP: usize = 8192;

/// Canonical path comparison key (`\` -> `/`, and lowercase on Windows).
pub fn normalize_path_key(p: &str) -> String {
    let s = p.trim().replace('\\', "/");
    #[cfg(windows)]
    {
        s.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        s
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn spawn_stderr_collector(stderr: ChildStderr, log_name: &str) -> (Arc<SyncMutex<VecDeque<u8>>>, Option<PathBuf>) {
    let ring = Arc::new(SyncMutex::new(VecDeque::with_capacity(STDERR_RING_CAP)));
    let log_dir = jac_home_dir().join("logs");
    let log_path = if std::fs::create_dir_all(&log_dir).is_ok() {
        Some(log_dir.join(log_name))
    } else {
        None
    };
    let ring_c = ring.clone();
    let log_path_c = log_path.clone();
    std::thread::spawn(move || {
        let mut file = log_path_c
            .as_ref()
            .and_then(|p| std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(p).ok());
        let mut reader = BufReader::new(stderr);
        let mut chunk = [0u8; 1024];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let slice = &chunk[..n];
                    if let Some(ref mut f) = file {
                        let _ = f.write_all(slice);
                        let _ = f.flush();
                    }
                    let mut g = ring_c.lock();
                    for &b in slice {
                        if g.len() >= STDERR_RING_CAP {
                            g.pop_front();
                        }
                        g.push_back(b);
                    }
                }
            }
        }
    });
    (ring, log_path)
}

fn stderr_tail_summary(ring: &Arc<SyncMutex<VecDeque<u8>>>, log_path: Option<&Path>) -> String {
    let bytes: Vec<u8> = ring.lock().iter().copied().collect();
    let raw = String::from_utf8_lossy(&bytes);
    let trimmed = raw.trim();
    let tail = if trimmed.len() > 1200 {
        let mut start = trimmed.len() - 1200;
        while !trimmed.is_char_boundary(start) && start < trimmed.len() {
            start += 1;
        }
        &trimmed[start..]
    } else {
        trimmed
    };
    let mut parts = Vec::new();
    if !tail.is_empty() {
        parts.push(format!("stderr: {tail}"));
    }
    if let Some(p) = log_path {
        parts.push(format!("log: {}", p.display()));
    }
    parts.join(" | ")
}

#[derive(Debug, Clone)]
pub enum StrataDelta {
    Thinking(String),
    Text(String),
    ToolCall {
        id: String,
        name: String,
        arguments: String,
    },
    Done {
        tokens: usize,
        tok_s: f32,
        reason: String,
    },
}

pub fn classify_turn1_effort(prompt: &str) -> &'static str {
    let p = prompt.trim();
    let len = p.len();
    let lower = p.to_lowercase();
    let deep = [
        "architect", "verilog", "rtl", "renode", "register", "proof", "derive", "analyze",
        "refactor", "debug", "race condition", "deadlock", "algorithm", "optimize", "benchmark",
    ];
    let code = [
        "code", "rust", "python", "typescript", "function", "class", "error", "compile",
        "build", "patch", "fix", "implement", "script", "sql", "regex", "json", "struct",
    ];
    if len > 420 || deep.iter().any(|k| lower.contains(k)) {
        "high"
    } else if len > 110 || code.iter().any(|k| lower.contains(k)) {
        "medium"
    } else {
        "low"
    }
}

pub struct StrataRuntime {
    proc: Child,
    stdin: ChildStdin,
    lines_rx: Receiver<Option<String>>,
    tokenizer: Tokenizer,
    template_src: String,
    pub vision_enabled: bool,
    pub context_size: usize,
    pub last_used: Instant,
}

impl StrataRuntime {
    pub fn launch(cfg: &JacConfig) -> Result<Self> {
        let (engine, pack, tok_dir, vision) = cfg
            .resolve_strata_files()
            .ok_or_else(|| anyhow!("Strata engine, .strata model, or hf-tokenizer not found"))?;

        if cfg.gpu_auto_tune && !cfg.gpu_tune_exe.is_empty() {
            let _ = crate::win_native::run_gpu_auto_tune(&cfg.gpu_tune_exe, &cfg.gpu_tune_args);
        }

        let tokenizer = Tokenizer::from_file(tok_dir.join("tokenizer.json"))
            .map_err(|e| anyhow!("Failed loading tokenizer.json: {e}"))?;
        let template_src = std::fs::read_to_string(tok_dir.join("chat_template.jinja"))
            .context("Failed reading chat_template.jinja")?
            .replace("{%- generation -%}", "")
            .replace("{%- endgeneration -%}", "");

        let is_strata_pack = pack
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("strata"))
            .unwrap_or(true);
        let mut cmd = Command::new(&engine);
        cmd.arg("--serve")
            .arg("--native")
            .arg(&pack)
            .arg("--draft")
            .arg(if is_strata_pack { "dspark" } else { "off" })
            .arg("--chunk")
            .arg("512")
            .arg("--parallel")
            .arg("1")
            .arg("--kv")
            .arg("fp16")
            .arg("--max-context")
            .arg(cfg.strata_context.to_string())
            .env("HIP_VISIBLE_DEVICES", cfg.strata_device.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = engine.parent() {
            cmd.current_dir(dir);
        }
        if let Some(v) = &vision {
            cmd.arg("--vision").arg(v);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }

        let mut proc = cmd.spawn().context("Failed spawning strata-inkling.exe")?;
        crate::job::assign_to_global_job(proc.id());
        let stdin = proc.stdin.take().ok_or_else(|| anyhow!("No stdin on strata"))?;
        let stdout = proc.stdout.take().ok_or_else(|| anyhow!("No stdout on strata"))?;
        let (stderr_ring, stderr_log) = match proc.stderr.take() {
            Some(se) => spawn_stderr_collector(se, "strata-inkling.log"),
            None => (Arc::new(SyncMutex::new(VecDeque::new())), None),
        };

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(l) => {
                        if tx.send(Some(l)).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = tx.send(None);
        });

        let mut info = String::new();
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                let _ = proc.kill();
                let status = proc.wait().ok();
                let tail = stderr_tail_summary(&stderr_ring, stderr_log.as_deref());
                return Err(anyhow!(
                    "Timed out waiting for strata-inkling READY (status={:?}{}{})",
                    status.and_then(|s| s.code()),
                    if tail.is_empty() { "" } else { "; " },
                    tail
                ));
            }
            match rx.recv_timeout(rem) {
                Ok(Some(line)) => {
                    if line.starts_with("INFO ") {
                        info = line;
                    } else if line.starts_with("READY ") {
                        break;
                    }
                }
                _ => {
                    let _ = proc.kill();
                    let status = proc.wait().ok();
                    // Give stderr reader a brief moment to flush final lines
                    std::thread::sleep(Duration::from_millis(40));
                    let tail = stderr_tail_summary(&stderr_ring, stderr_log.as_deref());
                    return Err(anyhow!(
                        "strata-inkling exited before READY (status={:?}{}{})",
                        status.and_then(|s| s.code()),
                        if tail.is_empty() { "" } else { "; " },
                        tail
                    ));
                }
            }
        }

        let vision_enabled = info.split_whitespace().any(|w| w == "images=1");
        Ok(Self {
            proc,
            stdin,
            lines_rx: rx,
            tokenizer,
            template_src,
            vision_enabled,
            context_size: cfg.strata_context,
            last_used: Instant::now(),
        })
    }

    pub fn is_alive(&mut self) -> bool {
        matches!(self.proc.try_wait(), Ok(None))
    }

    pub fn shutdown(&mut self) {
        let _ = writeln!(self.stdin, "QUIT");
        let _ = self.stdin.flush();
        for _ in 0..20 {
            if !self.is_alive() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.proc.kill();
        let _ = self.proc.wait();
    }

    fn materialize_vision_image(path_str: &str, idx: usize, tmpdir: &Path) -> Result<String> {
        let img = if let Some(rest) = path_str.strip_prefix("data:") {
            let (_, b64_part) = rest
                .split_once(";base64,")
                .ok_or_else(|| anyhow!("Unsupported data URI for vision image (expected ;base64,)"))?;
            use base64::Engine as _;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(b64_part.trim())
                .context("Failed decoding base64 vision image")?;
            image::load_from_memory(&bytes).context("Failed decoding image bytes from data URI")?
        } else {
            let clean = path_str
                .strip_prefix("file:///")
                .unwrap_or(path_str)
                .replace("%20", " ");
            image::open(&clean)
                .with_context(|| format!("Could not open vision image: {clean}"))?
        };
        let rgb = img.to_rgb8();
        let (w, h) = rgb.dimensions();
        let out_img = if w.max(h) > MAX_VISION_EDGE {
            let scale = MAX_VISION_EDGE as f32 / (w.max(h) as f32);
            let nw = ((w as f32) * scale).round().max(1.0) as u32;
            let nh = ((h as f32) * scale).round().max(1.0) as u32;
            image::imageops::resize(&rgb, nw, nh, FilterType::Lanczos3)
        } else {
            rgb
        };
        let out = tmpdir.join(format!("img_{idx}.png"));
        out_img.save(&out)?;
        Ok(out
            .to_string_lossy()
            .replace('\\', "/")
            .replace('%', "%25")
            .replace(' ', "%20"))
    }

    pub fn generate<F>(
        &mut self,
        messages: &[Value],
        tools: &[Value],
        effort: EffortMode,
        turn1_prompt: &str,
        max_tokens: usize,
        temperature: f32,
        abort: &Arc<AtomicBool>,
        mut on_delta: F,
    ) -> Result<()>
    where
        F: FnMut(StrataDelta),
    {
        self.last_used = Instant::now();
        let eff_str = match effort {
            EffortMode::Auto => classify_turn1_effort(turn1_prompt),
            other => other.as_str(),
        };

        // Collect images & render Jinja chat template (strip image parts if vision is disabled)
        let mut image_urls = Vec::new();
        let rendered_messages: Vec<Value> = if self.vision_enabled {
            for m in messages {
                if let Some(parts) = m.get("content").and_then(|c| c.as_array()) {
                    for p in parts {
                        let pt = p.get("type").and_then(|x| x.as_str()).unwrap_or("");
                        if matches!(pt, "image" | "input_image" | "image_url") {
                            if let Some(u) = p
                                .get("image_url")
                                .and_then(|iu| iu.get("url").and_then(|x| x.as_str()).or_else(|| iu.as_str()))
                                .or_else(|| p.get("url").and_then(|x| x.as_str()))
                            {
                                image_urls.push(u.to_string());
                            }
                        }
                    }
                }
            }
            messages.to_vec()
        } else {
            messages
                .iter()
                .map(|m| {
                    let mut m = m.clone();
                    if let Some(parts) = m.get("content").and_then(|c| c.as_array()) {
                        let text_only: Vec<Value> = parts
                            .iter()
                            .filter(|p| {
                                let pt = p.get("type").and_then(|x| x.as_str()).unwrap_or("");
                                !matches!(pt, "image" | "input_image" | "image_url")
                            })
                            .cloned()
                            .collect();
                        if text_only.is_empty() {
                            m["content"] = Value::String(String::new());
                        } else if text_only.len() == 1
                            && text_only[0].get("type").and_then(|x| x.as_str()) == Some("text")
                        {
                            m["content"] = Value::String(
                                text_only[0]
                                    .get("text")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                            );
                        } else {
                            m["content"] = Value::Array(text_only);
                        }
                    }
                    m
                })
                .collect()
        };

        let prompt = render_chat_template(&self.template_src, &rendered_messages, tools, eff_str)?;

        let encoding = self
            .tokenizer
            .encode(prompt.as_str(), false)
            .map_err(|e| anyhow!("Tokenizer encode failed: {e}"))?;
        let ids: Vec<u32> = encoding.get_ids().to_vec();
        if ids.len() >= self.context_size {
            return Err(anyhow!(
                "Context length exceeded ({} >= {})",
                ids.len(),
                self.context_size
            ));
        }

        let _tmpdir = if !image_urls.is_empty() && self.vision_enabled {
            let d = std::env::temp_dir().join(format!("jac_rs_img_{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&d)?;
            Some(TempDirGuard(d))
        } else {
            None
        };

        let mut wire_imgs = Vec::new();
        if let Some(ref td) = _tmpdir {
            for (idx, u) in image_urls.iter().enumerate() {
                wire_imgs.push(Self::materialize_vision_image(u, idx, &td.0)?);
            }
        }

        let limit = max_tokens.min(self.context_size - ids.len());
        let mut kv = vec![format!("temperature={temperature}")];
        for img in &wire_imgs {
            kv.push(format!("image={img}"));
        }
        let id_csv = ids
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(",");
        writeln!(self.stdin, "GEN {} {} {}", limit, kv.join(" "), id_csv)?;
        self.stdin.flush()?;

        let allowed_tools: HashSet<String> = tools
            .iter()
            .filter_map(|t| t.get("function")?.get("name")?.as_str().map(|s| s.to_string()))
            .collect();

        let mut channel = "content";
        let mut header = String::new();
        let mut body = String::new();
        let mut pending: Vec<u32> = Vec::new();
        let mut gen_tokens: usize = 0;
        let t_start = Instant::now();
        let mut last_rx = Instant::now();
        let mut finished = false;

        let flush_close = |ch: &str, hdr: &str, bdy: &str, on_d: &mut F| {
            if ch != "tool_json" && ch != "tool_text" {
                return;
            }
            if ch == "tool_json" {
                if let Ok(obj) = serde_json::from_str::<Value>(bdy) {
                    let name = obj
                        .get("name")
                        .and_then(|x| x.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| hdr.trim().to_string());
                    let args = obj
                        .get("args")
                        .or_else(|| obj.get("arguments"))
                        .cloned()
                        .unwrap_or(json!({}));
                    if allowed_tools.is_empty() || allowed_tools.contains(&name) {
                        on_d(StrataDelta::ToolCall {
                            id: format!("call_{}", uuid::Uuid::new_v4().simple()),
                            name,
                            arguments: serde_json::to_string(&args).unwrap_or_else(|_| "{}".into()),
                        });
                    }
                }
            } else {
                let name = hdr.trim().to_string();
                if allowed_tools.is_empty() || allowed_tools.contains(&name) {
                    on_d(StrataDelta::ToolCall {
                        id: format!("call_{}", uuid::Uuid::new_v4().simple()),
                        name,
                        arguments: json!({ "text": bdy }).to_string(),
                    });
                }
            }
        };

        let emit_piece = |ch: &str, txt: &str, hdr: &mut String, bdy: &mut String, on_d: &mut F| {
            if txt.is_empty() {
                return;
            }
            match ch {
                "header" => hdr.push_str(txt),
                "tool_json" | "tool_text" => bdy.push_str(txt),
                "reasoning" => on_d(StrataDelta::Thinking(txt.to_string())),
                "content" => on_d(StrataDelta::Text(txt.to_string())),
                _ => {}
            }
        };

        loop {
            if abort.load(Ordering::Relaxed) {
                let _ = writeln!(self.stdin, "STOP");
                let _ = self.stdin.flush();
                break;
            }
            match self.lines_rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Some(line)) => {
                    last_rx = Instant::now();
                    if let Some(rest) = line.strip_prefix("T ") {
                        if let Ok(tok) = rest.trim().parse::<u32>() {
                            gen_tokens += 1;
                            let piece = self.tokenizer.id_to_token(tok).unwrap_or_default();
                            let is_ctrl = matches!(
                                piece.as_str(),
                                "<|message_model|>"
                                    | "<|content_text|>"
                                    | "<|content_thinking|>"
                                    | "<|content_invoke_tool_json|>"
                                    | "<|content_invoke_tool_text|>"
                                    | "<|end_message|>"
                                    | "<|endoftext|>"
                                    | "<|content_model_end_sampling|>"
                            );
                            if is_ctrl {
                                if !pending.is_empty() {
                                    if let Ok(t) = self.tokenizer.decode(&pending, false) {
                                        emit_piece(channel, &t, &mut header, &mut body, &mut on_delta);
                                    }
                                    pending.clear();
                                }
                                match piece.as_str() {
                                    "<|message_model|>" => {
                                        flush_close(channel, &header, &body, &mut on_delta);
                                        channel = "header";
                                        header.clear();
                                        body.clear();
                                    }
                                    "<|end_message|>"
                                    | "<|endoftext|>"
                                    | "<|content_model_end_sampling|>" => {
                                        flush_close(channel, &header, &body, &mut on_delta);
                                        channel = "idle";
                                        header.clear();
                                        body.clear();
                                    }
                                    "<|content_text|>" => channel = "content",
                                    "<|content_thinking|>" => channel = "reasoning",
                                    "<|content_invoke_tool_json|>" => channel = "tool_json",
                                    "<|content_invoke_tool_text|>" => channel = "tool_text",
                                    _ => {}
                                }
                            } else {
                                pending.push(tok);
                                if let Ok(t) = self.tokenizer.decode(&pending, false) {
                                    if !t.ends_with('\u{FFFD}') {
                                        pending.clear();
                                        emit_piece(channel, &t, &mut header, &mut body, &mut on_delta);
                                    }
                                }
                            }
                        }
                    } else if let Some(rest) = line.strip_prefix("DONE ") {
                        if !pending.is_empty() {
                            if let Ok(t) = self.tokenizer.decode(&pending, false) {
                                emit_piece(channel, &t, &mut header, &mut body, &mut on_delta);
                            }
                            pending.clear();
                        }
                        let parts: Vec<&str> = rest.split_whitespace().collect();
                        let reason = parts.get(4).copied().unwrap_or("stop").to_string();
                        if reason == "stop" {
                            flush_close(channel, &header, &body, &mut on_delta);
                        }
                        let secs = t_start.elapsed().as_secs_f32().max(0.01);
                        let tok_s = gen_tokens as f32 / secs;
                        on_delta(StrataDelta::Done {
                            tokens: gen_tokens,
                            tok_s,
                            reason,
                        });
                        finished = true;
                        break;
                    } else if let Some(err) = line.strip_prefix("ERR ") {
                        return Err(anyhow!("Strata error: {err}"));
                    }
                }
                Ok(None) => {
                    return Err(anyhow!("Strata engine process exited unexpectedly"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if last_rx.elapsed() > Duration::from_secs(180) {
                        let _ = writeln!(self.stdin, "STOP");
                        let _ = self.stdin.flush();
                        return Err(anyhow!("Strata inference timed out (180s)"));
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        if !finished {
            // Drain until DONE after STOP
            let stop_deadline = Instant::now() + Duration::from_secs(6);
            while Instant::now() < stop_deadline {
                match self.lines_rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(Some(l)) if l.starts_with("DONE ") => break,
                    Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    _ => {}
                }
            }
        }

        self.last_used = Instant::now();
        Ok(())
    }
}

impl Drop for StrataRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn render_chat_template(
    template_src: &str,
    messages: &[Value],
    tools: &[Value],
    eff_str: &str,
) -> Result<String> {
    // Canonicalize any assistant tool_calls where arguments arrived as a JSON string
    let canonical_messages: Vec<Value> = messages
        .iter()
        .map(|m| {
            let mut m = m.clone();
            if let Some(tcs) = m.get_mut("tool_calls").and_then(|v| v.as_array_mut()) {
                for tc in tcs {
                    if let Some(func) = tc.get_mut("function").and_then(|v| v.as_object_mut()) {
                        if let Some(args_str) = func.get("arguments").and_then(|a| a.as_str()) {
                            let parsed = serde_json::from_str::<Value>(args_str)
                                .ok()
                                .filter(|v| v.is_object())
                                .unwrap_or_else(|| json!({}));
                            func.insert("arguments".to_string(), parsed);
                        }
                    }
                }
            }
            m
        })
        .collect();

    let mut env = Environment::new();
    env.add_filter(
        "tojson",
        |val: MjValue, kwargs: Kwargs| -> std::result::Result<String, MjError> {
            let sort_keys: bool = kwargs.get::<Option<bool>>("sort_keys")?.unwrap_or(false);
            let _separators: Option<MjValue> = kwargs.get::<Option<MjValue>>("separators")?;
            let indent: Option<usize> = kwargs.get::<Option<usize>>("indent")?;
            let mut jv: Value = serde_json::to_value(&val)
                .map_err(|e| MjError::new(MjErrorKind::InvalidOperation, e.to_string()))?;
            if sort_keys {
                jv = sort_json_keys(jv);
            }
            let s = if indent.is_some() {
                serde_json::to_string_pretty(&jv)
            } else {
                serde_json::to_string(&jv)
            }
            .map_err(|e| MjError::new(MjErrorKind::InvalidOperation, e.to_string()))?;
            Ok(s)
        },
    );
    env.add_filter(
        "dictsort",
        |val: MjValue, kwargs: Kwargs| -> std::result::Result<MjValue, MjError> {
            let case_sensitive: bool = kwargs
                .get::<Option<bool>>("case_sensitive")?
                .unwrap_or(false);
            let _by: Option<String> = kwargs.get::<Option<String>>("by")?;
            let reverse: bool = kwargs.get::<Option<bool>>("reverse")?.unwrap_or(false);
            let mut pairs: Vec<(String, MjValue)> = Vec::new();
            if let Ok(iter) = val.try_iter() {
                for k in iter {
                    let ks = k.to_string();
                    let v = val.get_item(&k).unwrap_or(MjValue::UNDEFINED);
                    pairs.push((ks, v));
                }
            }
            pairs.sort_by(|a, b| {
                let ord = if case_sensitive {
                    a.0.cmp(&b.0)
                } else {
                    a.0.to_lowercase().cmp(&b.0.to_lowercase())
                };
                if reverse {
                    ord.reverse()
                } else {
                    ord
                }
            });
            let list: Vec<MjValue> = pairs
                .into_iter()
                .map(|(k, v)| MjValue::from(vec![MjValue::from(k), v]))
                .collect();
            Ok(MjValue::from(list))
        },
    );
    env.add_function(
        "raise_exception",
        |msg: String| -> std::result::Result<String, MjError> {
            Err(MjError::new(MjErrorKind::InvalidOperation, msg))
        },
    );
    let mut sorted_tools = tools.to_vec();
    sorted_tools.sort_by(|a, b| {
        let an = a
            .get("function")
            .and_then(|f| f.get("name"))
            .and_then(|n| n.as_str())
            .unwrap_or("");
        let bn = b
            .get("function")
            .and_then(|f| f.get("name"))
            .and_then(|n| n.as_str())
            .unwrap_or("");
        an.cmp(bn)
    });

    env.add_template("chat", template_src)?;
    let tmpl = env.get_template("chat")?;
    let prompt = tmpl.render(json!({
        "messages": canonical_messages,
        "tools": sorted_tools,
        "reasoning_effort": eff_str,
        "add_generation_prompt": true,
    }))?;
    Ok(prompt)
}

fn sort_json_keys(val: Value) -> Value {
    match val {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> = map
                .into_iter()
                .map(|(k, v)| (k, sort_json_keys(v)))
                .collect();
            let mut out = serde_json::Map::new();
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(sort_json_keys).collect()),
        other => other,
    }
}

#[derive(Debug, Clone)]
pub struct StrataHttpSpec {
    pub config_path: std::path::PathBuf,
    pub label: String,
    pub model_name: String,
    pub port: u16,
    pub size_bytes: u64,
    pub sort_rank: u8,
}

fn friendly_strata_http_label(model_name: &str, stem: &str) -> (String, u8) {
    let low = format!("{model_name} {stem}").to_lowercase();
    if low.contains("glimmer") {
        if low.contains("plato-v2-heretic") || low.contains("plato_v2_heretic") {
            return ("Muse Glimmer 1.5 30B · Plato v2 Heretic (Uncensored + W4A8 + DFlash-2 + Vision)".into(), 0);
        }
        if low.contains("plato-v2-fast") || low.contains("plato_v2_fast") {
            return ("Muse Glimmer 1.5 30B · Plato v2 Fast (W4A8 + DFlash-2 + Vision)".into(), 1);
        }
        if low.contains("plato-v2-balanced") || low.contains("plato_v2_balanced") {
            return ("Muse Glimmer 1.5 30B · Plato v2 Balanced (10/10 Algos + DFlash-2 + Vision)".into(), 1);
        }
        if low.contains("heretic") {
            return ("Muse Glimmer 1.5 30B · Stock Heretic INT4 (W4A8 + DFlash-2 + Vision)".into(), 2);
        }
        if low.contains("clean") || low.contains("stock") {
            return ("Muse Glimmer 1.5 30B · Clean Stock INT4 (W4A8 + DFlash-2 + Vision)".into(), 2);
        }
        return ("Muse Glimmer 1.5 30B · W4A8 + DFlash-2".into(), 2);
    }
    if low.contains("qwen4") {
        if low.contains("plato-v5-hip") || low.contains("plato_v5_hip") {
            return ("Qwen4 35B-A3B · Plato v5 HIP (ROCm 7.14)".into(), 3);
        }
        if low.contains("swift-plato-v4-hip") || low.contains("swift_plato_v4_hip") {
            return ("Qwen4 35B-A3B · Swift-Plato v4 HIP (ROCm 7.14)".into(), 3);
        }
        if low.contains("swift-hip") || low.contains("swift_hip") {
            return ("Qwen4 35B-A3B · Swift HIP (ROCm 7.14)".into(), 4);
        }
        if low.contains("plato-v4-hip") || low.contains("plato_v4_hip") {
            return ("Qwen4 35B-A3B · Plato v4 HIP (ROCm 7.14)".into(), 4);
        }
        if low.contains("plato-v4-heretic") || low.contains("plato_v4_heretic") {
            return ("Qwen4 35B-A3B · Plato v4 Heretic".into(), 1);
        }
        if low.contains("plato-v4") || low.contains("plato_v4") {
            return ("Qwen4 35B-A3B · Plato v4 Clean".into(), 1);
        }
        if low.contains("plato-v3-heretic") || low.contains("plato_v3_heretic") {
            return ("Qwen4 35B-A3B · Plato v3 Heretic".into(), 2);
        }
        if low.contains("plato-v3") || low.contains("plato_v3") {
            return ("Qwen4 35B-A3B · Plato v3 Clean".into(), 3);
        }
        if low.contains("plato") {
            return ("Qwen4 35B-A3B · Plato v2".into(), 4);
        }
        return ("Qwen4 35B-A3B · Stock Strata".into(), 5);
    }
    (model_name.replace('-', " "), 10)
}

pub fn discover_strata_http_configs(cfg: &JacConfig) -> Vec<StrataHttpSpec> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        dirs.push(std::path::PathBuf::from(r"E:\models\qwen4-35b-a3b\strata-q4lite"));
        if let Ok(rd) = std::fs::read_dir(r"E:\models") {
            for ent in rd.flatten() {
                let cand = ent.path().join("strata-q4lite");
                if cand.is_dir() && !dirs.iter().any(|d| d == &cand) {
                    dirs.push(cand);
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let glimmer_dir = std::path::PathBuf::from("/vault/models/muse-glimmer-1.5");
        if glimmer_dir.is_dir() && !dirs.iter().any(|d| d == &glimmer_dir) {
            dirs.push(glimmer_dir);
        }
        if let Some(home) = dirs::home_dir() {
            let hip_dir = home.join("qwen4_fast_hip");
            if hip_dir.is_dir() && !dirs.iter().any(|d| d == &hip_dir) {
                dirs.push(hip_dir);
            }
        }
    }
    for extra in &cfg.local_extra_model_dirs {
        let p = std::path::PathBuf::from(extra);
        if p.is_dir() && !dirs.iter().any(|d| d == &p) {
            dirs.push(p);
        }
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for ent in rd.flatten() {
            let p = ent.path();
            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !fname.to_lowercase().starts_with("strata-") || !fname.to_lowercase().ends_with(".json") {
                continue;
            }
            if fname.eq_ignore_ascii_case("strata-feed.json") {
                continue;
            }
            let key = normalize_path_key(&p.to_string_lossy());
            if !seen.insert(key) {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&p) else { continue };
            let Ok(v) = serde_json::from_str::<Value>(&raw) else { continue };
            let Some(exe) = v.get("exe").and_then(|x| x.as_str()) else { continue };
            if !Path::new(exe).is_file() {
                continue;
            }
            let model_name = v
                .get("model_name")
                .and_then(|x| x.as_str())
                .unwrap_or(fname.trim_end_matches(".json"))
                .to_string();
            let port = v.get("port").and_then(|x| x.as_u64()).unwrap_or(18881) as u16;
            // Find native GGUF size if listed in `model_path` or `args` (`--native`)
            let mut size_bytes: u64 = 0;
            if let Some(mp) = v.get("model_path").and_then(|x| x.as_str()) {
                if !Path::new(mp).is_file() {
                    size_bytes = u64::MAX; // mark broken config
                } else {
                    size_bytes = std::fs::metadata(mp).map(|m| m.len()).unwrap_or(0);
                }
            }
            if size_bytes == 0 {
                if let Some(args) = v.get("args").and_then(|x| x.as_array()) {
                    for w in args.windows(2) {
                        if matches!(w[0].as_str(), Some("--native" | "--q4iq" | "--pack" | "--model" | "-m")) {
                            if let Some(np) = w[1].as_str() {
                                if !Path::new(np).is_file() {
                                    size_bytes = u64::MAX; // mark broken config
                                } else {
                                    size_bytes = std::fs::metadata(np).map(|m| m.len()).unwrap_or(0);
                                }
                            }
                        }
                    }
                    // Also check standalone .q4iq / .gguf / .strata positional or flag values
                    if size_bytes == 0 {
                        for a in args.iter().filter_map(|x| x.as_str()) {
                            let al = a.to_ascii_lowercase();
                            if al.ends_with(".q4iq") || al.ends_with(".gguf") || al.ends_with(".strata") {
                                if !Path::new(a).is_file() {
                                    size_bytes = u64::MAX;
                                    break;
                                } else {
                                    size_bytes = std::fs::metadata(a).map(|m| m.len()).unwrap_or(0);
                                }
                            }
                        }
                    }
                }
            }
            if size_bytes == u64::MAX || size_bytes == 0 {
                continue;
            }
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(&model_name);
            let (label, sort_rank) = friendly_strata_http_label(&model_name, stem);
            out.push(StrataHttpSpec {
                config_path: p,
                label,
                model_name,
                port,
                size_bytes,
                sort_rank,
            });
        }
    }
    out.sort_by(|a, b| a.sort_rank.cmp(&b.sort_rank).then_with(|| a.label.cmp(&b.label)));
    out
}

fn http_get_local(port: u16, path: &str) -> Option<(u16, String)> {
    use std::net::{SocketAddr, TcpStream};
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(500)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).ok()?;
    let mut raw = Vec::with_capacity(1024);
    let mut buf = [0u8; 2048];
    while raw.len() < 262_144 {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }
    if raw.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse::<u16>()
        .ok()?;
    // Handle simple chunked transfer encoding if present
    let is_chunked = head
        .lines()
        .any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.to_ascii_lowercase().contains("chunked"));
    let decoded_body = if is_chunked {
        let mut out = String::new();
        let mut rest = body;
        while let Some((sz_line, after_sz)) = rest.split_once("\r\n") {
            let Ok(sz) = usize::from_str_radix(sz_line.split(';').next().unwrap_or("").trim(), 16) else {
                break;
            };
            if sz == 0 || after_sz.len() < sz {
                break;
            }
            out.push_str(&after_sz[..sz]);
            rest = after_sz[sz..].strip_prefix("\r\n").unwrap_or(&after_sz[sz..]);
        }
        out
    } else {
        body.to_string()
    };
    Some((status, decoded_body))
}

fn probe_strata_http_ready(port: u16) -> bool {
    if let Some((200, body)) = http_get_local(port, "/health") {
        if let Ok(v) = serde_json::from_str::<Value>(body.trim()) {
            let status_ok = v.get("status").and_then(|x| x.as_str()) == Some("ok");
            let loaded_ok = v.get("loaded").and_then(|x| x.as_bool()) == Some(true);
            if status_ok && loaded_ok {
                return true;
            }
            // If /health explicitly reports loaded: false, keep waiting rather than succeeding early
            if v.get("loaded").and_then(|x| x.as_bool()) == Some(false) {
                return false;
            }
        }
    }
    // Fallback to /v1/models containing non-empty data array
    if let Some((200, body)) = http_get_local(port, "/v1/models") {
        if let Ok(v) = serde_json::from_str::<Value>(body.trim()) {
            if v.get("data").and_then(|x| x.as_array()).is_some_and(|a| !a.is_empty()) {
                return true;
            }
        }
    }
    false
}

fn probe_llama_server_ready(port: u16) -> bool {
    matches!(http_get_local(port, "/health"), Some((200, _)))
}

fn probe_llama_props(port: u16, fallback_vision: bool) -> (Option<Vec<String>>, bool) {
    let Some((200, body)) = http_get_local(port, "/props") else {
        return (None, fallback_vision);
    };
    let Ok(v) = serde_json::from_str::<Value>(body.trim()) else {
        return (None, fallback_vision);
    };
    let vision = v
        .get("modalities")
        .and_then(|m| m.get("vision"))
        .and_then(|x| x.as_bool())
        .unwrap_or(fallback_vision);
    let levels = v.get("chat_template_caps").and_then(|caps| {
        if caps.get("supports_reasoning_effort").and_then(|x| x.as_bool()) == Some(false) {
            return Some(Vec::new());
        }
        let arr = caps.get("reasoning_effort_levels")?.as_array()?;
        Some(
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect::<Vec<_>>(),
        )
    });
    (levels, vision)
}

/// Map JAC's `EffortMode` to a `llama-server` OpenAI-compat `reasoning_effort` value
/// respecting the loaded GGUF's Jinja `chat_template_caps` (e.g. Qwen4 supports
/// `low`, `high`, `xhigh`, plus `none`/off — rejecting `auto`, `medium`, `max`).
/// Returning `None` omits the field so the model uses its native default.
pub fn resolve_llama_reasoning_effort(
    effort: EffortMode,
    supported_levels: Option<&[String]>,
) -> Option<String> {
    let is_harmony_4gear = supported_levels.is_some_and(|levels| {
        levels.iter().any(|l| l.eq_ignore_ascii_case("medium"))
            && levels.iter().any(|l| l.eq_ignore_ascii_case("xhigh"))
            && !levels.iter().any(|l| l.eq_ignore_ascii_case("none") || l.eq_ignore_ascii_case("off"))
    });
    if matches!(effort, EffortMode::Auto) {
        if let Some(levels) = supported_levels {
            if let Some(matched) = levels.iter().find(|l| l.eq_ignore_ascii_case("auto")) {
                return Some(matched.clone());
            }
            if is_harmony_4gear {
                if let Some(med) = levels.iter().find(|l| l.eq_ignore_ascii_case("medium")) {
                    return Some(med.clone());
                }
            }
        }
        return None;
    }
    if matches!(supported_levels, Some([])) {
        return None;
    }
    if matches!(effort, EffortMode::None) {
        if is_harmony_4gear {
            if let Some(levels) = supported_levels {
                if let Some(low) = levels.iter().find(|l| l.eq_ignore_ascii_case("low")) {
                    return Some(low.clone());
                }
            }
        }
        return Some("none".to_string());
    }
    let preferred: &[&str] = match effort {
        EffortMode::Low => &["low", "minimal"],
        EffortMode::Medium => &["medium", "high", "low"],
        EffortMode::High => &["high", "medium", "xhigh", "low"],
        EffortMode::Max => &["xhigh", "max", "high"],
        EffortMode::Auto | EffortMode::None => unreachable!(),
    };
    if let Some(levels) = supported_levels {
        for cand in preferred {
            if let Some(matched) = levels.iter().find(|l| l.eq_ignore_ascii_case(cand)) {
                return Some(matched.clone());
            }
        }
        return None;
    }
    Some(preferred[0].to_string())
}

#[derive(Debug, Clone)]
pub struct LocalGgufSpec {
    pub path: std::path::PathBuf,
    pub label: String,
    pub size_bytes: u64,
    pub has_vision: bool,
}

/// Find a sibling or parent-folder `mmproj*.gguf` projector for native VLM Vision (e.g. Qwen4).
pub fn find_sibling_mmproj(gguf_path: &Path) -> Option<std::path::PathBuf> {
    let mut dirs = Vec::new();
    if let Some(p) = gguf_path.parent() {
        dirs.push(p.to_path_buf());
        if let Some(gp) = p.parent() {
            dirs.push(gp.to_path_buf());
        }
    }
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut cands: Vec<std::path::PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
                    && p.file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(|n| n.to_lowercase().contains("mmproj"))
            })
            .collect();
        cands.sort();
        if let Some(hit) = cands.into_iter().next() {
            return Some(hit);
        }
    }
    None
}

/// Discover local `.gguf` models across `~/.jac/models`, `~/Models`, `~/.lmstudio/models`, and user extra dirs.
/// Automatically collapses multi-shard splits (`-00001-of-00002.gguf`) into one entry with combined size
/// and detects sibling `mmproj*.gguf` projectors.
pub fn discover_local_gguf_models(cfg: &JacConfig) -> Vec<LocalGgufSpec> {
    let mut roots = vec![crate::config::jac_home_dir().join("models")];
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join("Models"));
        roots.push(home.join("models"));
        roots.push(home.join(".lmstudio").join("models"));
    }
    for extra in &cfg.local_extra_model_dirs {
        let p = std::path::PathBuf::from(extra);
        if !roots.iter().any(|r| r == &p) {
            roots.push(p);
        }
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    // Deduplicate raw .gguf files already wrapped by a curated strata-*.json sidecar launcher
    for spec in discover_strata_http_configs(cfg) {
        if let Ok(raw) = std::fs::read_to_string(&spec.config_path) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(mp) = v.get("model_path").and_then(|x| x.as_str()) {
                    seen.insert(normalize_path_key(mp));
                    if let Ok(canon) = std::fs::canonicalize(mp) {
                        seen.insert(normalize_path_key(&canon.to_string_lossy()));
                    }
                }
            }
        }
    }
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        for ent in walkdir::WalkDir::new(&root).max_depth(4).into_iter().flatten() {
            if !ent.file_type().is_file() && !ent.path_is_symlink() {
                continue;
            }
            let p = ent.path();
            if !p.is_file() {
                continue;
            }
            if !p
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
            {
                continue;
            }
            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let lower = fname.to_lowercase();
            if lower.contains("mmproj")
                || lower.starts_with("trunk40-")
                || lower.starts_with("dflash-")
                || lower.starts_with("dflash2-")
                || lower.starts_with("dspark-")
                || lower.starts_with("mtp-")
            {
                continue;
            }
            // Skip secondary shards of split GGUFs (only show shard 00001)
            if let Some(idx) = lower.find("-of-") {
                if let Some(shard_part) = idx.checked_sub(5).and_then(|s| lower.get(s..idx)) {
                    if shard_part.len() == 5
                        && shard_part.bytes().all(|b| b.is_ascii_digit())
                        && shard_part != "00001"
                    {
                        continue;
                    }
                }
            }
            let key = normalize_path_key(&p.to_string_lossy());
            let canon_key = std::fs::canonicalize(p)
                .ok()
                .map(|c| normalize_path_key(&c.to_string_lossy()));
            if seen.contains(&key) || canon_key.as_ref().is_some_and(|ck| seen.contains(ck)) {
                continue;
            }
            seen.insert(key);
            if let Some(ck) = canon_key {
                seen.insert(ck);
            }
            // Compute total size across shards if split
            let mut size_bytes = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            if size_bytes < 1_000_000 {
                continue;
            }
            if let Some(pos) = lower.find("-00001-of-") {
                let prefix = &lower[..pos];
                if let Some(parent) = p.parent() {
                    if let Ok(rd) = std::fs::read_dir(parent) {
                        let sum: u64 = rd
                            .flatten()
                            .filter(|e| {
                                e.file_name()
                                    .to_string_lossy()
                                    .to_lowercase()
                                    .starts_with(prefix)
                                    && e.path()
                                        .extension()
                                        .and_then(|s| s.to_str())
                                        .is_some_and(|x| x.eq_ignore_ascii_case("gguf"))
                            })
                            .filter_map(|e| e.metadata().ok().map(|m| m.len()))
                            .sum();
                        if sum > 0 {
                            size_bytes = sum;
                        }
                    }
                }
            }
            let has_vision = find_sibling_mmproj(p).is_some();
            let clean_name = fname
                .trim_end_matches(".gguf")
                .trim_end_matches(".GGUF")
                .split("-00001-of-")
                .next()
                .unwrap_or(fname)
                .to_string();
            let backend_tag = if cfg!(target_os = "macos") {
                "Metal"
            } else if cfg!(windows) {
                "CUDA"
            } else {
                "Local"
            };
            let label = if has_vision {
                format!("{clean_name} · {backend_tag} + Vision")
            } else {
                format!("{clean_name} · {backend_tag}")
            };
            out.push(LocalGgufSpec {
                path: p.to_path_buf(),
                label,
                size_bytes,
                has_vision,
            });
        }
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out
}

fn find_llama_server_bin() -> Option<std::path::PathBuf> {
    let bin_name = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };
    let mut cands = vec![
        crate::config::jac_home_dir().join("bin").join(bin_name),
        std::path::PathBuf::from("/opt/homebrew/bin").join(bin_name),
        std::path::PathBuf::from("/usr/local/bin").join(bin_name),
    ];
    if let Ok(path_var) = std::env::var("PATH") {
        let sep = if cfg!(windows) { ';' } else { ':' };
        for dir in path_var.split(sep) {
            if !dir.is_empty() {
                cands.push(std::path::PathBuf::from(dir).join(bin_name));
            }
        }
    }
    cands.into_iter().find(|p| p.is_file())
}

#[cfg(target_os = "macos")]
fn macos_sysctl_u64(key: &str) -> Option<u64> {
    let out = Command::new("/usr/sbin/sysctl").args(["-n", key]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().ok()
}

pub struct StrataHttpRuntime {
    proc: Option<Child>,
    pub config_path: std::path::PathBuf,
    pub model_name: String,
    pub port: u16,
    pub is_gguf: bool,
    pub supports_vision: bool,
    pub reasoning_effort_levels: Option<Vec<String>>,
    pub lora_signature: String,
    pub last_used: Instant,
}

impl StrataHttpRuntime {
    pub fn launch(config_path: &Path, cfg: &JacConfig) -> Result<Self> {
        if config_path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
        {
            return Self::launch_gguf_metal(config_path, cfg);
        }
        if cfg.gpu_auto_tune && !cfg.gpu_tune_exe.is_empty() {
            let _ = crate::win_native::run_gpu_auto_tune(&cfg.gpu_tune_exe, &cfg.gpu_tune_args);
        }
        let raw = std::fs::read_to_string(config_path)
            .with_context(|| format!("Reading Strata config {}", config_path.display()))?;
        let v: Value = serde_json::from_str(&raw).context("Parsing Strata config JSON")?;
        let port = v.get("port").and_then(|x| x.as_u64()).unwrap_or(18881) as u16;
        let model_name = v
            .get("model_name")
            .and_then(|x| x.as_str())
            .unwrap_or("qwen4-35b-a3b")
            .to_string();

        // Native Linux/Unix custom HIP launcher script support (`qwen4_fast_hip` AND `llama_server_hip` W4A8/DFlash-2/ViT-G14)
        let backend_str = v.get("backend").and_then(|x| x.as_str()).unwrap_or("");
        if backend_str == "qwen4_fast_hip" || backend_str == "llama_server_hip" {
            let is_llama_hip = backend_str == "llama_server_hip"
                || v.get("is_gguf").and_then(|x| x.as_bool()).unwrap_or(false);
            let fallback_vision = v.get("supports_vision").and_then(|x| x.as_bool()).unwrap_or(false);
            let keep_warm = v.get("keep_warm").and_then(|x| x.as_bool()).unwrap_or(false);
            // Instant 0.00s attach if a warm standby server is already live on :port!
            let already_ready = if is_llama_hip {
                probe_llama_server_ready(port)
            } else {
                probe_strata_http_ready(port)
            };
            let lora_sig = crate::sleep::lora_mount_signature(cfg);
            let lora_arg = crate::sleep::lora_scaled_arg(cfg);
            if already_ready {
                if is_llama_hip {
                    let _ = crate::sleep::apply_live_lora_scales(port, cfg);
                }
                let (levels, vision) = if is_llama_hip {
                    probe_llama_props(port, fallback_vision)
                } else {
                    (None, fallback_vision)
                };
                return Ok(Self {
                    proc: None,
                    config_path: config_path.to_path_buf(),
                    model_name,
                    port,
                    is_gguf: is_llama_hip,
                    supports_vision: vision,
                    reasoning_effort_levels: levels,
                    lora_signature: lora_sig,
                    last_used: Instant::now(),
                });
            }
            let exe = v
                .get("exe")
                .and_then(|x| x.as_str())
                .ok_or_else(|| anyhow!("{backend_str} config missing `exe`"))?;
            let mode = v.get("mode").and_then(|x| x.as_str()).unwrap_or("hybrid");
            let mut cmd = Command::new("bash");
            cmd.arg(exe)
                .arg(port.to_string())
                .arg(mode)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(if keep_warm { Stdio::null() } else { Stdio::piped() });
            if let Some(ref la) = lora_arg {
                cmd.env("JAC_SLEEP_LORA_SCALED", la);
            } else {
                cmd.env_remove("JAC_SLEEP_LORA_SCALED");
            }
            #[cfg(unix)]
            if keep_warm {
                use std::os::unix::process::CommandExt;
                cmd.process_group(0);
            }
            if let Some(cwd) = v.get("cwd").and_then(|x| x.as_str()) {
                if Path::new(cwd).is_dir() {
                    cmd.current_dir(cwd);
                }
            }
            let mut proc = cmd
                .spawn()
                .with_context(|| format!("Spawning {backend_str} launcher {exe}"))?;
            if !keep_warm {
                crate::job::assign_to_global_job(proc.id());
            }
            let log_name = if is_llama_hip { "glimmer-w4a8-hip.log" } else { "qwen4-fast-hip.log" };
            let (stderr_ring, stderr_log) = match proc.stderr.take() {
                Some(se) => spawn_stderr_collector(se, log_name),
                None => (Arc::new(SyncMutex::new(VecDeque::new())), None),
            };
            let mut rt = Self {
                proc: Some(proc),
                config_path: config_path.to_path_buf(),
                model_name,
                port,
                is_gguf: is_llama_hip,
                supports_vision: fallback_vision,
                reasoning_effort_levels: None,
                lora_signature: lora_sig,
                last_used: Instant::now(),
            };
            let deadline = Instant::now() + Duration::from_secs(150);
            loop {
                if Instant::now() >= deadline {
                    rt.shutdown();
                    let tail = stderr_tail_summary(&stderr_ring, stderr_log.as_deref());
                    return Err(anyhow!(
                        "Timed out waiting for {backend_str} on :{port}{}{}",
                        if tail.is_empty() { "" } else { " | " },
                        tail
                    ));
                }
                if let Some(status) = rt.try_exit_status() {
                    std::thread::sleep(Duration::from_millis(40));
                    let tail = stderr_tail_summary(&stderr_ring, stderr_log.as_deref());
                    return Err(anyhow!(
                        "{backend_str} exited before ready on :{port} (status={:?}{}{})",
                        status.code(),
                        if tail.is_empty() { "" } else { "; " },
                        tail
                    ));
                }
                let ready = if is_llama_hip {
                    probe_llama_server_ready(port)
                } else {
                    probe_strata_http_ready(port)
                };
                if ready {
                    break;
                }
                std::thread::sleep(Duration::from_millis(120));
            }
            if is_llama_hip {
                let (levels, vision) = probe_llama_props(port, fallback_vision);
                rt.reasoning_effort_levels = levels;
                rt.supports_vision = vision;
            }
            if keep_warm {
                // Hand off ownership so closing JAC leaves the warm-standby server alive (it auto-unloads VRAM when idle)
                rt.proc = None;
            }
            rt.last_used = Instant::now();
            return Ok(rt);
        }

        let ctrl_dir = std::path::PathBuf::from(
            v.get("cwd")
                .and_then(|x| x.as_str())
                .ok_or_else(|| anyhow!("Strata config missing `cwd`"))?,
        );

        let py_bundled = ctrl_dir.join("python").join("python.exe");
        let py_exe = if py_bundled.is_file() {
            py_bundled
        } else if cfg!(windows) {
            std::path::PathBuf::from("python")
        } else {
            std::path::PathBuf::from("python3")
        };

        // Respect strata_idle_unload_sec == 0 (never idle-unload) instead of overriding to 300.
        let idle_s = cfg.strata_idle_unload_sec;

        let vision_tmp = ctrl_dir.join("_vtmp");
        let _ = std::fs::create_dir_all(&vision_tmp);

        let mut cmd = Command::new(&py_exe);
        cmd.arg("-m")
            .arg("serve.server")
            .arg("--engine")
            .arg("strata")
            .arg("--config")
            .arg(config_path)
            .arg("--port")
            .arg(port.to_string())
            .arg("--no-api-key")
            .arg("--idle-unload")
            .arg(idle_s.to_string())
            .current_dir(&ctrl_dir)
            .env("PYTHONPATH", &ctrl_dir)
            .env("TMP", &vision_tmp)
            .env("TEMP", &vision_tmp)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }

        let mut proc = cmd
            .spawn()
            .with_context(|| format!("Spawning Strata HTTP server via {}", py_exe.display()))?;
        crate::job::assign_to_global_job(proc.id());
        let (stderr_ring, stderr_log) = match proc.stderr.take() {
            Some(se) => spawn_stderr_collector(se, "strata-http.log"),
            None => (Arc::new(SyncMutex::new(VecDeque::new())), None),
        };

        let mut rt = Self {
            proc: Some(proc),
            config_path: config_path.to_path_buf(),
            model_name,
            port,
            is_gguf: false,
            supports_vision: true,
            reasoning_effort_levels: None,
            lora_signature: String::new(),
            last_used: Instant::now(),
        };

        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if Instant::now() >= deadline {
                rt.shutdown();
                let tail = stderr_tail_summary(&stderr_ring, stderr_log.as_deref());
                return Err(anyhow!(
                    "Timed out waiting for Strata HTTP server on :{port}{}{}",
                    if tail.is_empty() { "" } else { " | " },
                    tail
                ));
            }
            if let Some(status) = rt.try_exit_status() {
                std::thread::sleep(Duration::from_millis(40));
                let tail = stderr_tail_summary(&stderr_ring, stderr_log.as_deref());
                return Err(anyhow!(
                    "Strata HTTP server exited before becoming ready on :{port} (status={:?}{}{})",
                    status.code(),
                    if tail.is_empty() { "" } else { "; " },
                    tail
                ));
            }
            if probe_strata_http_ready(port) {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        rt.last_used = Instant::now();
        Ok(rt)
    }

    /// Launch local `.gguf` via `llama-server` tuned for Apple Silicon Metal + Unified Memory
    /// (also works with CUDA/Vulkan `llama-server` on Windows/Linux). Auto-attaches sibling `mmproj*.gguf` Vision.
    fn launch_gguf_metal(gguf_path: &Path, cfg: &JacConfig) -> Result<Self> {
        let bin = find_llama_server_bin().ok_or_else(|| {
            if cfg!(target_os = "macos") {
                anyhow!("`llama-server` not found. Install Apple Silicon Metal runtime via: brew install llama.cpp")
            } else {
                anyhow!("`llama-server` not found in PATH or ~/.jac/bin/")
            }
        })?;

        let port: u16 = 18882;
        let model_name = gguf_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("local-gguf")
            .to_string();

        // Platform-aware context, thread, and VRAM/MoE auto-sizing
        let (ctx_size, threads, threads_batch, use_mlock) = {
            #[cfg(target_os = "macos")]
            {
                let mem_gb = macos_sysctl_u64("hw.memsize").unwrap_or(16 << 30) / (1 << 30);
                let p_cores = macos_sysctl_u64("hw.perflevel0.physicalcpu")
                    .or_else(|| macos_sysctl_u64("hw.physicalcpu"))
                    .unwrap_or(6)
                    .clamp(2, 32);
                let auto_ctx: usize = if mem_gb >= 60 {
                    65536
                } else if mem_gb >= 30 {
                    32768
                } else if mem_gb >= 20 {
                    16384
                } else {
                    8192
                };
                let ctx = if cfg.strata_context > 0 {
                    cfg.strata_context.min(auto_ctx)
                } else {
                    auto_ctx
                };
                let file_gb = std::fs::metadata(gguf_path).map(|m| m.len() / (1 << 30)).unwrap_or(0);
                // Only mlock when unified memory has >=10 GB headroom above model weights
                (ctx, p_cores, p_cores, mem_gb > file_gb + 10)
            }
            #[cfg(not(target_os = "macos"))]
            {
                let logical = std::thread::available_parallelism()
                    .map(|n| n.get() as u64)
                    .unwrap_or(16);
                let phys = (logical / 2).max(4);
                let gen_t = phys.clamp(4, 12);
                let batch_t = phys.clamp(4, 16);
                let ctx = if cfg.strata_context > 0 {
                    cfg.strata_context.min(32768)
                } else {
                    32768
                };
                (ctx, gen_t, batch_t, false)
            }
        };

        let mut cmd = Command::new(&bin);
        cmd.arg("-m")
            .arg(gguf_path)
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("-np")
            .arg("1")
            .arg("-fa")
            .arg("on")
            .arg("--cache-type-k")
            .arg("q8_0")
            .arg("--cache-type-v")
            .arg("q8_0")
            .arg("-c")
            .arg(ctx_size.to_string())
            .arg("-t")
            .arg(threads.to_string())
            .arg("-tb")
            .arg(threads_batch.to_string())
            .arg("-b")
            .arg("2048")
            .arg("-ub")
            .arg("1024")
            .arg("--jinja")
            .arg("--reasoning-format")
            .arg("deepseek")
            .arg("--alias")
            .arg(&model_name)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        #[cfg(target_os = "macos")]
        {
            cmd.arg("-ngl").arg("99");
        }
        #[cfg(not(target_os = "macos"))]
        {
            // Auto-fit VRAM + MoE CPU offload so discrete 8-24 GB GPUs never spill over PCIe,
            // and disable mmap so CPU MoE tensors repack into RAM with AVX-512 (~10x faster prefill).
            cmd.arg("--fit")
                .arg("on")
                .arg("--fit-target")
                .arg("1024")
                .arg("--fit-ctx")
                .arg(ctx_size.to_string())
                .arg("--load-mode")
                .arg("none");
        }

        if use_mlock {
            cmd.arg("--mlock");
        }
        let has_mmproj = find_sibling_mmproj(gguf_path).is_some();
        if let Some(mmproj) = find_sibling_mmproj(gguf_path) {
            cmd.arg("--mmproj").arg(mmproj);
            // Keep vision projector on CPU for discrete GPUs so mmproj (~1.4 GB with clip buffers)
            // never overflows VRAM after --fit sizes the LLM; still <1s per image on modern CPUs.
            #[cfg(not(target_os = "macos"))]
            {
                cmd.arg("--no-mmproj-offload");
            }
        }

        let lora_sig = crate::sleep::lora_mount_signature(cfg);
        if let Some(lora_arg) = crate::sleep::lora_scaled_arg(cfg) {
            cmd.arg("--lora-scaled").arg(lora_arg);
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }

        let mut proc = cmd
            .spawn()
            .with_context(|| format!("Spawning llama-server via {}", bin.display()))?;
        crate::job::assign_to_global_job(proc.id());
        let (stderr_ring, stderr_log) = match proc.stderr.take() {
            Some(se) => spawn_stderr_collector(se, "llama-server.log"),
            None => (Arc::new(SyncMutex::new(VecDeque::new())), None),
        };

        let mut rt = Self {
            proc: Some(proc),
            config_path: gguf_path.to_path_buf(),
            model_name,
            port,
            is_gguf: true,
            supports_vision: has_mmproj,
            reasoning_effort_levels: None,
            lora_signature: lora_sig,
            last_used: Instant::now(),
        };

        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            if Instant::now() >= deadline {
                rt.shutdown();
                let tail = stderr_tail_summary(&stderr_ring, stderr_log.as_deref());
                return Err(anyhow!(
                    "Timed out waiting for llama-server on :{port}{}{}",
                    if tail.is_empty() { "" } else { " | " },
                    tail
                ));
            }
            if let Some(status) = rt.try_exit_status() {
                std::thread::sleep(Duration::from_millis(40));
                let tail = stderr_tail_summary(&stderr_ring, stderr_log.as_deref());
                return Err(anyhow!(
                    "llama-server exited early (status={:?}) — check that the model fits in Unified Memory / VRAM{}{}",
                    status.code(),
                    if tail.is_empty() { "" } else { " | " },
                    tail
                ));
            }
            if probe_llama_server_ready(port) {
                break;
            }
            std::thread::sleep(Duration::from_millis(400));
        }
        let (levels, vision) = probe_llama_props(port, has_mmproj);
        rt.reasoning_effort_levels = levels;
        rt.supports_vision = vision;
        rt.last_used = Instant::now();
        Ok(rt)
    }

    fn try_exit_status(&mut self) -> Option<std::process::ExitStatus> {
        if let Some(ref mut c) = self.proc {
            match c.try_wait() {
                Ok(Some(st)) => Some(st),
                Ok(None) => None,
                Err(_) => None,
            }
        } else {
            None
        }
    }

    pub fn is_alive(&mut self) -> bool {
        if let Some(ref mut c) = self.proc {
            matches!(c.try_wait(), Ok(None))
        } else if self.is_gguf {
            probe_llama_server_ready(self.port)
        } else {
            probe_strata_http_ready(self.port)
        }
    }

    pub fn matches_config(&self, path: &Path) -> bool {
        normalize_path_key(&self.config_path.to_string_lossy())
            == normalize_path_key(&path.to_string_lossy())
    }

    pub fn matches_config_and_loras(&self, path: &Path, cfg: &JacConfig) -> bool {
        if !self.matches_config(path) {
            return false;
        }
        if !self.is_gguf {
            return true;
        }
        self.lora_signature == crate::sleep::lora_mount_signature(cfg)
    }

    pub fn shutdown(&mut self) {
        if let Some(mut c) = self.proc.take() {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let pid = c.id();
                let _ = Command::new("taskkill")
                    .args(["/F", "/T", "/PID", &pid.to_string()])
                    .creation_flags(0x08000000)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for StrataHttpRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_inkling_chat_template_with_tools_and_tool_calls() {
        let p = Path::new(r"E:\SpeedTest-Inkling\strata-0.2.21\hf-tokenizer\chat_template.jinja");
        if !p.exists() {
            return;
        }
        let src = std::fs::read_to_string(p)
            .unwrap()
            .replace("{%- generation -%}", "")
            .replace("{%- endgeneration -%}", "");
        let tools = vec![json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a file from disk",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"}
                    },
                    "required": ["path"]
                }
            }
        })];
        let messages = vec![
            json!({"role": "system", "content": "You are JAC."}),
            json!({"role": "user", "content": "Hello"}),
            json!({
                "role": "assistant",
                "reasoning_content": "Let me check.",
                "content": "",
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": {
                        "name": "read_file",
                        "arguments": "{\"z\":1,\"a\":\"hi\"}"
                    }
                }]
            }),
            json!({
                "role": "tool",
                "tool_call_id": "call_1",
                "content": "ok"
            }),
            json!({"role": "user", "content": "Thanks"}),
        ];
        let out = render_chat_template(&src, &messages, &tools, "low").unwrap();
        assert!(out.contains("<|message_system|>tool_declare<|content_xml|>"));
        assert!(out.contains("Thinking effort level: 0.2"));
        assert!(out.contains(r#"{"name":"read_file","args":{"a":"hi","z":1}}"#));
        assert!(out.contains("<|message_tool|>read_file<|content_text|>ok<|end_message|>"));
    }

    #[test]
    fn resolve_llama_reasoning_effort_handles_qwen4_and_generic_templates() {
        let qwen4: Vec<String> = vec!["low".into(), "high".into(), "xhigh".into()];
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::Auto, Some(&qwen4)), None);
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::None, Some(&qwen4)).as_deref(), Some("none"));
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::Low, Some(&qwen4)).as_deref(), Some("low"));
        // Qwen4 rejects "medium" and "max"; map gracefully to supported levels
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::Medium, Some(&qwen4)).as_deref(), Some("high"));
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::High, Some(&qwen4)).as_deref(), Some("high"));
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::Max, Some(&qwen4)).as_deref(), Some("xhigh"));

        let gpt_oss: Vec<String> = vec!["low".into(), "medium".into(), "high".into()];
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::Medium, Some(&gpt_oss)).as_deref(), Some("medium"));
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::Max, Some(&gpt_oss)).as_deref(), Some("high"));

        let glimmer: Vec<String> = vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()];
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::Auto, Some(&glimmer)).as_deref(), Some("medium"));
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::None, Some(&glimmer)).as_deref(), Some("low"));
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::High, Some(&glimmer)).as_deref(), Some("high"));
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::Max, Some(&glimmer)).as_deref(), Some("xhigh"));

        let no_reasoning: Vec<String> = vec![];
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::High, Some(&no_reasoning)), None);
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::None, Some(&no_reasoning)), None);

        // Unknown/older llama-server without /props caps
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::Auto, None), None);
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::None, None).as_deref(), Some("none"));
        assert_eq!(resolve_llama_reasoning_effort(EffortMode::Max, None).as_deref(), Some("xhigh"));
    }
}
