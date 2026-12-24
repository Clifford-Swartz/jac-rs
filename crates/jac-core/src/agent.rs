use crate::config::{jac_home_dir, system_prompt_for, JacConfig};
use crate::mcp::McpManager;
use crate::storage;
use crate::strata::{
    discover_local_gguf_models, discover_strata_http_configs, normalize_path_key, StrataDelta,
    StrataHttpRuntime, StrataRuntime,
};
use crate::types::{
    EffortMode, ModelEntry, PanelId, PermissionMode, TimelineItem, TimelineKind, ToolDecl,
    UiCommand, UiEvent, VoiceStatus,
};
use crate::voice::{parse_voice_status, voice_tools_subset, VoiceRuntime};
use crate::win_native;
use anyhow::{anyhow, Result};
use crossbeam_channel::{Receiver, Sender};
use futures_util::StreamExt;
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;

const MAX_TOOL_OUTPUT_CHARS: usize = 24_000;
const MAX_READ_FILE_BYTES: u64 = 256 * 1024;

struct InFlightGuard(Arc<AtomicUsize>);

impl InFlightGuard {
    fn enter(counter: &Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter.clone())
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

async fn wait_abort(abort: &AtomicBool) {
    while !abort.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

fn rebuild_history_from_timeline(cfg: &JacConfig, cwd: &str, items: &[TimelineItem]) -> Vec<Value> {
    let mut hist = vec![json!({ "role": "system", "content": system_prompt_for(cfg, cwd) })];
    for it in items {
        match &it.kind {
            TimelineKind::User { text, .. } => {
                hist.push(json!({ "role": "user", "content": text }));
            }
            TimelineKind::Assistant { text } => {
                hist.push(json!({ "role": "assistant", "content": text }));
            }
            TimelineKind::Tool {
                tool_use_id,
                name,
                args_json,
                result,
                ..
            } => {
                let normalized_args = match parse_tool_args_strict(args_json) {
                    Ok((_, canon)) => canon,
                    Err(_) => "{}".to_string(),
                };
                hist.push(json!({
                    "role": "assistant",
                    "content": Value::Null,
                    "tool_calls": [{
                        "id": tool_use_id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": normalized_args
                        }
                    }]
                }));
                hist.push(json!({
                    "role": "tool",
                    "tool_call_id": tool_use_id,
                    "name": name,
                    "content": result.clone().unwrap_or_default()
                }));
            }
            TimelineKind::Thinking { .. } | TimelineKind::Error { .. } => {}
        }
    }
    if hist
        .last()
        .and_then(|m| m.get("role"))
        .and_then(|r| r.as_str())
        == Some("tool")
    {
        hist.push(json!({ "role": "assistant", "content": "[Restored prior tool output]" }));
    }
    hist
}

pub struct JacEngineHandle {
    pub cmd_tx: Sender<UiCommand>,
    pub evt_rx: Receiver<UiEvent>,
    pub config: Arc<RwLock<JacConfig>>,
}

pub fn spawn_engine(on_event_wake: impl Fn() + Send + Sync + 'static) -> JacEngineHandle {
    let config = Arc::new(RwLock::new(JacConfig::load()));
    let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<UiCommand>();
    let (evt_tx, evt_rx) = crossbeam_channel::unbounded::<UiEvent>();
    let wake = Arc::new(on_event_wake);

    let cfg_clone = config.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(engine_main(cfg_clone, cmd_rx, evt_tx, wake));
    });

    JacEngineHandle {
        cmd_tx,
        evt_rx,
        config,
    }
}

fn emit(tx: &Sender<UiEvent>, wake: &Arc<dyn Fn() + Send + Sync>, ev: UiEvent) {
    let _ = tx.send(ev);
    wake();
}

async fn engine_main(
    config: Arc<RwLock<JacConfig>>,
    cmd_rx: Receiver<UiCommand>,
    evt_tx: Sender<UiEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let strata: Arc<AsyncMutex<Option<StrataRuntime>>> = Arc::new(AsyncMutex::new(None));
    let strata_http: Arc<AsyncMutex<Option<StrataHttpRuntime>>> = Arc::new(AsyncMutex::new(None));
    let strata_in_flight = Arc::new(AtomicUsize::new(0));
    let voice: Arc<AsyncMutex<Option<Arc<VoiceRuntime>>>> = Arc::new(AsyncMutex::new(None));
    let voice_gen = Arc::new(AtomicU64::new(0));
    let mcp = Arc::new(McpManager::new());
    let history: Arc<AsyncMutex<Vec<Value>>> = Arc::new(AsyncMutex::new(Vec::new()));
    let turn_lock: Arc<AsyncMutex<()>> = Arc::new(AsyncMutex::new(()));
    let turn_gen = Arc::new(AtomicU64::new(0));
    let mut active_abort: Option<Arc<AtomicBool>> = None;
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(120))
        .build()
        .unwrap_or_default();

    // Initial discovery: models, credits, MCP servers (spawned so cmd_rx pump starts immediately)
    {
        let cfg = config.read().clone();
        let http_bg = http.clone();
        let strata_bg = strata.clone();
        let strata_http_bg = strata_http.clone();
        let tx_bg = evt_tx.clone();
        let wake_bg = wake.clone();
        let cfg_m = cfg.clone();
        tokio::spawn(async move {
            refresh_models(&http_bg, &cfg_m, &strata_bg, &strata_http_bg, &tx_bg, &wake_bg).await;
            refresh_credits(&http_bg, &cfg_m, &tx_bg, &wake_bg).await;
        });
        let mcp_bg = mcp.clone();
        let tx_bg2 = evt_tx.clone();
        let wake_bg2 = wake.clone();
        let servers = cfg.mcp_servers.clone();
        tokio::spawn(async move {
            let st = mcp_bg.reload(&servers).await;
            emit(&tx_bg2, &wake_bg2, UiEvent::McpStatusUpdated(st));
        });
    }

    // Background idle Strata auto-unload & ComfyUI VRAM handoff watcher (every 5s)
    {
        let strata_w = strata.clone();
        let strata_http_w = strata_http.clone();
        let in_flight_w = strata_in_flight.clone();
        let cfg_w = config.clone();
        let http_w = http.clone();
        let tx_w = evt_tx.clone();
        let wake_w = wake.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let (idle_sec, handoff, comfy_url) = {
                    let c = cfg_w.read();
                    (c.strata_idle_unload_sec, c.comfy_vram_handoff, c.comfy_url.clone())
                };
                let comfy_busy = if handoff && !comfy_url.is_empty() {
                    check_comfy_busy(&http_w, &comfy_url).await
                } else {
                    false
                };
                let mut unloaded = false;
                // Never kill native Strata mid-generation (try_lock skips while generate holds it)
                if let Ok(mut guard) = strata_w.try_lock() {
                    if let Some(ref mut rt) = *guard {
                        let idle_too_long = idle_sec > 0 && rt.last_used.elapsed().as_secs() >= idle_sec;
                        if idle_too_long || comfy_busy {
                            rt.shutdown();
                            *guard = None;
                            unloaded = true;
                        }
                    }
                }
                // Never kill Strata HTTP mid-stream!
                if in_flight_w.load(Ordering::Acquire) == 0 {
                    if let Ok(mut guard) = strata_http_w.try_lock() {
                        if let Some(ref mut rt) = *guard {
                            let idle_too_long = idle_sec > 0 && rt.last_used.elapsed().as_secs() >= idle_sec;
                            if (idle_too_long || comfy_busy) && in_flight_w.load(Ordering::Acquire) == 0 {
                                rt.shutdown();
                                *guard = None;
                                unloaded = true;
                            }
                        }
                    }
                }
                if unloaded {
                    emit(
                        &tx_w,
                        &wake_w,
                        UiEvent::StrataState {
                            loaded: false,
                            active_effort: None,
                            tok_s: None,
                        },
                    );
                }
            }
        });
    }

    // Main command pump — never block on slow network/process I/O so AbortStream is always instant.
    loop {
        let cmd = match tokio::task::spawn_blocking({
            let rx = cmd_rx.clone();
            move || rx.recv()
        })
        .await
        {
            Ok(Ok(c)) => c,
            _ => break,
        };

        match cmd {
            UiCommand::AbortStream => {
                if let Some(ref ab) = active_abort {
                    ab.store(true, Ordering::SeqCst);
                }
                let voice_c = voice.clone();
                tokio::spawn(async move {
                    if let Some(ref v) = *voice_c.lock().await {
                        let _ = v.send_json(&json!({ "type": "barge_in" }));
                    }
                });
            }
            UiCommand::NewConversation => {
                turn_gen.fetch_add(1, Ordering::AcqRel);
                if let Some(ref ab) = active_abort {
                    ab.store(true, Ordering::SeqCst);
                }
                let hist_c = history.clone();
                let voice_c = voice.clone();
                tokio::spawn(async move {
                    hist_c.lock().await.clear();
                    if let Some(ref v) = *voice_c.lock().await {
                        let _ = v.send_json(&json!({ "type": "reset" }));
                    }
                });
            }
            UiCommand::SetModel(m) => {
                {
                    let mut c = config.write();
                    c.last_model = m.clone();
                    c.default_model = m;
                    let _ = c.save();
                }
                let cfg = config.read().clone();
                let http_c = http.clone();
                let strata_c = strata.clone();
                let strata_http_c = strata_http.clone();
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();
                tokio::spawn(async move {
                    refresh_models(&http_c, &cfg, &strata_c, &strata_http_c, &tx_c, &wake_c).await;
                });
            }
            UiCommand::RefreshModels => {
                let cfg = config.read().clone();
                let http_c = http.clone();
                let strata_c = strata.clone();
                let strata_http_c = strata_http.clone();
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();
                tokio::spawn(async move {
                    refresh_models(&http_c, &cfg, &strata_c, &strata_http_c, &tx_c, &wake_c).await;
                });
            }
            UiCommand::RefreshCredits => {
                let cfg = config.read().clone();
                let http_c = http.clone();
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();
                tokio::spawn(async move {
                    refresh_credits(&http_c, &cfg, &tx_c, &wake_c).await;
                });
            }
            UiCommand::SaveConfig(new_cfg) => {
                let _ = new_cfg.save();
                *config.write() = *new_cfg;
                let cfg = config.read().clone();
                let http_c = http.clone();
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();
                tokio::spawn(async move {
                    refresh_credits(&http_c, &cfg, &tx_c, &wake_c).await;
                });
            }
            UiCommand::ReloadMcp => {
                let servers = config.read().mcp_servers.clone();
                let mcp_c = mcp.clone();
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();
                tokio::spawn(async move {
                    let st = mcp_c.reload(&servers).await;
                    emit(&tx_c, &wake_c, UiEvent::McpStatusUpdated(st));
                });
            }
            UiCommand::LoadStrata => {
                let cfg = config.read().clone();
                let active_id = cfg.active_model_id();
                let strata_c = strata.clone();
                let strata_http_c = strata_http.clone();
                let voice_c = voice.clone();
                let voice_gen_c = voice_gen.clone();
                let http_c = http.clone();
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();
                tokio::spawn(async move {
                    // Never collide Plato-v4 VRAM with Plato-Duplex Voice on 24 GB GPU
                    if let Some(v_old) = voice_c.lock().await.take() {
                        voice_gen_c.fetch_add(1, Ordering::AcqRel);
                        let _ = tokio::task::spawn_blocking(move || v_old.shutdown()).await;
                        emit(&tx_c, &wake_c, UiEvent::VoiceState {
                            status: VoiceStatus::Off,
                            detail: None,
                            rms: 0.0,
                            step_ms: 0.0,
                        });
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }
                    if cfg.is_strata_http_model(&active_id) {
                        let cfg_path = PathBuf::from(active_id.strip_prefix("local:").unwrap_or(&active_id));
                        let mut g = strata_http_c.lock().await;
                        let mut shut_down_old = false;
                        let need_launch = match g.as_mut() {
                            Some(rt) => {
                                if rt.is_alive() && rt.matches_config_and_loras(&cfg_path, &cfg) {
                                    false
                                } else {
                                    rt.shutdown();
                                    *g = None;
                                    shut_down_old = true;
                                    true
                                }
                            }
                            None => true,
                        };
                        if need_launch {
                            if cfg.comfy_vram_handoff {
                                if let Err(e) = free_comfy_vram(&http_c, &cfg.comfy_url).await {
                                    emit(&tx_c, &wake_c, UiEvent::Toast(format!("Strata load blocked: {e}")));
                                    return;
                                }
                            }
                            if let Some(mut old) = strata_c.lock().await.take() {
                                old.shutdown();
                            }
                            if shut_down_old {
                                tokio::time::sleep(Duration::from_millis(400)).await;
                            }
                            match tokio::task::spawn_blocking(move || StrataHttpRuntime::launch(&cfg_path, &cfg)).await {
                                Ok(Ok(rt)) => {
                                    *g = Some(rt);
                                    emit(&tx_c, &wake_c, UiEvent::StrataState { loaded: true, active_effort: None, tok_s: None });
                                }
                                Ok(Err(e)) => emit(&tx_c, &wake_c, UiEvent::Toast(format!("Strata q4_lite load failed: {e}"))),
                                Err(e) => emit(&tx_c, &wake_c, UiEvent::Toast(format!("Strata q4_lite task failed: {e}"))),
                            }
                        }
                    } else {
                        let mut g = strata_c.lock().await;
                        let need_launch = match g.as_mut() {
                            Some(rt) => !rt.is_alive(),
                            None => true,
                        };
                        if need_launch {
                            if cfg.comfy_vram_handoff {
                                if let Err(e) = free_comfy_vram(&http_c, &cfg.comfy_url).await {
                                    emit(&tx_c, &wake_c, UiEvent::Toast(format!("Strata load blocked: {e}")));
                                    return;
                                }
                            }
                            if let Some(mut old) = strata_http_c.lock().await.take() {
                                old.shutdown();
                            }
                            *g = None;
                            match tokio::task::spawn_blocking(move || StrataRuntime::launch(&cfg)).await {
                                Ok(Ok(rt)) => {
                                    *g = Some(rt);
                                    emit(&tx_c, &wake_c, UiEvent::StrataState { loaded: true, active_effort: None, tok_s: None });
                                }
                                Ok(Err(e)) => emit(&tx_c, &wake_c, UiEvent::Toast(format!("Strata load failed: {e}"))),
                                Err(e) => emit(&tx_c, &wake_c, UiEvent::Toast(format!("Strata task failed: {e}"))),
                            }
                        }
                    }
                });
            }
            UiCommand::UnloadStrata => {
                let strata_c = strata.clone();
                let strata_http_c = strata_http.clone();
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();
                tokio::spawn(async move {
                    let s1 = strata_c.lock().await.take();
                    let s2 = strata_http_c.lock().await.take();
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Some(mut rt) = s1 {
                            rt.shutdown();
                        }
                        if let Some(mut rt) = s2 {
                            rt.shutdown();
                        }
                    })
                    .await;
                    emit(
                        &tx_c,
                        &wake_c,
                        UiEvent::StrataState {
                            loaded: false,
                            active_effort: None,
                            tok_s: None,
                        },
                    );
                });
            }
            UiCommand::LoadConversation(id) => {
                turn_gen.fetch_add(1, Ordering::AcqRel);
                if let Some(ref ab) = active_abort {
                    ab.store(true, Ordering::SeqCst);
                }
                let cfg = config.read().clone();
                let hist_c = history.clone();
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();
                tokio::spawn(async move {
                    let items = tokio::task::spawn_blocking(move || storage::load_conversation(&id))
                        .await
                        .unwrap_or_default();
                    let cwd = if cfg.last_cwd.trim().is_empty() {
                        std::env::current_dir()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_else(|_| ".".into())
                    } else {
                        cfg.last_cwd.clone()
                    };
                    let rebuilt = rebuild_history_from_timeline(&cfg, &cwd, &items);
                    *hist_c.lock().await = rebuilt;
                    emit(&tx_c, &wake_c, UiEvent::ConversationRestored(items));
                });
            }
            UiCommand::DeleteConversation(id) => {
                tokio::spawn(async move {
                    let _ = tokio::task::spawn_blocking(move || storage::delete_conversation(&id)).await;
                });
            }
            UiCommand::SaveConversation { id, workspace, items } => {
                tokio::spawn(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        storage::save_conversation(&id, &workspace, &items)
                    })
                    .await;
                });
            }
            UiCommand::RunGpuTune => {
                let cfg = config.read().clone();
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();
                tokio::spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        win_native::run_gpu_auto_tune(&cfg.gpu_tune_exe, &cfg.gpu_tune_args)
                    })
                    .await
                    .unwrap_or_else(|e| format!("GPU tune task error: {e}"));
                    emit(&tx_c, &wake_c, UiEvent::Toast(res));
                });
            }
            UiCommand::ApplySleepLora => {
                let cfg = config.read().clone();
                let strata_http_c = strata_http.clone();
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();
                tokio::spawn(async move {
                    let mut g = strata_http_c.lock().await;
                    let live_gguf = g.as_mut().and_then(|rt| {
                        if rt.is_alive() && rt.is_gguf {
                            Some((
                                rt.port,
                                rt.config_path.clone(),
                                rt.matches_config_and_loras(&rt.config_path, &cfg),
                            ))
                        } else {
                            None
                        }
                    });
                    match live_gguf {
                        Some((port, _cp, true)) => {
                            let cfg_c = cfg.clone();
                            let msg = tokio::task::spawn_blocking(move || {
                                crate::sleep::apply_live_lora_scales(port, &cfg_c)
                            })
                            .await
                            .ok()
                            .and_then(|r| r.ok())
                            .unwrap_or_else(|| "Sleep LoRA scale updated".into());
                            emit(&tx_c, &wake_c, UiEvent::Toast(msg));
                        }
                        Some((_port, cp, false)) => {
                            if let Some(mut old) = g.take() {
                                old.shutdown();
                            }
                            tokio::time::sleep(Duration::from_millis(350)).await;
                            let cfg_c = cfg.clone();
                            match tokio::task::spawn_blocking(move || StrataHttpRuntime::launch(&cp, &cfg_c)).await {
                                Ok(Ok(rt)) => {
                                    *g = Some(rt);
                                    emit(&tx_c, &wake_c, UiEvent::StrataState { loaded: true, active_effort: None, tok_s: None });
                                    emit(&tx_c, &wake_c, UiEvent::Toast("Reloaded local model with updated Sleep LoRA mounts".into()));
                                }
                                Ok(Err(e)) => emit(&tx_c, &wake_c, UiEvent::Toast(format!("Sleep LoRA reload failed: {e}"))),
                                Err(e) => emit(&tx_c, &wake_c, UiEvent::Toast(format!("Sleep LoRA task failed: {e}"))),
                            }
                        }
                        None => {
                            let mounts = crate::sleep::active_lora_mounts(&cfg);
                            let msg = if mounts.is_empty() {
                                "Sleep LoRA disabled — base GGUF will load stock".into()
                            } else {
                                format!("Sleep Mode armed ({} LoRA adapter(s) will mount on next model load)", mounts.len())
                            };
                            emit(&tx_c, &wake_c, UiEvent::Toast(msg));
                        }
                    }
                });
            }
            UiCommand::TriggerSleepNow { dry_run } => {
                let cfg_snap = config.read().clone();
                let cfg_arc = config.clone();
                let strata_c = strata.clone();
                let strata_http_c = strata_http.clone();
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();
                tokio::spawn(async move {
                    // VRAM collision guard: cleanly unload local LLM before local 30B Q4_K sleep training
                    if !dry_run && cfg_snap.sleep.backend != "cloud_h200" {
                        let s1 = strata_c.lock().await.take();
                        let s2 = strata_http_c.lock().await.take();
                        if s1.is_some() || s2.is_some() {
                            let _ = tokio::task::spawn_blocking(move || {
                                if let Some(mut rt) = s1 { rt.shutdown(); }
                                if let Some(mut rt) = s2 { rt.shutdown(); }
                            })
                            .await;
                            emit(
                                &tx_c,
                                &wake_c,
                                UiEvent::StrataState {
                                    loaded: false,
                                    active_effort: None,
                                    tok_s: None,
                                },
                            );
                            tokio::time::sleep(Duration::from_millis(400)).await;
                        }
                        emit(&tx_c, &wake_c, UiEvent::Toast("Local Sleep Mode started on RX 7900 XTX ($0.00)…".into()));
                    }
                    let args: Vec<&'static str> = if dry_run {
                        vec!["run", "--dry-run"]
                    } else {
                        vec!["run"]
                    };
                    let res = tokio::task::spawn_blocking(move || crate::sleep::run_jac_sleep_cli(&args)).await;
                    let msg = match res {
                        Ok(Ok(out)) => {
                            if !dry_run {
                                // Reload config in memory so fresh activeSkillLora is picked up immediately
                                *cfg_arc.write() = JacConfig::load();
                            }
                            if let Ok(v) = serde_json::from_str::<Value>(&out) {
                                v.get("message")
                                    .and_then(|x| x.as_str())
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| {
                                        let n = v.get("replay_traces").or_else(|| v.get("traces")).or_else(|| v.get("n_traces")).and_then(|x| x.as_u64()).unwrap_or(0);
                                        if dry_run {
                                            format!("Local Sleep dry-run OK: {n} verified traces ready ($0.00)")
                                        } else {
                                            format!("Local Sleep complete ({n} traces · $0.00 · fresh GGUF LoRA armed)")
                                        }
                                    })
                            } else {
                                out.lines().last().unwrap_or("Sleep CLI finished").to_string()
                            }
                        }
                        Ok(Err(e)) => format!("Sleep Mode: {e}"),
                        Err(e) => format!("Sleep task error: {e}"),
                    };
                    emit(&tx_c, &wake_c, UiEvent::Toast(msg));
                });
            }
            UiCommand::TriggerProjectSleep { project, force } => {
                let cfg_snap = config.read().clone();
                let cfg_arc = config.clone();
                let strata_c = strata.clone();
                let strata_http_c = strata_http.clone();
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();
                tokio::spawn(async move {
                    if cfg_snap.sleep.backend != "cloud_h200" {
                        let s1 = strata_c.lock().await.take();
                        let s2 = strata_http_c.lock().await.take();
                        if s1.is_some() || s2.is_some() {
                            let _ = tokio::task::spawn_blocking(move || {
                                if let Some(mut rt) = s1 { rt.shutdown(); }
                                if let Some(mut rt) = s2 { rt.shutdown(); }
                            })
                            .await;
                            emit(
                                &tx_c,
                                &wake_c,
                                UiEvent::StrataState {
                                    loaded: false,
                                    active_effort: None,
                                    tok_s: None,
                                },
                            );
                            tokio::time::sleep(Duration::from_millis(400)).await;
                        }
                    }
                    let label = project.as_deref().unwrap_or("all projects").to_string();
                    emit(
                        &tx_c,
                        &wake_c,
                        UiEvent::Toast(format!("Local RX 7900 XTX Sleep consolidating [{label}] ($0.00)…")),
                    );
                    let res = tokio::task::spawn_blocking(move || {
                        let mut args_owned: Vec<String> = vec!["run".into()];
                        if let Some(p) = project {
                            args_owned.push("--project".into());
                            args_owned.push(p);
                        }
                        if force {
                            args_owned.push("--force".into());
                            args_owned.push("--min-traces".into());
                            args_owned.push("1".into());
                        }
                        let refs: Vec<&str> = args_owned.iter().map(|s| s.as_str()).collect();
                        crate::sleep::run_jac_sleep_cli(&refs)
                    })
                    .await;
                    let msg = match res {
                        Ok(Ok(out)) => {
                            *cfg_arc.write() = JacConfig::load();
                            if let Ok(v) = serde_json::from_str::<Value>(&out) {
                                let n_ad = v.get("adapters").and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(0);
                                format!("Sleep complete ($0.00): updated {n_ad} project LoRA(s) [{label}]")
                            } else {
                                out.lines().last().unwrap_or("Project sleep finished").to_string()
                            }
                        }
                        Ok(Err(e)) => format!("Sleep [{label}]: {e}"),
                        Err(e) => format!("Sleep task error: {e}"),
                    };
                    emit(&tx_c, &wake_c, UiEvent::Toast(msg));
                });
            }
            UiCommand::ToggleSleepTimer { enable, time_hhmm } => {
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();
                tokio::spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        if enable {
                            let t = if time_hhmm.trim().is_empty() { "03:00".to_string() } else { time_hhmm };
                            crate::sleep::run_jac_sleep_cli(&["install-timer", "--time", &t])
                        } else {
                            crate::sleep::run_jac_sleep_cli(&["install-timer", "--disable"])
                        }
                    })
                    .await;
                    let msg = match res {
                        Ok(Ok(_)) => {
                            if enable {
                                "Armed nightly GPU-idle auto-sleep timer ($0.00 local)".into()
                            } else {
                                "Disabled nightly auto-sleep timer".into()
                            }
                        }
                        Ok(Err(e)) => format!("Sleep timer: {e}"),
                        Err(e) => format!("Sleep timer error: {e}"),
                    };
                    emit(&tx_c, &wake_c, UiEvent::Toast(msg));
                });
            }
            UiCommand::StopVoice => {
                let voice_c = voice.clone();
                let voice_gen_c = voice_gen.clone();
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();
                tokio::spawn(async move {
                    voice_gen_c.fetch_add(1, Ordering::AcqRel);
                    if let Some(v_old) = voice_c.lock().await.take() {
                        let _ = tokio::task::spawn_blocking(move || v_old.shutdown()).await;
                        emit(&tx_c, &wake_c, UiEvent::Toast("Plato Voice off — VRAM freed".into()));
                    }
                    emit(&tx_c, &wake_c, UiEvent::VoiceState {
                        status: VoiceStatus::Off,
                        detail: None,
                        rms: 0.0,
                        step_ms: 0.0,
                    });
                });
            }
            UiCommand::SetVoiceMuted(muted) => {
                let voice_c = voice.clone();
                tokio::spawn(async move {
                    if let Some(ref v) = *voice_c.lock().await {
                        let _ = v.send_json(&json!({ "type": "mute", "muted": muted }));
                    }
                });
            }
            UiCommand::VoiceBargeIn => {
                let voice_c = voice.clone();
                tokio::spawn(async move {
                    if let Some(ref v) = *voice_c.lock().await {
                        let _ = v.send_json(&json!({ "type": "barge_in" }));
                    }
                });
            }
            UiCommand::ToggleVoice { cwd, open_panels } => {
                let cfg = config.read().clone();
                let strata_c = strata.clone();
                let strata_http_c = strata_http.clone();
                let voice_c = voice.clone();
                let voice_gen_c = voice_gen.clone();
                let hist_c = history.clone();
                let mcp_c = mcp.clone();
                let http_c = http.clone();
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();
                tokio::spawn(async move {
                    // Toggle OFF if already active
                    if let Some(v_old) = voice_c.lock().await.take() {
                        voice_gen_c.fetch_add(1, Ordering::AcqRel);
                        let _ = tokio::task::spawn_blocking(move || v_old.shutdown()).await;
                        emit(&tx_c, &wake_c, UiEvent::VoiceState {
                            status: VoiceStatus::Off,
                            detail: None,
                            rms: 0.0,
                            step_ms: 0.0,
                        });
                        emit(&tx_c, &wake_c, UiEvent::Toast("Plato Voice off — VRAM freed".into()));
                        return;
                    }

                    let my_vgen = voice_gen_c.fetch_add(1, Ordering::AcqRel) + 1;
                    emit(&tx_c, &wake_c, UiEvent::VoiceState {
                        status: VoiceStatus::Loading,
                        detail: Some("Freeing GPU VRAM for Plato Voice...".into()),
                        rms: 0.0,
                        step_ms: 0.0,
                    });

                    // Unload Strata / Plato-v4 (:8080) cleanly so we never collide on 24 GB RX 7900 XTX
                    let mut freed_any = false;
                    let s1 = strata_c.lock().await.take();
                    let s2 = strata_http_c.lock().await.take();
                    if s1.is_some() || s2.is_some() {
                        freed_any = true;
                        let _ = tokio::task::spawn_blocking(move || {
                            if let Some(mut rt) = s1 {
                                rt.shutdown();
                            }
                            if let Some(mut rt) = s2 {
                                rt.shutdown();
                            }
                        })
                        .await;
                        emit(&tx_c, &wake_c, UiEvent::StrataState {
                            loaded: false,
                            active_effort: None,
                            tok_s: None,
                        });
                    }
                    if cfg.comfy_vram_handoff && !cfg.comfy_url.is_empty() {
                        let _ = free_comfy_vram(&http_c, &cfg.comfy_url).await;
                    }
                    if freed_any {
                        tokio::time::sleep(Duration::from_millis(350)).await;
                    }
                    if voice_gen_c.load(Ordering::Acquire) != my_vgen {
                        return;
                    }

                    let avail_mcp: Vec<(String, usize)> = mcp_c
                        .server_summary()
                        .await
                        .into_iter()
                        .filter(|(srv, _)| srv != "filesystem")
                        .collect();
                    let mut init_toolkits = std::collections::HashSet::<String>::new();
                    for &pid in &open_panels {
                        if let Some(tk) = panel_toolkit_name(pid) {
                            init_toolkits.insert(tk.to_string());
                        }
                    }
                    let mut extra_init: Vec<ToolDecl> = Vec::new();
                    if init_toolkits.contains("pcb") {
                        extra_init.extend(pcb_toolkit_tools());
                    }
                    if init_toolkits.contains("sim") {
                        extra_init.extend(sim_toolkit_tools());
                    }
                    let vtools = voice_tools_subset(&core_tools(&avail_mcp), &extra_init);
                    let hist_snap = hist_c.lock().await.clone();

                    let cwd_spawn = cwd.clone();
                    let panels_spawn = open_panels.clone();
                    let spawned = tokio::task::spawn_blocking(move || {
                        VoiceRuntime::spawn(cwd_spawn, panels_spawn, &vtools, &hist_snap)
                    })
                    .await;

                    let (rt, stdout) = match spawned {
                        Ok(Ok(pair)) => pair,
                        Ok(Err(e)) => {
                            emit(&tx_c, &wake_c, UiEvent::VoiceState {
                                status: VoiceStatus::Off,
                                detail: None,
                                rms: 0.0,
                                step_ms: 0.0,
                            });
                            emit(&tx_c, &wake_c, UiEvent::Toast(format!("Plato Voice failed: {e}")));
                            return;
                        }
                        Err(e) => {
                            emit(&tx_c, &wake_c, UiEvent::VoiceState {
                                status: VoiceStatus::Off,
                                detail: None,
                                rms: 0.0,
                                step_ms: 0.0,
                            });
                            emit(&tx_c, &wake_c, UiEvent::Toast(format!("Plato Voice task error: {e}")));
                            return;
                        }
                    };

                    let rt = Arc::new(rt);
                    if voice_gen_c.load(Ordering::Acquire) != my_vgen {
                        rt.shutdown();
                        return;
                    }
                    *voice_c.lock().await = Some(rt.clone());

                    // Background stdout JSON-lines pump -> drives unified Chat timeline + Gear-2 tools
                    let rt_reader = rt.clone();
                    let voice_slot = voice_c.clone();
                    let vgen_reader = voice_gen_c.clone();
                    let hist_r = hist_c.clone();
                    let mcp_r = mcp_c.clone();
                    let http_r = http_c.clone();
                    let tx_r = tx_c.clone();
                    let wake_r = wake_c.clone();
                    let cwd_r = cwd.clone();
                    let handle = tokio::runtime::Handle::current();

                    tokio::task::spawn_blocking(move || {
                        use std::io::{BufRead, BufReader};
                        let reader = BufReader::new(stdout);
                        let active_toolkits = Arc::new(AsyncMutex::new(init_toolkits));
                        for line in reader.lines() {
                            if vgen_reader.load(Ordering::Acquire) != my_vgen {
                                break;
                            }
                            let Ok(line) = line else { break };
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let Ok(ev) = serde_json::from_str::<Value>(trimmed) else {
                                continue;
                            };
                            let ev_type = ev.get("type").and_then(|v| v.as_str()).unwrap_or("");
                            match ev_type {
                                "status" => {
                                    let st = parse_voice_status(
                                        ev.get("state").and_then(|v| v.as_str()).unwrap_or("off"),
                                    );
                                    let detail = ev.get("detail").and_then(|v| v.as_str()).map(|s| s.to_string());
                                    let rms = ev.get("rms").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                                    let step_ms = ev.get("step_ms").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                                    emit(&tx_r, &wake_r, UiEvent::VoiceState {
                                        status: st,
                                        detail,
                                        rms,
                                        step_ms,
                                    });
                                }
                                "user_transcript" => {
                                    let text = ev.get("text").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                                    if !text.is_empty() {
                                        let h = hist_r.clone();
                                        let t_clone = text.clone();
                                        handle.spawn(async move {
                                            h.lock().await.push(json!({ "role": "user", "content": t_clone }));
                                        });
                                        emit(&tx_r, &wake_r, UiEvent::VoiceUserTranscript(text));
                                    }
                                }
                                "assistant_start" => {
                                    emit(&tx_r, &wake_r, UiEvent::StreamStart);
                                }
                                "assistant_delta" => {
                                    if let Some(d) = ev.get("delta").and_then(|v| v.as_str()) {
                                        if !d.is_empty() {
                                            emit(&tx_r, &wake_r, UiEvent::TextDelta(d.to_string()));
                                        }
                                    }
                                }
                                "assistant_done" => {
                                    let text = ev.get("text").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                                    if !text.is_empty() {
                                        let h = hist_r.clone();
                                        handle.spawn(async move {
                                            h.lock().await.push(json!({ "role": "assistant", "content": text }));
                                        });
                                    }
                                    emit(&tx_r, &wake_r, UiEvent::StreamDone);
                                }
                                "barge_in" => {
                                    let partial = ev.get("partial_text").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                                    if !partial.is_empty() {
                                        let h = hist_r.clone();
                                        handle.spawn(async move {
                                            h.lock().await.push(json!({
                                                "role": "assistant",
                                                "content": format!("{partial}… [interrupted]")
                                            }));
                                        });
                                    }
                                    emit(&tx_r, &wake_r, UiEvent::VoiceBargeIn);
                                }
                                "tool_call" => {
                                    let id = ev
                                        .get("id")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("vcall")
                                        .to_string();
                                    let name = ev
                                        .get("name")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string();
                                    let args = ev.get("arguments").cloned().unwrap_or_else(|| json!({}));
                                    if !name.is_empty() {
                                        let summary = summarize_tool_call(&name, &args);
                                        let args_json = serde_json::to_string_pretty(&args).unwrap_or_else(|_| "{}".into());
                                        emit(&tx_r, &wake_r, UiEvent::ToolUse {
                                            id: id.clone(),
                                            name: name.clone(),
                                            summary,
                                            args_json,
                                        });
                                        let rt_t = rt_reader.clone();
                                        let cwd_t = cwd_r.clone();
                                        let http_t = http_r.clone();
                                        let mcp_t = mcp_r.clone();
                                        let tk_t = active_toolkits.clone();
                                        let tx_t = tx_r.clone();
                                        let wake_t = wake_r.clone();
                                        let hist_t = hist_r.clone();
                                        handle.spawn(async move {
                                            let abort_t = Arc::new(AtomicBool::new(false));
                                            let mut tk_guard = tk_t.lock().await;
                                            let prev_tk_len = tk_guard.len();
                                            let (out, is_err, _imgs) = execute_tool(
                                                &name,
                                                args.clone(),
                                                &cwd_t,
                                                &http_t,
                                                &mcp_t,
                                                &mut tk_guard,
                                                &abort_t,
                                                &tx_t,
                                                &wake_t,
                                            )
                                            .await;
                                            let mut added_tools_json: Vec<Value> = Vec::new();
                                            if tk_guard.len() > prev_tk_len || name == "jac__use_toolkit" || name == "jac__ui_open_panel" {
                                                let mut extra: Vec<ToolDecl> = Vec::new();
                                                if tk_guard.contains("pcb") {
                                                    extra.extend(pcb_toolkit_tools());
                                                }
                                                if tk_guard.contains("sim") {
                                                    extra.extend(sim_toolkit_tools());
                                                }
                                                extra.extend(mcp_t.tools_for_toolkits(&tk_guard).await);
                                                for td in extra {
                                                    if td.name.starts_with("mcp__filesystem__") {
                                                        continue;
                                                    }
                                                    added_tools_json.push(json!({
                                                        "type": "function",
                                                        "function": {
                                                            "name": td.name,
                                                            "description": td.description,
                                                            "parameters": td.parameters,
                                                        }
                                                    }));
                                                }
                                            }
                                            drop(tk_guard);
                                            let capped = cap_tool_output(out, MAX_TOOL_OUTPUT_CHARS);
                                            emit(&tx_t, &wake_t, UiEvent::ToolResult {
                                                id: id.clone(),
                                                content: capped.clone(),
                                                is_error: is_err,
                                            });
                                            {
                                                let mut h = hist_t.lock().await;
                                                h.push(json!({
                                                    "role": "assistant",
                                                    "content": "",
                                                    "tool_calls": [{
                                                        "id": id,
                                                        "type": "function",
                                                        "function": {
                                                            "name": name,
                                                            "arguments": serde_json::to_string(&args).unwrap_or_else(|_| "{}".into()),
                                                        }
                                                    }]
                                                }));
                                                h.push(json!({
                                                    "role": "tool",
                                                    "tool_call_id": id,
                                                    "name": name,
                                                    "content": capped,
                                                }));
                                            }
                                            let _ = rt_t.send_json(&json!({
                                                "type": "tool_response",
                                                "id": id,
                                                "name": name,
                                                "content": capped,
                                                "added_tools": added_tools_json,
                                            }));
                                        });
                                    }
                                }
                                "error" => {
                                    let msg = ev.get("message").and_then(|v| v.as_str()).unwrap_or("Voice bridge error");
                                    emit(&tx_r, &wake_r, UiEvent::Toast(format!("Plato Voice: {msg}")));
                                }
                                _ => {}
                            }
                        }

                        if vgen_reader.load(Ordering::Acquire) == my_vgen {
                            let vs = voice_slot.clone();
                            let tx_end = tx_r.clone();
                            let wake_end = wake_r.clone();
                            handle.spawn(async move {
                                let _ = vs.lock().await.take();
                                emit(&tx_end, &wake_end, UiEvent::VoiceState {
                                    status: VoiceStatus::Off,
                                    detail: None,
                                    rms: 0.0,
                                    step_ms: 0.0,
                                });
                            });
                        }
                    });
                });
            }
            UiCommand::SendPrompt {
                prompt,
                images,
                cwd,
                model_id,
                effort,
                permission,
                open_panels,
            } => {
                // Cancel any prior in-flight turn cleanly before launching the new turn
                if let Some(ref prev_ab) = active_abort {
                    prev_ab.store(true, Ordering::SeqCst);
                }
                let my_gen = turn_gen.fetch_add(1, Ordering::AcqRel) + 1;
                let my_abort = Arc::new(AtomicBool::new(false));
                active_abort = Some(my_abort.clone());

                let cfg = config.read().clone();
                let strata_c = strata.clone();
                let strata_http_c = strata_http.clone();
                let voice_c = voice.clone();
                let voice_gen_c = voice_gen.clone();
                let in_flight_c = strata_in_flight.clone();
                let mcp_c = mcp.clone();
                let hist_c = history.clone();
                let turn_lock_c = turn_lock.clone();
                let turn_gen_c = turn_gen.clone();
                let http_c = http.clone();
                let tx_c = evt_tx.clone();
                let wake_c = wake.clone();

                tokio::spawn(async move {
                    // Seamless Voice <-> Typing: if Plato Voice is live and this is a text turn,
                    // inject it straight into the active full-duplex session (zero VRAM reload!).
                    let active_voice = voice_c.lock().await.clone();
                    if let Some(v_rt) = active_voice {
                        if v_rt.is_alive() {
                            if images.is_empty() {
                                hist_c.lock().await.push(json!({ "role": "user", "content": prompt }));
                                if let Err(e) = v_rt.send_json(&json!({ "type": "user_text", "text": prompt })) {
                                    emit(&tx_c, &wake_c, UiEvent::StreamError(format!("Voice send failed: {e}")));
                                }
                                return;
                            } else {
                                // User attached an image — cleanly pause Voice so vision model gets full VRAM
                                voice_gen_c.fetch_add(1, Ordering::AcqRel);
                                let _ = voice_c.lock().await.take();
                                let _ = tokio::task::spawn_blocking(move || v_rt.shutdown()).await;
                                emit(&tx_c, &wake_c, UiEvent::VoiceState {
                                    status: VoiceStatus::Off,
                                    detail: None,
                                    rms: 0.0,
                                    step_ms: 0.0,
                                });
                                emit(&tx_c, &wake_c, UiEvent::Toast("Paused Plato Voice for image message".into()));
                                tokio::time::sleep(Duration::from_millis(300)).await;
                            }
                        } else {
                            let _ = voice_c.lock().await.take();
                        }
                    }

                    let _turn_guard = turn_lock_c.lock().await;
                    if turn_gen_c.load(Ordering::Acquire) != my_gen || my_abort.load(Ordering::Acquire) {
                        return;
                    }
                    run_turn(
                        cfg,
                        strata_c,
                        strata_http_c,
                        in_flight_c,
                        mcp_c,
                        hist_c,
                        my_abort,
                        turn_gen_c,
                        my_gen,
                        http_c,
                        tx_c,
                        wake_c,
                        prompt,
                        images,
                        cwd,
                        model_id,
                        effort,
                        permission,
                        open_panels,
                    )
                    .await;
                });
            }
        }
    }
    if let Some(v) = voice.lock().await.take() {
        v.shutdown();
    }
    if let Some(mut rt) = strata.lock().await.take() {
        rt.shutdown();
    };
    if let Some(mut rt) = strata_http.lock().await.take() {
        rt.shutdown();
    };
}

async fn check_comfy_busy(http: &reqwest::Client, url: &str) -> bool {
    let u = format!("{}/queue", url.trim_end_matches('/'));
    if let Ok(resp) = http.get(&u).timeout(Duration::from_secs(2)).send().await {
        if let Ok(v) = resp.json::<Value>().await {
            let running = v.get("queue_running").and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(0);
            let pending = v.get("queue_pending").and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(0);
            return running + pending > 0;
        }
    }
    false
}

async fn free_comfy_vram(http: &reqwest::Client, url: &str) -> Result<()> {
    if url.trim().is_empty() {
        return Ok(());
    }
    if check_comfy_busy(http, url).await {
        return Err(anyhow!(
            "ComfyUI is actively rendering/queued at {url} — refusing to launch Strata to avoid VRAM OOM collision"
        ));
    }
    let u = format!("{}/free", url.trim_end_matches('/'));
    if let Ok(resp) = http
        .post(&u)
        .json(&json!({ "unload_models": true, "free_memory": true }))
        .timeout(Duration::from_secs(3))
        .send()
        .await
    {
        if resp.status().is_success() {
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
    }
    Ok(())
}

async fn refresh_credits(
    http: &reqwest::Client,
    cfg: &JacConfig,
    tx: &Sender<UiEvent>,
    wake: &Arc<dyn Fn() + Send + Sync>,
) {
    if cfg.openrouter_api_key.trim().is_empty() {
        return;
    }
    if let Ok(resp) = http
        .get("https://openrouter.ai/api/v1/credits")
        .bearer_auth(cfg.openrouter_api_key.trim())
        .timeout(Duration::from_secs(6))
        .send()
        .await
    {
        if let Ok(v) = resp.json::<Value>().await {
            if let Some(d) = v.get("data") {
                let total = d.get("total_credits").and_then(|x| x.as_f64()).unwrap_or(0.0);
                let used = d.get("total_usage").and_then(|x| x.as_f64()).unwrap_or(0.0);
                emit(
                    tx,
                    wake,
                    UiEvent::OpenRouterCredits {
                        remaining: (total - used).max(0.0),
                        used,
                        total,
                    },
                );
            }
        }
    }
}

fn discover_local_models_with_state(
    cfg: &JacConfig,
    strata_loaded: bool,
    active_http_cfg: Option<&str>,
) -> Vec<ModelEntry> {
    let mut local = Vec::new();

    // 0. Strata q4_lite / HIP HTTP models (Muse Glimmer 1.5 Plato v2 Heretic, Qwen4 Plato v3, etc.)
    for spec in discover_strata_http_configs(cfg) {
        let is_loaded = active_http_cfg
            .map(|p| p == normalize_path_key(&spec.config_path.to_string_lossy()))
            .unwrap_or(false);
        local.push(ModelEntry {
            id: format!("local:{}", spec.config_path.display()),
            label: spec.label,
            is_local: true,
            size_label: format!("{:.1} GB", spec.size_bytes as f64 / 1e9),
            loaded: is_loaded,
        });
    }

    // 1. Strata Inkling model
    if let Some((_, pack, _, vision)) = cfg.resolve_strata_files() {
        let bytes = std::fs::metadata(&pack).map(|m| m.len()).unwrap_or(0);
        let name = pack.file_stem().and_then(|s| s.to_str()).unwrap_or("Inkling");
        let sq = name
            .split('-')
            .collect::<Vec<_>>()
            .windows(2)
            .find(|w| w[0].eq_ignore_ascii_case("sq"))
            .map(|w| format!("SQ-{}", w[1]))
            .unwrap_or_else(|| "local".into());
        let label = format!(
            "Inkling 2 Mini · {}{}",
            sq,
            if vision.is_some() { " + Vision" } else { "" }
        );
        local.push(ModelEntry {
            id: format!("local:{}", pack.display()),
            label,
            is_local: true,
            size_label: format!("{:.1} GB", bytes as f64 / 1e9),
            loaded: strata_loaded,
        });
    }

    // 2. Scan GGUF models (Metal llama-server on Apple Silicon / ROCm-CUDA-Vulkan llama-server elsewhere)
    for g in discover_local_gguf_models(cfg) {
        let is_loaded = active_http_cfg
            .map(|p| p == normalize_path_key(&g.path.to_string_lossy()))
            .unwrap_or(false);
        local.push(ModelEntry {
            id: format!("local:{}", g.path.display()),
            label: g.label,
            is_local: true,
            size_label: format!("{:.1} GB", g.size_bytes as f64 / 1e9),
            loaded: is_loaded,
        });
    }

    let active_id = cfg.active_model_id();
    local.sort_by_key(|m| {
        if m.id == active_id {
            0usize
        } else if m.id.contains("muse-glimmer-1.5") && m.id.contains("heretic") {
            1usize
        } else if m.id.contains("muse-glimmer-1.5") {
            2usize
        } else {
            3usize
        }
    });
    local
}

pub fn discover_local_models_sync(cfg: &JacConfig) -> Vec<ModelEntry> {
    discover_local_models_with_state(cfg, false, None)
}

pub fn default_cloud_models_seed(cfg: &JacConfig) -> Vec<ModelEntry> {
    let mut cloud = Vec::new();
    let defaults = [
        ("or:z-ai/glm-5.2", "GLM 5.2"),
        ("or:google/gemini-2.5-pro", "Gemini 2.5 Pro"),
        ("or:deepseek/deepseek-v3.2", "DeepSeek V3.2"),
        ("or:openai/gpt-4o", "GPT-4o"),
    ];
    for fav in &cfg.favorite_models {
        if let Some(slug) = fav.strip_prefix("or:") {
            let label = defaults
                .iter()
                .find(|(id, _)| *id == fav.as_str())
                .map(|(_, l)| (*l).to_string())
                .unwrap_or_else(|| slug.to_string());
            if !cloud.iter().any(|m: &ModelEntry| m.id == *fav) {
                cloud.push(ModelEntry {
                    id: fav.clone(),
                    label,
                    is_local: false,
                    size_label: "Cloud".into(),
                    loaded: false,
                });
            }
        }
    }
    for (id, label) in defaults {
        if !cloud.iter().any(|m| m.id == id) {
            cloud.push(ModelEntry {
                id: id.into(),
                label: label.into(),
                is_local: false,
                size_label: "Cloud".into(),
                loaded: false,
            });
        }
    }
    cloud
}

async fn refresh_models(
    http: &reqwest::Client,
    cfg: &JacConfig,
    strata: &Arc<AsyncMutex<Option<StrataRuntime>>>,
    strata_http: &Arc<AsyncMutex<Option<StrataHttpRuntime>>>,
    tx: &Sender<UiEvent>,
    wake: &Arc<dyn Fn() + Send + Sync>,
) {
    let strata_loaded = strata.lock().await.is_some();
    let active_http_cfg = strata_http
        .lock()
        .await
        .as_ref()
        .map(|rt| normalize_path_key(&rt.config_path.to_string_lossy()));
    let mut local =
        discover_local_models_with_state(cfg, strata_loaded, active_http_cfg.as_deref());

    // 2b. Apple Silicon LM Studio (:1234) & MLX server (:8080 OpenAI /v1/models)
    for (prefix, tag, base_url) in [
        ("lmstudio:", "LM Studio", "http://127.0.0.1:1234/v1/models"),
        ("mlx:", "MLX", "http://127.0.0.1:8080/v1/models"),
    ] {
        if let Ok(resp) = http.get(base_url).timeout(Duration::from_millis(600)).send().await {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await {
                    if let Some(arr) = v.get("data").and_then(|x| x.as_array()) {
                        for m in arr {
                            if let Some(mid) = m.get("id").and_then(|x| x.as_str()) {
                                local.push(ModelEntry {
                                    id: format!("{prefix}{mid}"),
                                    label: format!("{tag} · {mid}"),
                                    is_local: true,
                                    size_label: tag.into(),
                                    loaded: true,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    // 3. Ollama models
    if let Ok(resp) = http
        .get("http://127.0.0.1:11434/api/tags")
        .timeout(Duration::from_secs(2))
        .send()
        .await
    {
        if let Ok(v) = resp.json::<Value>().await {
            if let Some(arr) = v.get("models").and_then(|x| x.as_array()) {
                for m in arr {
                    if let Some(name) = m.get("name").and_then(|x| x.as_str()) {
                        let bytes = m.get("size").and_then(|x| x.as_u64()).unwrap_or(0);
                        local.push(ModelEntry {
                            id: format!("ollama:{name}"),
                            label: format!("Ollama · {name}"),
                            is_local: true,
                            size_label: format!("{:.1} GB", bytes as f64 / 1e9),
                            loaded: false,
                        });
                    }
                }
            }
        }
    }

    // 4. OpenRouter cloud models
    let mut cloud = default_cloud_models_seed(cfg);
    if !cfg.openrouter_api_key.trim().is_empty() {
        if let Ok(resp) = http
            .get("https://openrouter.ai/api/v1/models")
            .bearer_auth(cfg.openrouter_api_key.trim())
            .timeout(Duration::from_secs(6))
            .send()
            .await
        {
            if let Ok(v) = resp.json::<Value>().await {
                if let Some(arr) = v.get("data").and_then(|x| x.as_array()) {
                    cloud = arr
                        .iter()
                        .filter_map(|m| {
                            let id = m.get("id")?.as_str()?;
                            let name = m.get("name").and_then(|x| x.as_str()).unwrap_or(id);
                            Some(ModelEntry {
                                id: format!("or:{id}"),
                                label: name.to_string(),
                                is_local: false,
                                size_label: "OR".into(),
                                loaded: false,
                            })
                        })
                        .collect();
                }
            }
        }
    }

    emit(
        tx,
        wake,
        UiEvent::ModelsUpdated {
            cloud,
            local,
            active: cfg.active_model_id(),
        },
    );
}

fn panel_toolkit_name(p: PanelId) -> Option<&'static str> {
    match p {
        PanelId::Pcb | PanelId::Schematic => Some("pcb"),
        PanelId::Sim => Some("sim"),
        PanelId::Cad => Some("cad"),
        PanelId::Music => Some("music"),
        PanelId::Stocks => Some("stocks"),
        PanelId::Capture => Some("capture"),
        _ => None,
    }
}

fn infer_history_toolkits(convo: &[Value]) -> Vec<String> {
    let mut found = std::collections::BTreeSet::new();
    for msg in convo {
        if msg.get("role").and_then(|r| r.as_str()) != Some("assistant") {
            continue;
        }
        let Some(tcs) = msg.get("tool_calls").and_then(|x| x.as_array()) else {
            continue;
        };
        for tc in tcs {
            let Some(fn_obj) = tc.get("function") else {
                continue;
            };
            let Some(name) = fn_obj.get("name").and_then(|n| n.as_str()) else {
                continue;
            };
            if let Some(rest) = name.strip_prefix("mcp__") {
                if let Some((srv, _)) = rest.split_once("__") {
                    if !srv.is_empty() {
                        found.insert(srv.to_lowercase());
                    }
                }
            } else if name.starts_with("jac__pcb_") || name.starts_with("jac__sch_") {
                found.insert("pcb".into());
            } else if name.starts_with("jac__sim_") {
                found.insert("sim".into());
            } else if name == "jac__use_toolkit" {
                let raw_args = fn_obj.get("arguments");
                let dom = match raw_args {
                    Some(Value::Object(map)) => map.get("domain").and_then(|v| v.as_str()).map(str::to_string),
                    Some(Value::String(s)) => serde_json::from_str::<Value>(s)
                        .ok()
                        .and_then(|v| v.get("domain").and_then(|d| d.as_str()).map(str::to_string)),
                    _ => None,
                };
                if let Some(d) = dom {
                    let dl = d.trim().to_lowercase();
                    if !dl.is_empty() {
                        found.insert(dl);
                    }
                }
            }
        }
    }
    found.into_iter().collect()
}

fn core_tools(available_mcp: &[(String, usize)]) -> Vec<ToolDecl> {
    let mut domains = vec!["pcb (Schematic/PCB/KiCad DRC)".to_string(), "sim (Peripheral Pretender Renode+SPICE simulator)".to_string()];
    for (srv, n) in available_mcp {
        domains.push(format!("{srv} ({n} MCP tools)"));
    }
    let toolkit_desc = format!(
        "Load a tab's specialized toolkit (or MCP server) into this turn so its tools become available without cluttering context. Available: {}.",
        domains.join(", ")
    );
    vec![
        ToolDecl {
            name: "jac__use_toolkit".into(),
            description: toolkit_desc,
            parameters: json!({
                "type": "object",
                "properties": {
                    "domain": { "type": "string", "description": "Toolkit or MCP server name (e.g. 'pcb', 'sim', 'cad', or an MCP server name)." }
                },
                "required": ["domain"]
            }),
        },
        ToolDecl {
            name: "jac__screenshot".into(),
            description: "Capture the live desktop screen (native Wayland/X11 on Linux, CoreGraphics on macOS, Win32 GDI+OCR on Windows). Defaults to mode=\"ocr\" (attaches text OCR if available); pass mode=\"both\" or \"vision\" to save & inspect visual layout/graphics.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["ocr", "both", "vision"] }
                }
            }),
        },
        ToolDecl {
            name: "jac__desktop_observe".into(),
            description: "Inspect the live desktop for GUI automation: extracts the live accessibility tree (AT-SPI on Linux, AX on macOS, UIAutomation on Windows) + visible window list + Set-of-Mark [1][2][3] numbered screenshot so you can verify GUI windows or click by `elem_id`.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "window": { "type": "string", "description": "Optional window title substring to target (defaults to current foreground/desktop)." },
                    "include_som": { "type": "boolean", "description": "Default true: draw numbered [1][2][3] Set-of-Mark badges on the screenshot." },
                    "include_image": { "type": "boolean", "description": "Default true: attach the annotated screenshot to vision input (set false for text-only accessibility tree inspection)." }
                }
            }),
        },
        ToolDecl {
            name: "jac__desktop_act".into(),
            description: "Perform a native desktop GUI action (launch_app, focus_window, click, type_text, hotkey, scroll, wait) with automatic verification. Prefer `elem_id` from `jac__desktop_observe` over raw `x,y` pixels.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["click", "double_click", "right_click", "move", "drag", "scroll", "type_text", "hotkey", "focus_window", "launch_app", "wait"]
                    },
                    "elem_id": { "type": "integer", "description": "Set-of-Mark element ID from jac__desktop_observe (e.g. 12)." },
                    "x": { "type": "integer", "description": "Fallback screen X pixel coordinate (if elem_id omitted)." },
                    "y": { "type": "integer", "description": "Fallback screen Y pixel coordinate (if elem_id omitted)." },
                    "x2": { "type": "integer", "description": "Drag destination X pixel coordinate." },
                    "y2": { "type": "integer", "description": "Drag destination Y pixel coordinate." },
                    "text": { "type": "string", "description": "Unicode text to type (for type_text) or executable/URI (for launch_app)." },
                    "keys": { "type": "array", "items": { "type": "string" }, "description": "Key chord for hotkey, e.g. [\"ctrl\", \"s\"] or [\"alt\", \"tab\"]." },
                    "window": { "type": "string", "description": "Window title substring for focus_window." },
                    "amount": { "type": "integer", "description": "Scroll notches (negative = down, positive = up; default -3)." },
                    "ms": { "type": "integer", "description": "Milliseconds to wait (for wait, max 10000)." }
                },
                "required": ["action"]
            }),
        },
        ToolDecl {
            name: "jac__desktop_crop".into(),
            description: "Capture a 2x-zoomed high-detail screenshot crop of a screen region (x, y, w, h) to inspect tiny toolbar icons, small labels, or dense UI.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "w": { "type": "integer" },
                    "h": { "type": "integer" }
                },
                "required": ["x", "y", "w", "h"]
            }),
        },
        ToolDecl {
            name: "jac__ui_open_panel".into(),
            description: "Open a JAC panel tab (browser, projects, workflow, models, music, mcp, pcb, schematic, sim, cad, capture, stocks, neuro, zeldovich, vesuvius, setup, settings). By default opens split beside Chat so the user can keep chatting while watching the panel (e.g. 'browser' opens the live embedded Chrome pane right next to Chat). Also auto-loads that tab's toolkit.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "panel": { "type": "string" },
                    "split": { "type": "boolean", "description": "Default true: dock beside Chat on the right instead of covering Chat." }
                },
                "required": ["panel"]
            }),
        },
        ToolDecl {
            name: "jac__ui_close_panel".into(),
            description: "Close an open JAC panel tab (projects, workflow, models, music, mcp, pcb, schematic, sim, cad, capture, stocks, neuro, zeldovich, vesuvius, setup, settings). Use this instead of desktop screenshot/clicking to close JAC panes.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "panel": { "type": "string" }
                },
                "required": ["panel"]
            }),
        },
        ToolDecl {
            name: "jac__ui_open_file".into(),
            description: "Open a file from disk in JAC's VS Code-style code editor tab (or native PDF viewer if .pdf). Defaults to split beside Chat so the user can view/edit while talking.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute or workspace-relative file path." },
                    "split": { "type": "boolean", "description": "Default true: open beside Chat on the right." }
                },
                "required": ["path"]
            }),
        },
        ToolDecl {
            name: "jac__open_datasheet".into(),
            description: "Find a cached local PDF or auto-download the official Microchip datasheet (via ~/.mchp_packs/index.idx -> C:\\pp\\datasheets\\) and open it directly inside JAC's native PDF viewer tab beside Chat. Accepts a device part number (e.g. 'PIC32CM1216MC00048', 'ATSAMD21J18A', 'AVR128DA48') or local .pdf path.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "device_or_path": { "type": "string", "description": "Microchip MCU/part name or local PDF file path." },
                    "page": { "type": "integer", "description": "Optional 1-indexed page number to jump to." },
                    "split": { "type": "boolean", "description": "Default true: open beside Chat on the right." }
                },
                "required": ["device_or_path"]
            }),
        },
        ToolDecl {
            name: "jac__search_datasheet".into(),
            description: "Search full text inside a Microchip datasheet PDF (auto-resolving/downloading if needed) for electrical specs, sleep/standby currents, register maps, pinouts, or errata. Returns matching page numbers and text snippets, and optionally opens the top match in JAC's native PDF viewer.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "device_or_path": { "type": "string", "description": "Microchip MCU/part name or local PDF file path." },
                    "query": { "type": "string", "description": "Search query (e.g. 'Standby', 'ADC', 'SERCOM', 'Electrical Characteristics')." },
                    "open_first_hit": { "type": "boolean", "description": "Default true: open the PDF beside Chat and jump to the first matching page." }
                },
                "required": ["device_or_path", "query"]
            }),
        },
        ToolDecl {
            name: "jac__find_microchip_part".into(),
            description: "Parametric & lowest-power search across all ~3,790 Microchip MCUs & MPUs indexed from ~/.mchp_packs/index.idx (ARM Cortex-M0+/M23/M4/M33/M7, AVR, PIC16/18/24/32, dsPIC, Wireless LoRa/BLE). Ranks by lowest power (Active µA/MHz, Sleep µA, Deep Sleep nA) by default and flags parts with live boards in JAC's 90-board Renode simulator.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Free-text filter (e.g. 'Cortex-M0+', 'SAML21', 'PIC16LF', 'LoRa', '5V', 'touch')." },
                    "arch_group": { "type": "string", "description": "Optional architecture filter: 'ARM', 'AVR', 'PIC8', 'PIC16', 'dsPIC', 'PIC32 MIPS', 'Wireless', 'Linux MPU'." },
                    "min_flash_kb": { "type": "integer", "description": "Minimum Flash size in KB." },
                    "min_sram_kb": { "type": "integer", "description": "Minimum SRAM size in KB." },
                    "min_pins": { "type": "integer", "description": "Minimum package pin count." },
                    "max_pins": { "type": "integer", "description": "Maximum package pin count." },
                    "peripherals": { "type": "array", "items": { "type": "string" }, "description": "Required peripheral keywords (e.g. ['adc', 'usb', 'can', 'dma', 'touch', 'lcd'])." },
                    "sort_by": { "type": "string", "enum": ["lowest_power", "flash", "speed", "name"], "description": "Default 'lowest_power'." },
                    "only_sim_ready": { "type": "boolean", "description": "If true, only return parts with a live simulated dev board in JAC's Renode Simulator." },
                    "only_ultra_low_power": { "type": "boolean", "description": "If true, restrict to picoPower / nanoWatt XLP devices (<=1.25 µA sleep)." },
                    "limit": { "type": "integer", "description": "Max rows to return (default 12)." }
                }
            }),
        },
        ToolDecl {
            name: "jac__compare_microchip_power".into(),
            description: "Given a reference Microchip MCU (e.g. 'ATSAMD21G18A', 'PIC16F18446', 'PIC32CM1216MC00048', 'ATmega328P', 'PIC32MX'), automatically finds the lowest-power drop-in LF/XLP twins and lower-power family migration options across Microchip's portfolio with Active µA/MHz, Sleep µA, Deep Sleep nA, % sleep savings, Microchip dev kits, JAC Renode sim readiness, and datasheet links.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "device": { "type": "string", "description": "Reference Microchip part number (e.g. 'SAMD21G18A', 'PIC16F18446', 'AVR128DB48')." },
                    "max_alternatives": { "type": "integer", "description": "Max lower-power alternatives to compare (default 6)." }
                },
                "required": ["device"]
            }),
        },
        ToolDecl {
            name: "jac__power_budget".into(),
            description: "Calculate estimated battery life (hours/days/months/years), average current (µA), and Active vs Sleep % breakdown for one or more Microchip MCUs under a real duty cycle & battery (CR2032, CR2450, 2xAA, 2xAAA, LiPo 500mAh, 18650, ER14505 Li-SOCl2, or custom mAh). Can automatically include lower-power Microchip alternatives for a baseline device.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "devices": { "type": "array", "items": { "type": "string" }, "description": "Microchip MCU names to evaluate (e.g. ['ATSAMD21G18A', 'ATSAML21E18B', 'PIC16LF18446'])." },
                    "include_lower_power_alternatives": { "type": "boolean", "description": "If true (default when 1 device given), auto-compare against the top lower-power Microchip alternatives." },
                    "battery": { "type": "string", "description": "Battery preset: 'cr2032' (default), 'cr2450', '2xaaa', '2xaa', 'lipo500', '18650', 'er14505'." },
                    "battery_mah": { "type": "number", "description": "Optional custom battery capacity in mAh (overrides preset capacity)." },
                    "active_mhz": { "type": "number", "description": "CPU clock in MHz while awake (default 12.0)." },
                    "active_ms": { "type": "number", "description": "Awake burst duration in milliseconds per cycle (default 5.0)." },
                    "period_s": { "type": "number", "description": "Wake period in seconds (default 10.0)." },
                    "sleep_mode": { "type": "string", "enum": ["standby", "deep_sleep"], "description": "Sleep mode between wakes (default 'standby')." },
                    "external_active_ma": { "type": "number", "description": "Extra sensor/radio/LED current in mA during wake burst (default 0.0)." },
                    "external_sleep_ua": { "type": "number", "description": "Extra external quiescent current in µA during sleep (default 0.0)." }
                },
                "required": ["devices"]
            }),
        },
        ToolDecl {
            name: "jac__inspect_silicon".into(),
            description: "Read official Microchip DFP silicon XML (.atdf / .PIC from installed packs) for zero-hallucination Memory Map, exact on-chip Peripheral Counts & Base Addresses, Package Pinout & Pinmux table, or Peripheral Register & Bitfield Maps (exact hex offsets, reset values, bit ranges [hi:lo], masks). Use this before writing bare-metal firmware or answering pinout/register questions!".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "device": { "type": "string", "description": "Microchip MCU name (e.g. 'ATSAML21E18B', 'PIC32CM1216MC00048', 'PIC16LF18446', 'AVR128DB48')." },
                    "section": { "type": "string", "enum": ["summary", "pinout", "registers"], "description": "What to inspect: 'summary' (memory + peripheral counts + base addrs), 'pinout' (pin # -> pad -> mux functions), or 'registers' (exact registers & bitfields)." },
                    "filter": { "type": "string", "description": "Optional filter: for 'pinout', pad or function like 'PA04', 'SERCOM', 'ADC', 'CAN'; for 'registers', module or register/bitfield name like 'PM', 'STDBYCFG', 'SUPC', 'ADC', 'SERCOM', 'ADCON0'." }
                },
                "required": ["device"]
            }),
        },
        ToolDecl {
            name: "jac__find_silicon_by_peripherals".into(),
            description: "Find the lowest-power Microchip MCUs whose actual installed .atdf / .PIC silicon files verify exact on-chip peripheral counts (e.g. ['SERCOM:4', 'ADC:1', 'DAC:1'], ['CAN:2', 'ADC:1'], ['OPAMP', 'ADC'], ['USB', 'AES']).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "peripherals": { "type": "array", "items": { "type": "string" }, "description": "Required silicon modules with optional ':count' (e.g. ['SERCOM:4', 'ADC:1', 'OPAMP'])." },
                    "arch_group": { "type": "string", "description": "Optional architecture filter: 'ARM', 'AVR', 'PIC8', 'PIC16', 'dsPIC', 'PIC32 MIPS', 'Wireless'." },
                    "min_flash_kb": { "type": "integer", "description": "Optional minimum Flash in KB." },
                    "max_pins": { "type": "integer", "description": "Optional maximum package pin count." },
                    "limit": { "type": "integer", "description": "Max verified devices to return (default 10)." }
                },
                "required": ["peripherals"]
            }),
        },
        ToolDecl {
            name: "jac__drop_mcu_to_pcb".into(),
            description: "Auto-drop a chosen Microchip MCU (e.g. 'ATSAML21E18B', 'PIC16LF18446', 'AVR128DB48') into JAC's live KiCad Schematic & PCB workspace with decoupling caps (100nF + 4.7uF), reset pull-up, status LED + 330R, architecture-correct debug header (SWD/UPDI/ICSP), USB-C power, net wiring, auto-placement, and auto-routing — then open the PCB tab beside Chat.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "device": { "type": "string", "description": "Microchip MCU part name (e.g. 'ATSAML21E18B', 'PIC16LF18446', 'AVR128DB48')." },
                    "reset_board": { "type": "boolean", "description": "Default true: start a fresh schematic/PCB before dropping the MCU starter circuit." },
                    "auto_route": { "type": "boolean", "description": "Default true: auto-place and auto-route PCB traces." },
                    "open_view": { "type": "string", "enum": ["pcb", "schematic", "none"], "description": "Default 'pcb': dock PCB or Schematic beside Chat." }
                },
                "required": ["device"]
            }),
        },
        ToolDecl {
            name: "jac__simulate_any_chip".into(),
            description: "On-demand Any-Chip Synthesizer: take ANY of the 3,714 locally installed Microchip MCUs (ARM SAM/PIC32C, AVR8X/ATmega/ATtiny, PIC16F1xxxx, PIC18F Q/K, PIC24F/dsPIC33CK, PIC32M MIPS), synthesize its Renode device descriptor and bare-IC package on the fly if not already built, hot-load it into the live Renode simulator (:8080), and open the Simulator panel beside Chat.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "device": { "type": "string", "description": "Microchip MCU part number (e.g. 'ATSAMD21G16B', 'PIC16F18346', 'AVR32DB28', 'ATtiny806', 'PIC32MX170F256B')." },
                    "package": { "type": "string", "description": "Optional preferred IC package (e.g. 'TQFP48', 'QFN32', 'PDIP28', 'SOIC8')." },
                    "open_sim": { "type": "boolean", "description": "Default true: open the Simulator tab beside Chat." }
                },
                "required": ["device"]
            }),
        },
        ToolDecl {
            name: "jac__ui_set_editor_theme".into(),
            description: "Switch JAC's VS Code code-editor color scheme (Tokyo Night, Catppuccin Mocha, One Dark Pro, Dracula, GitHub Dark, Monokai Pro, Nord, GitHub Light).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "scheme": { "type": "string" }
                },
                "required": ["scheme"]
            }),
        },
        ToolDecl {
            name: "jac__read_file".into(),
            description: "Read a UTF-8 text file from disk.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }),
        },
        ToolDecl {
            name: "jac__write_file".into(),
            description: "Write UTF-8 text to a file on disk (automatically opens/updates code files in JAC's split Code Editor beside Chat). Always pass `path` FIRST (must be a file path, not a directory), then `content`.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "path": { "type": "string", "description": "Target file path (pass first; never a directory)." }, "content": { "type": "string" } },
                "required": ["path", "content"]
            }),
        },
        ToolDecl {
            name: "jac__edit_file".into(),
            description: "Surgically replace an exact `old_text` snippet with `new_text` in an existing UTF-8 file (never use `sed -i` for code edits; automatically refreshes JAC's split Code Editor). Pass `path` first.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "old_text": { "type": "string", "description": "Exact existing snippet to replace (include a few surrounding lines so it is unique)." },
                    "new_text": { "type": "string", "description": "Drop-in replacement snippet." },
                    "replace_all": { "type": "boolean", "description": "Optional (default false): replace every occurrence of old_text." }
                },
                "required": ["path", "old_text", "new_text"]
            }),
        },
        ToolDecl {
            name: "jac__list_dir".into(),
            description: "List entries in a directory.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "path": { "type": "string" } }
            }),
        },
        ToolDecl {
            name: "jac__grep".into(),
            description: "Fast native regex/literal search across workspace text & code files (auto-skips .git, target, node_modules, venvs, and binaries). Returns `path:line: content`.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Regex or literal text pattern to search for." },
                    "path": { "type": "string", "description": "Optional subdirectory or single file path (relative to workspace or absolute)." },
                    "glob": { "type": "string", "description": "Optional filename glob filter (e.g. '*.rs', '*.{c,h}', 'Cargo.toml')." },
                    "case_insensitive": { "type": "boolean", "description": "Default false." },
                    "literal": { "type": "boolean", "description": "Default false: set true to match exact literal characters instead of regex." },
                    "max_results": { "type": "integer", "description": "Max matching lines to return (default 60, max 200)." }
                },
                "required": ["pattern"]
            }),
        },
        ToolDecl {
            name: "jac__web_search".into(),
            description: "Search the live web for documentation, papers, repos, news, part numbers, or APIs. Returns top ranked titles, URLs, and snippets.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Web search query." },
                    "max_results": { "type": "integer", "description": "Number of results to return (default 8, max 15)." }
                },
                "required": ["query"]
            }),
        },
        ToolDecl {
            name: "jac__fetch_url".into(),
            description: "Fetch an http(s) URL and extract clean readable Markdown/text or pretty-printed JSON (strips scripts/styles/nav chrome; zero browser tab overhead).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "HTTP or HTTPS URL to read." },
                    "max_chars": { "type": "integer", "description": "Max characters of cleaned text to return (default 12000, max 40000)." }
                },
                "required": ["url"]
            }),
        },
        ToolDecl {
            name: "jac__run_shell".into(),
            description: "Run a shell command (PowerShell on Windows, zsh/sh on macOS/Linux) in the active workspace directory. Optionally set timeout_sec (default 60, max 300).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "timeout_sec": { "type": "integer", "description": "Optional timeout in seconds (default 60, clamped 5..300)." }
                },
                "required": ["command"]
            }),
        },
        ToolDecl {
            name: "jac__recall".into(),
            description: "Tokenized BM25 search across past JAC conversations (titles, messages, and tool results).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Keywords or phrase to recall from past conversations." },
                    "max_hits": { "type": "integer", "description": "Max ranked snippets to return (default 10, max 25)." }
                },
                "required": ["query"]
            }),
        },
    ]
}

fn sim_toolkit_tools() -> Vec<ToolDecl> {
    vec![ToolDecl {
        name: "jac__sim_control".into(),
        description: "Directly control JAC's Renode Simulator UI: switch boards across 90 Microchip kits & 38 mikroBUS Clicks (by ID or name like 'SAM D21 Xplained Pro' / 'ev15n46a'), open the visual Board Picker, switch view mode (bench/code/split/trace), load C code into Code Studio, select a starter sketch, or compile & hot-flash with arm-none-eabi-gcc.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["select_board", "open_board_picker", "set_view", "set_code", "build_flash", "select_sketch"]
                },
                "arg": {
                    "type": "string",
                    "description": "Board name/ID (for select_board), view mode 'bench'|'code'|'split'|'trace' (for set_view), or sketch ID 'blinky'|'breadboard_d13'|'morse_beacon'|'telemetry' (for select_sketch)."
                },
                "code": {
                    "type": "string",
                    "description": "C firmware source code to load into Code Studio (for set_code, or combined with build_flash to write + compile + flash in one step)."
                }
            },
            "required": ["action"]
        }),
    }]
}

fn pcb_toolkit_tools() -> Vec<ToolDecl> {
    vec![
        ToolDecl {
            name: "jac__pcb_state".into(),
            description: "Get the current PCB/schematic summary (components, nets, available library parts), or pass reset=true to start a fresh board.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "reset": { "type": "boolean", "description": "If true, clear the current schematic/PCB before returning state." }
                }
            }),
        },
        ToolDecl {
            name: "jac__pcb_search_library".into(),
            description: "Search the ENTIRE locally installed KiCad 8/9/10 symbol & footprint library (~22,000+ real parts: STM32, RP2040, BMP280, BME280, TPS62130, MCP2515, MPU6050, op-amps, MOSFETs, connectors, etc.) and return exact 'Library:Symbol' IDs and footprints that can be used directly in jac__pcb_build_circuit or jac__pcb_add_kicad_symbol.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Part or keyword to search (e.g. 'BMP280', 'RP2040', 'STM32F405', 'AMS1117', 'CAN')." },
                    "kind": { "type": "string", "enum": ["symbol", "footprint", "both"], "description": "Default 'symbol'." },
                    "limit": { "type": "integer", "description": "Max matches (default 15, max 50)." }
                },
                "required": ["query"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_add_kicad_symbol".into(),
            description: "Load ANY real part from the local KiCad 8/9/10 library by 'Library:Symbol' ID (e.g. 'Sensor_Pressure:BMP280', 'Regulator_Linear:AMS1117-3.3') with its real KiCad footprint & 3D STEP model, place it on the schematic & PCB, and return its ref and full pin map.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "lib_id": { "type": "string", "description": "Exact KiCad 'Library:Symbol' ID from jac__pcb_search_library." },
                    "ref": { "type": "string", "description": "Optional explicit ref designator (e.g. 'U3')." },
                    "value": { "type": "string" },
                    "footprint": { "type": "string", "description": "Optional 'PrettyLib:Footprint' override." }
                },
                "required": ["lib_id"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_placement_audit".into(),
            description: "Run Backplane-grade EE placement quality audit: HPWL wirelength (mm), airwire crossings, wrong-way-round passives ('GROUND PAD FACES PIN'), decoupling cap gaps to IC power pins, courtyard overlaps, and RF antenna keepout clearance. Optionally pass optimize=true to run pin-side rotation + local-search optimization first.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "optimize": { "type": "boolean", "description": "If true, run pin-side rotation + local-search placement optimizer before auditing (default false)." }
                }
            }),
        },
        ToolDecl {
            name: "jac__pcb_place_near_pin".into(),
            description: "Backplane-style surgical placement: move a component (e.g. 'C3') right beside a specific anchor IC pin (e.g. anchor='U1', pin='2') within `within_mm`, auto-choosing the rotation where the shared-net pad faces the pin with 0 courtyard overlap, then optionally re-routing touched nets and returning the live KiCad DRC diff.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "comp": { "type": "string", "description": "Component ref to move (e.g. 'C3')." },
                    "anchor": { "type": "string", "description": "Anchor IC ref (e.g. 'U1')." },
                    "pin": { "type": "string", "description": "Anchor pin number or name (e.g. '2' or '3V3')." },
                    "within_mm": { "type": "number", "description": "Target search radius in mm (default 3.5)." },
                    "reroute": { "type": "boolean", "description": "Rip up and re-route nets touched by this part after moving (default true)." }
                },
                "required": ["comp", "anchor", "pin"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_route_nets".into(),
            description: "Backplane-style surgical 45-degree octilinear router: rip up (optional) and route ONLY the specified nets or component refs (e.g. ['3V3', 'PROBE'] or ['R3']) against all existing copper, keeping B.Cu ground plane intact, and return per-net length/vias/layers + incremental KiCad DRC diff.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "nets": { "type": "array", "items": { "type": "string" }, "description": "Net names or component refs to route." },
                    "width_mm": { "type": "number", "description": "Optional trace width override in mm." },
                    "ripup": { "type": "boolean", "description": "Rip up old tracks on these nets first (default true)." },
                    "run_drc": { "type": "boolean", "description": "Return before/after KiCad DRC diff (default true)." }
                },
                "required": ["nets"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_ripup_nets".into(),
            description: "Surgically remove copper tracks and vias ONLY on the specified nets (or ['*'] for all) without touching any other routed net.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "nets": { "type": "array", "items": { "type": "string" }, "description": "Net names to rip up (or ['*'])." }
                },
                "required": ["nets"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_set_fab_profile".into(),
            description: "Apply a manufacturer fab capability profile ('jlcpcb', 'jlcpcb_4layer', 'pcbway', 'oshpark') and optional rounded board corner radius in mm (default 2.5 mm) to KiCad DRC rules and export.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "fab": { "type": "string", "enum": ["jlcpcb", "jlcpcb_4layer", "pcbway", "oshpark"], "description": "Fab house preset." },
                    "corner_radius_mm": { "type": "number", "description": "Rounded board outline corner radius in mm (default 2.5)." }
                }
            }),
        },
        ToolDecl {
            name: "jac__pcb_set_board_constraints".into(),
            description: "Lock explicit board dimensions (width_mm, height_mm), rounded corner radius, edge-connector locks (e.g. {'J1': 'bottom'}), and F.SilkS board title/revision stamp.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "width_mm": { "type": "number", "description": "Minimum board width in mm." },
                    "height_mm": { "type": "number", "description": "Minimum board height in mm." },
                    "corner_radius_mm": { "type": "number", "description": "Board corner radius in mm (default 2.5)." },
                    "edge_locks": { "type": "object", "description": "Map of ref -> edge ('top'|'bottom'|'left'|'right')." },
                    "title": { "type": "string", "description": "F.SilkS board title text." },
                    "revision": { "type": "string", "description": "Board revision string (e.g. 'Rev 1.0')." }
                }
            }),
        },
        ToolDecl {
            name: "jac__pcb_set_diff_pair".into(),
            description: "Register an impedance-controlled differential pair (e.g. USB_DP/USB_DN @ 90 ohm, CAN_H/CAN_L @ 120 ohm) for coupled 45-deg routing + automatic serpentine length matching in jac-router.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pos_net": { "type": "string", "description": "Positive net name (e.g. 'USB_DP')." },
                    "neg_net": { "type": "string", "description": "Negative net name (e.g. 'USB_DN')." },
                    "target_ohm": { "type": "number", "description": "Target differential impedance in ohms (default 90.0)." },
                    "max_skew_mm": { "type": "number", "description": "Max length skew tolerance in mm (default 0.5)." },
                    "name": { "type": "string", "description": "Optional pair label (e.g. 'USB_90R')." }
                },
                "required": ["pos_net", "neg_net"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_add_fiducials".into(),
            description: "Place 3 asymmetric SMT optical registration fiducials (Fiducial_1mm_Mask2mm) in board corners clear of holes/keepouts for JLCPCB pick-and-place assembly.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "count": { "type": "integer", "description": "Number of fiducials (default 3)." },
                    "inset_mm": { "type": "number", "description": "Inset from board edge in mm (default 4.2)." }
                }
            }),
        },
        ToolDecl {
            name: "jac__pcb_lookup_lcsc_part".into(),
            description: "Search JLCPCB Basic Parts catalog ($0 extended reel fee!) and optional live LCSC stock/pricing by keyword, value, or C-number.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Part value, name, or LCSC C-number (e.g. '10k', 'AMS1117', 'USBLC6')." },
                    "prefer_basic": { "type": "boolean", "description": "Rank JLCPCB Basic parts first (default true)." },
                    "live": { "type": "boolean", "description": "Also query live JLCPCB/LCSC search API (default false)." }
                },
                "required": ["query"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_run_kicad_erc".into(),
            description: "Export the schematic to real KiCad 9 .kicad_sch (with embedded lib_symbols and no_connect flags) and run real kicad-cli sch erc --format json.".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
        ToolDecl {
            name: "jac__pcb_ee_sanity_check".into(),
            description: "Run Senior-EE pre-layout electrical math & sanity audit: buck/boost FB divider Vout math vs rail, LED forward current (mA), USB-C dual 5.1k CC1/CC2 pull-downs, I2C pull-up range, IC decoupling coverage, and 5V->3.3V GPIO overvoltage hazards.".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
        ToolDecl {
            name: "jac__pcb_flip_component".into(),
            description: "Flip a component between F.Cu (top) and B.Cu (bottom) for double-sided SMT placement (mirrors pads and routes cleanly on B.Cu).".into(),
            parameters: json!({
                "type": "object",
                "properties": { "comp": { "type": "string", "description": "Component ref (e.g. 'C3')." } },
                "required": ["comp"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_add_split_zone".into(),
            description: "Create two isolated split copper planes (e.g. DGND and AGND) on a copper layer separated by an isolation gap.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "net_a": { "type": "string", "description": "First plane net (default 'DGND')." },
                    "net_b": { "type": "string", "description": "Second plane net (default 'AGND')." },
                    "split_axis": { "type": "string", "enum": ["x", "y"], "description": "Split axis (default 'y')." },
                    "split_frac": { "type": "number", "description": "Split fraction 0.15..0.85 (default 0.55)." },
                    "gap_mm": { "type": "number", "description": "Isolation moat gap in mm (default 0.5)." },
                    "layer": { "type": "integer", "description": "Layer ID (1=B.Cu, 2=In1.Cu, 3=In2.Cu)." }
                }
            }),
        },
        ToolDecl {
            name: "jac__pcb_add_board_cutout".into(),
            description: "Add an internal Edge.Cuts rectangular cutout or slot (mm relative to board top-left).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "x_mm": { "type": "number" }, "y_mm": { "type": "number" },
                    "w_mm": { "type": "number" }, "h_mm": { "type": "number" }
                },
                "required": ["x_mm", "y_mm", "w_mm", "h_mm"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_shove_move".into(),
            description: "Interactive push-and-shove move: move a component to (x_mm, y_mm) and surgically shove & reroute ONLY colliding tracks in <40ms via Rust jac-router while preserving untouched copper.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "comp": { "type": "string", "description": "Component ref (e.g. 'R3')." },
                    "x_mm": { "type": "number" }, "y_mm": { "type": "number" }
                },
                "required": ["comp", "x_mm", "y_mm"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_sync_kicad_live".into(),
            description: "Live two-way KiCad sync: 'push' JAC board to an open .kicad_pcb, 'pull' manual KiCad edits back into JAC, or 'auto' mtime-checked sync.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Optional .kicad_pcb file path." },
                    "direction": { "type": "string", "enum": ["auto", "push", "pull"], "description": "Sync direction (default 'auto')." }
                }
            }),
        },
        ToolDecl {
            name: "jac__pcb_build_circuit".into(),
            description: "Build or extend an entire schematic & PCB in ONE batch call: add multiple components (built-ins OR ANY local KiCad 'Library:Symbol' ID from jac__pcb_search_library!) and connect all wires/nets at once (supporting pin numbers OR KiCad pin names like 'U3.SCK', 'U3.VDD'), plus Senior-EE auto-layout (MCU/LDO/buck hot-loop/crystal/inline ESD/USB-C), optional 2L or 4L stackup, M2/M3 mounting holes, 3x SMT fiducials, differential pairs, copper pours, and compiled Rust N-layer PathFinder autorouting. STRONGLY preferred over calling add_component / add_wire one by one! Built-in types & pins: esp32 [3V3, EN, GPIO0, GPIO1, GPIO2, GPIO4, GPIO5, GPIO6, GPIO7, GND, TX, RX, USB_D+, USB_D-], ldo_3v3 (AMS1117-3.3 SOT-223) [VIN, GND, VOUT], usb_c [VBUS, GND, CC1, CC2, D+, D-], resistor [1, 2], capacitor [1, 2], cap_polar [+, -], inductor [1, 2], led [A, K], diode [A, K], npn [B, C, E], pnp [B, C, E], connector_2pin [1, 2], button [1, 2], pot [1, 2, 3], mounting_hole_m3, mounting_hole_m2, 555 [GND, TRIG, OUT, RESET, CTRL, THRES, DISCH, VCC], ic_generic [1..6], vcc/gnd/3v3 [1].".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "reset": { "type": "boolean", "description": "If true, clear the board before building (default false)." },
                    "stackup_layers": { "type": "integer", "enum": [2, 4], "description": "Copper stackup: 2 (F.Cu/B.Cu) or 4 (F.Cu / In1.Cu GND / In2.Cu 3V3 / B.Cu)." },
                    "board_constraints": {
                        "type": "object",
                        "description": "Optional mechanical constraints: {width_mm, height_mm, corner_radius_mm, edge_locks, title, revision}."
                    },
                    "diff_pairs": {
                        "type": "array",
                        "description": "Optional impedance-controlled differential pairs: [{name, pos_net, neg_net, target_ohm, max_skew_mm}].",
                        "items": { "type": "object" }
                    },
                    "components": {
                        "type": "array",
                        "description": "Components to place. Each entry: {type (built-in or KiCad 'Library:Symbol'), ref (optional e.g. 'U1'/'R1'), value, footprint, lcsc}.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "type": { "type": "string" },
                                "ref": { "type": "string" },
                                "value": { "type": "string" },
                                "footprint": { "type": "string" },
                                "lcsc": { "type": "string" }
                            },
                            "required": ["type"]
                        }
                    },
                    "wires": {
                        "type": "array",
                        "description": "Nets/wires to connect. Each entry: {from_comp, from_pin, to_comp, to_pin, net} (or shorthand from='U1.3V3', to='C1.1', net='3V3').",
                        "items": {
                            "type": "object",
                            "properties": {
                                "from_comp": { "type": "string" },
                                "from_pin": { "type": "string" },
                                "to_comp": { "type": "string" },
                                "to_pin": { "type": "string" },
                                "from": { "type": "string" },
                                "to": { "type": "string" },
                                "net": { "type": "string" }
                            }
                        }
                    },
                    "auto_layout": { "type": "boolean", "description": "Auto-place schematic + PCB with Senior-EE v8 optimizer (default true)." },
                    "mounting_holes": { "type": "string", "enum": ["M2", "M3"], "description": "Optional: add 4 corner M2 or M3 mounting holes clear of components & RF keepouts." },
                    "fiducials": { "type": "boolean", "description": "Add 3 asymmetric SMT fiducial markers in board corners (default false)." },
                    "double_sided": { "type": "boolean", "description": "Flip small SMD decoupling caps onto B.Cu beneath ICs for high-density double-sided SMT (default false)." },
                    "sw_pour": { "type": "boolean", "description": "Auto-generate wide high-current F.Cu copper pour on buck/boost SW nodes (default true)." },
                    "add_gnd_pour": { "type": "boolean", "description": "Add GND copper pour plane (B.Cu on 2L, In1.Cu+In2.Cu on 4L; default false)." },
                    "auto_route": { "type": "boolean", "description": "Run compiled Rust N-layer PathFinder + Diff-Pair autorouter after placement (default false)." }
                },
                "required": ["components"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_add_component".into(),
            description: "Place a single component on the schematic & PCB and return its ref and exact pin names. For multi-part circuits, prefer jac__pcb_build_circuit! Built-in types: resistor, capacitor, cap_polar, inductor, led, diode, npn, pnp, ic_generic, 555, esp32, ldo_3v3, connector_2pin, button, pot, usb_c, vcc, gnd, 3v3.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "type": { "type": "string" },
                    "ref": { "type": "string", "description": "Optional explicit ref designator (e.g. 'U2', 'R1')." },
                    "value": { "type": "string" },
                    "footprint": { "type": "string" },
                    "lcsc": { "type": "string" },
                    "x": { "type": "number" },
                    "y": { "type": "number" },
                    "rotation": { "type": "number" }
                },
                "required": ["type"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_add_wire".into(),
            description: "Connect two component pins with a schematic wire & net (e.g. from_comp=\"U1\", from_pin=\"GPIO0\", to_comp=\"R1\", to_pin=\"1\", net=\"LED_DRV\").".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "from_comp": { "type": "string" },
                    "from_pin": { "type": "string" },
                    "to_comp": { "type": "string" },
                    "to_pin": { "type": "string" },
                    "net": { "type": "string" }
                },
                "required": ["from_comp", "from_pin", "to_comp", "to_pin"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_remove_component".into(),
            description: "Remove a component and its net connections by ref designator (e.g. \"R1\") or item id.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_auto_layout".into(),
            description: "Connectivity-aware auto-placement for the schematic, PCB, or both (default \"both\").".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "view": { "type": "string", "enum": ["both", "schematic", "pcb"] }
                }
            }),
        },
        ToolDecl {
            name: "jac__pcb_auto_route".into(),
            description: "Run the 2-layer (F.Cu + B.Cu + automatic vias) obstacle-aware A* PCB autorouter across all nets using real KiCad footprint pads and keepouts.".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
        ToolDecl {
            name: "jac__pcb_add_zone".into(),
            description: "Add a copper pour plane covering the board (defaults to a GND plane on B.Cu, layer=1; use layer=0 for F.Cu).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "net": { "type": "string" },
                    "layer": { "type": "integer", "enum": [0, 1] }
                }
            }),
        },
        ToolDecl {
            name: "jac__pcb_rules".into(),
            description: "Query JAC's 30-rule EE PCB Design Knowledge Base (power, mcu, usb) for quantified layout constraints, good/bad examples, and verification checks before designing or reviewing a board.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "scene": { "type": "string", "enum": ["all", "power", "mcu", "usb"], "description": "Rule domain (default 'all')." },
                    "query": { "type": "string", "description": "Optional keywords (e.g. 'decoupling ldo usb cc crystal esd')." },
                    "priority": { "type": "string", "enum": ["high", "medium", "low"] },
                    "limit": { "type": "integer", "description": "Max rules to return (default 12, max 30)." }
                }
            }),
        },
        ToolDecl {
            name: "jac__pcb_audit".into(),
            description: "Run deterministic EE/DFM geometry audit on the live PCB (:5051) against the PCB knowledge base: decoupling cap distance to IC VDD pins, power trace widths, USB D+/D- length skew, USB-C dual CC1/CC2 pull-downs, crystal proximity, and GND pour presence.".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
        ToolDecl {
            name: "jac__pcb_erc".into(),
            description: "Run Electrical Rules Check (ERC) on the schematic to find unconnected pins, duplicate refs, output conflicts, and unpowered rails.".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
        ToolDecl {
            name: "jac__pcb_kicad_drc".into(),
            description: "Export the board to .kicad_pcb and run real local KiCad CLI DRC, returning exact error/warning/unconnected counts and violation details.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Optional output .kicad_pcb path." }
                }
            }),
        },
        ToolDecl {
            name: "jac__pcb_view_3d".into(),
            description: "Toggle JAC's interactive 3D PCB board viewport on/off and optionally pick a camera angle (iso, top, bottom, edge).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "enabled": { "type": "boolean", "description": "True for 3D board view, false for 2D copper editor (default true)." },
                    "side": { "type": "string", "enum": ["iso", "top", "bottom", "edge"], "description": "Camera preset (default iso)." }
                }
            }),
        },
        ToolDecl {
            name: "jac__pcb_export".into(),
            description: "Export PCB artifacts: format=\"pcb\" (.kicad_pcb + .kicad_pro + .kicad_dru), \"schematic\" (.kicad_sch), \"bom\" (JLCPCB CSV with LCSC #s), or \"render\" (KiCad 3D PNG preview).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "format": { "type": "string", "enum": ["pcb", "schematic", "bom", "render"] },
                    "path": { "type": "string" },
                    "side": { "type": "string", "enum": ["top", "bottom"] }
                },
                "required": ["format"]
            }),
        },
        ToolDecl {
            name: "jac__sim_bench_to_pcb".into(),
            description: "Import the live Renode bare-chip bench system (:8080/api/project + /api/bench) into JAC's KiCad 10 Schematic & PCB server (:5051) with exact real KiCad 10 footprints (TQFP/QFN/DIP/SOIC/0402/0603/tactile/pot), wire all nets, auto-place, pour B.Cu GND, 2-layer A* route, and run KiCad CLI DRC.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "sim_url": { "type": "string", "description": "Optional Renode pp_web URL (default http://127.0.0.1:8080)." },
                    "auto_route": { "type": "boolean", "description": "Run 2-layer A* autorouter (default true)." },
                    "add_gnd_pour": { "type": "boolean", "description": "Add B.Cu GND copper pour (default true)." },
                    "run_drc": { "type": "boolean", "description": "Run real KiCad CLI DRC after routing (default true)." }
                }
            }),
        },
        ToolDecl {
            name: "jac__verify_pcb_copper_in_sim".into(),
            description: "Extract real 2-layer copper connectivity (tracks, vias, zones, pads) from the routed KiCad PCB on :5051, detect OPENS and SHORTS, and optionally push those exact real-world copper faults into the live Renode simulation (:8080) or restore the ideal bench.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "apply_to_sim": { "type": "boolean", "description": "Push detected copper opens/shorts into live Renode :8080 (default true)." },
                    "restore_sim": { "type": "boolean", "description": "Restore original ideal bench wires and clear injected copper faults in Renode (default false)." },
                    "sim_url": { "type": "string", "description": "Optional Renode pp_web URL (default http://127.0.0.1:8080)." }
                }
            }),
        },
        ToolDecl {
            name: "jac__pcb_import_kicad".into(),
            description: "Import any real KiCad 8/9/10 .kicad_pcb file (footprints, pads, nets, F.Cu/B.Cu tracks, vias, zones) directly into JAC's live PCB studio, DRC, and 3D viewer.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute path to a .kicad_pcb file." }
                },
                "required": ["path"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_checkpoint".into(),
            description: "Manage PCB design checkpoints: action=\"save\" (create labeled snapshot), \"list\" (list checkpoints), \"diff\" (component & copper track diff vs checkpoint id), or \"restore\" (roll back to checkpoint id).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["save", "list", "diff", "restore"] },
                    "label": { "type": "string" },
                    "id": { "type": "integer" }
                },
                "required": ["action"]
            }),
        },
        ToolDecl {
            name: "jac__pcb_fab_pack".into(),
            description: "Switch 2L/4L stackup (optional layers=2|4) and export a complete ready-to-upload JLCPCB/PCBWay manufacturing pack via KiCad 10 CLI: Gerbers, Excellon drill files, Pick-and-Place CPL CSV, BOM CSV, and gerbers_jlcpcb.zip.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "layers": { "type": "integer", "enum": [2, 4] },
                    "out_dir": { "type": "string" }
                }
            }),
        },
        ToolDecl {
            name: "jac__pcb_enclosure_check".into(),
            description: "Run 3D ECAD/MCAD mechanical enclosure fit-check against real KiCad 10 STEP component bounding boxes: load an .stl/.obj/.glb/.step file via path, or generate a parametric snap-fit enclosure box via inner_height_mm.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "inner_height_mm": { "type": "number" }
                }
            }),
        },
    ]
}

const PCB_SERVER_URL: &str = "http://127.0.0.1:5051";

fn find_pcb_tools_script() -> Option<PathBuf> {
    let mut cands = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().take(6) {
            cands.push(anc.join("server").join("pcb_tools.py"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors().take(4) {
            cands.push(anc.join("server").join("pcb_tools.py"));
        }
    }
    // Compile-time crate parent fallback (<jac>/jac-rs/crates/jac-core -> <jac>/server/pcb_tools.py)
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for anc in manifest_dir.ancestors().take(5) {
        cands.push(anc.join("server").join("pcb_tools.py"));
    }
    cands.into_iter().find(|p| p.is_file())
}

async fn ensure_pcb_server(http: &reqwest::Client) -> Result<()> {
    let health = format!("{PCB_SERVER_URL}/health");
    if http
        .get(&health)
        .timeout(Duration::from_millis(800))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false)
    {
        return Ok(());
    }
    let script = find_pcb_tools_script()
        .ok_or_else(|| anyhow!("PCB server :5051 is offline and server/pcb_tools.py was not found"))?;
    let py_cmd = if cfg!(windows) { "python" } else { "python3" };
    let mut cmd = std::process::Command::new(py_cmd);
    cmd.arg(&script)
        .arg("5051")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let proc = cmd
        .spawn()
        .map_err(|e| anyhow!("Failed to launch pcb_tools.py: {e}"))?;
    crate::job::assign_to_global_job(proc.id());
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(150)).await;
        if http
            .get(&health)
            .timeout(Duration::from_millis(400))
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false)
        {
            return Ok(());
        }
    }
    Err(anyhow!("Started pcb_tools.py but :5051 did not become ready in time"))
}

async fn call_pcb_rpc(http: &reqwest::Client, tool: &str, args: Value) -> Result<Value> {
    ensure_pcb_server(http).await?;
    let resp = http
        .post(PCB_SERVER_URL)
        .timeout(Duration::from_secs(60))
        .json(&json!({ "tool": tool, "args": args }))
        .send()
        .await?;
    let status = resp.status();
    let v: Value = resp.json().await?;
    if !status.is_success() || v.get("ok").and_then(|x| x.as_bool()) == Some(false) {
        let mut parts: Vec<String> = Vec::new();
        if let Some(s) = v.get("error").and_then(|x| x.as_str()) {
            if !s.is_empty() {
                parts.push(s.to_string());
            }
        }
        for key in ["comp_errors", "wire_errors", "errors"] {
            if let Some(arr) = v.get(key).and_then(|x| x.as_array()) {
                let items: Vec<&str> = arr.iter().filter_map(|x| x.as_str()).collect();
                if !items.is_empty() {
                    parts.push(format!("{key}: {}", items.join("; ")));
                }
            }
        }
        let err = if parts.is_empty() {
            "PCB server error".to_string()
        } else {
            parts.join(" | ")
        };
        return Err(anyhow!("{err}"));
    }
    Ok(v)
}

/// Auto-drop a Microchip MCU + essential support passives (100nF + 4.7uF decoupling, 10k reset
/// pull-up, 330R + status LED, architecture-correct SWD/UPDI/ICSP debug header, USB-C power) into
/// JAC's live KiCad Schematic & PCB server (:5051), wire core nets, place, and auto-route.
pub async fn drop_microchip_mcu_to_pcb(
    http: &reqwest::Client,
    device_query: &str,
    reset_board: bool,
    auto_route: bool,
) -> Result<String> {
    let cat = crate::microchip::load_catalog();
    let dev_opt = crate::microchip::find_device_by_name(cat, device_query).cloned();
    let dev_name = dev_opt
        .as_ref()
        .map(|d| d.name.clone())
        .unwrap_or_else(|| device_query.trim().to_uppercase());
    let arch = dev_opt
        .as_ref()
        .map(|d| d.arch_group.clone())
        .unwrap_or_else(|| "ARM".into());
    let pins = dev_opt.as_ref().and_then(|d| d.pins).unwrap_or(32);
    let is_5v = dev_opt
        .as_ref()
        .is_some_and(|d| d.vdd_range.contains("5.50") && !d.vdd_range.contains("1.62"));

    let pkg = match pins {
        0..=20 => format!("SOIC-{pins}"),
        21..=32 => format!("VQFN-{pins}"),
        33..=64 => format!("TQFP-{pins}"),
        _ => format!("TQFP-{pins}"),
    };
    let (dbg_lbl, rst_net) = match arch.as_str() {
        "AVR" => ("UPDI_HDR", "UPDI_RST"),
        "PIC8" | "PIC16" | "dsPIC" | "PIC32 MIPS" => ("ICSP_HDR", "MCLR"),
        _ => ("SWD_HDR", "NRST"),
    };
    let (pwr_type, pwr_net) = if is_5v { ("vcc", "5V") } else { ("3v3", "3V3") };

    if reset_board {
        let _ = call_pcb_rpc(http, "reset", json!({})).await?;
    }

    let add = |ctype: &str, val: &str, fp: &str, x: f64, y: f64| {
        let http = http.clone();
        let args = json!({
            "type": ctype,
            "x": x,
            "y": y,
            "rotation": 0.0,
            "properties": { "value": val, "footprint": fp }
        });
        async move {
            let v = call_pcb_rpc(&http, "add_component", args).await?;
            Ok::<String, anyhow::Error>(
                v.get("component")
                    .and_then(|c| c.get("ref"))
                    .and_then(|r| r.as_str())
                    .unwrap_or("?")
                    .to_string(),
            )
        }
    };

    let u1 = add("ic_generic", &dev_name, &pkg, 0.0, 0.0).await?;
    let c1 = add("capacitor", "100nF", "0402", -120.0, -60.0).await?;
    let c2 = add("capacitor", "4.7uF", "0603", -120.0, 0.0).await?;
    let r1 = add("resistor", "10k", "0402", -120.0, 60.0).await?;
    let r2 = add("resistor", "330R", "0402", 120.0, -20.0).await?;
    let d1 = add("led", "Green", "0603", 200.0, -20.0).await?;
    let j1 = add("connector_2pin", dbg_lbl, "PinHeader_1x02", 120.0, 60.0).await?;
    let j2 = add("usb_c", "USB-C PWR", "USB_C_Receptacle", -220.0, 0.0).await?;
    let pwr = add(pwr_type, pwr_net, "", -60.0, -110.0).await?;
    let gnd = add("gnd", "GND", "", 0.0, 110.0).await?;

    let wires = [
        (&pwr, "1", &u1, "1", pwr_net),
        (&pwr, "1", &c1, "1", pwr_net),
        (&pwr, "1", &c2, "1", pwr_net),
        (&pwr, "1", &r1, "1", pwr_net),
        (&j2, "VBUS", &pwr, "1", pwr_net),
        (&u1, "3", &gnd, "1", "GND"),
        (&c1, "2", &gnd, "1", "GND"),
        (&c2, "2", &gnd, "1", "GND"),
        (&d1, "K", &gnd, "1", "GND"),
        (&j1, "2", &gnd, "1", "GND"),
        (&j2, "GND", &gnd, "1", "GND"),
        (&r1, "2", &u1, "2", rst_net),
        (&u1, "4", &j1, "1", dbg_lbl),
        (&u1, "5", &r2, "1", "LED0_DRV"),
        (&r2, "2", &d1, "A", "LED0_A"),
    ];
    let mut wired = 0usize;
    for (fc, fp, tc, tp, net) in wires {
        if call_pcb_rpc(
            http,
            "add_wire",
            json!({
                "from_comp": fc,
                "from_pin": fp,
                "to_comp": tc,
                "to_pin": tp,
                "net": net
            }),
        )
        .await
        .is_ok()
        {
            wired += 1;
        }
    }

    let _ = call_pcb_rpc(http, "auto_place_sch", json!({})).await;
    let _ = call_pcb_rpc(http, "auto_place_pcb", json!({})).await;
    let routed = if auto_route {
        call_pcb_rpc(http, "auto_route_all", json!({}))
            .await
            .ok()
            .and_then(|v| v.get("routed").and_then(|x| x.as_u64()))
            .unwrap_or(0)
    } else {
        0
    };

    Ok(format!(
        "Dropped `{dev_name}` ({pkg}, {pwr_net} rail, `{dbg_lbl}`) onto JAC Schematic & PCB: \
         10 parts (`{u1}`, `{c1}` 100nF, `{c2}` 4.7uF, `{r1}` 10k, `{r2}` 330R, `{d1}` LED, `{j1}` {dbg_lbl}, `{j2}` USB-C, power/GND), \
         {wired} net connections, auto-placed & {routed} PCB traces routed."
    ))
}

#[allow(clippy::too_many_arguments)]
async fn execute_tool(
    name: &str,
    args: Value,
    cwd: &str,
    http: &reqwest::Client,
    mcp: &McpManager,
    active_toolkits: &mut std::collections::HashSet<String>,
    abort: &Arc<AtomicBool>,
    tx: &Sender<UiEvent>,
    wake: &Arc<dyn Fn() + Send + Sync>,
) -> (String, bool, Vec<String>) {
    if name.starts_with("mcp__") {
        return match mcp.call_tool(name, args).await {
            Ok(out) => (out, false, Vec::new()),
            Err(e) => (format!("MCP error: {e}"), true, Vec::new()),
        };
    }
    match name {
        "jac__use_toolkit" => {
            let dom = args
                .get("domain")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if dom.is_empty() {
                return ("Specify a toolkit domain (e.g. 'pcb', 'sim', 'cad', or an MCP server name).".into(), true, Vec::new());
            }
            active_toolkits.insert(dom.clone());
            let single_dom = std::collections::HashSet::from([dom.clone()]);
            let mcp_tools = mcp.tools_for_toolkits(&single_dom).await;
            let mut names: Vec<String> = Vec::new();
            if dom == "pcb" {
                names.extend(pcb_toolkit_tools().into_iter().map(|t| t.name));
            }
            if dom == "sim" {
                names.extend(sim_toolkit_tools().into_iter().map(|t| t.name));
            }
            names.extend(mcp_tools.into_iter().map(|t| t.name));
            if names.is_empty() {
                (format!("Loaded toolkit '{dom}', but no matching MCP server is currently connected. Check the MCP Servers tab."), false, Vec::new())
            } else {
                (format!("Loaded toolkit '{dom}'. Newly available tools ({}): {}", names.len(), names.join(", ")), false, Vec::new())
            }
        }
        "jac__screenshot" => {
            let mode = args.get("mode").and_then(|x| x.as_str()).unwrap_or("ocr");
            let run_ocr = mode != "vision";
            let attach_img = mode == "both" || mode == "vision";
            let out_path = jac_home_dir()
                .join("screenshots")
                .join(format!("shot-{}.png", chrono::Utc::now().timestamp_millis()));
            match tokio::task::spawn_blocking(move || win_native::capture_screen_and_ocr(&out_path, run_ocr)).await {
                Ok(Ok(cap)) => {
                    let report = if run_ocr {
                        win_native::format_ocr_report(&cap, 220)
                    } else {
                        format!("captured full screen ({}x{}) to {}", cap.width, cap.height, cap.path)
                    };
                    let imgs = if attach_img { vec![cap.path] } else { Vec::new() };
                    (report, false, imgs)
                }
                Ok(Err(e)) => (format!("Screenshot error: {e}"), true, Vec::new()),
                Err(e) => (format!("Screenshot panic: {e}"), true, Vec::new()),
            }
        }
        "jac__desktop_observe" => {
            let win_q = args.get("window").and_then(|x| x.as_str()).map(|s| s.to_string());
            let include_som = args.get("include_som").and_then(|x| x.as_bool()).unwrap_or(true);
            let include_img = args.get("include_image").and_then(|x| x.as_bool()).unwrap_or(true);
            let out_path = jac_home_dir()
                .join("screenshots")
                .join(format!("obs-{}.png", chrono::Utc::now().timestamp_millis()));
            match tokio::task::spawn_blocking(move || {
                crate::desktop::desktop_observe(&out_path, win_q.as_deref(), include_som)
            })
            .await
            {
                Ok(Ok((report, img_path))) => {
                    let imgs = if include_img { vec![img_path] } else { Vec::new() };
                    (report, false, imgs)
                }
                Ok(Err(e)) => (format!("Desktop observe error: {e}"), true, Vec::new()),
                Err(e) => (format!("Desktop observe panic: {e}"), true, Vec::new()),
            }
        }
        "jac__desktop_act" => {
            let args_c = args.clone();
            match tokio::task::spawn_blocking(move || crate::desktop::desktop_act(&args_c)).await {
                Ok(Ok(msg)) => (msg, false, Vec::new()),
                Ok(Err(e)) => (format!("Desktop action error: {e}"), true, Vec::new()),
                Err(e) => (format!("Desktop action panic: {e}"), true, Vec::new()),
            }
        }
        "jac__desktop_crop" => {
            let x = args.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let y = args.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let w = args.get("w").and_then(|v| v.as_u64()).unwrap_or(320) as u32;
            let h = args.get("h").and_then(|v| v.as_u64()).unwrap_or(240) as u32;
            let out_path = jac_home_dir()
                .join("screenshots")
                .join(format!("crop-{}.png", chrono::Utc::now().timestamp_millis()));
            match tokio::task::spawn_blocking(move || {
                crate::desktop::desktop_crop(&out_path, x, y, w, h)
            })
            .await
            {
                Ok(Ok((msg, img_path))) => (msg, false, vec![img_path]),
                Ok(Err(e)) => (format!("Desktop crop error: {e}"), true, Vec::new()),
                Err(e) => (format!("Desktop crop panic: {e}"), true, Vec::new()),
            }
        }
        "jac__ui_open_panel" => {
            let p = args.get("panel").and_then(|x| x.as_str()).unwrap_or("");
            let beside_chat = args.get("split").and_then(|x| x.as_bool()).unwrap_or(true);
            if let Some(pid) = PanelId::from_name(p) {
                emit(tx, wake, UiEvent::OpenPanelSplit { panel: pid, beside_chat });
                if let Some(tk) = panel_toolkit_name(pid) {
                    active_toolkits.insert(tk.to_string());
                }
                (
                    format!(
                        "Opened panel: {}{}",
                        pid.label(),
                        if beside_chat && pid != PanelId::Chat { " (docked beside Chat)" } else { "" }
                    ),
                    false,
                    Vec::new(),
                )
            } else {
                (format!("Unknown panel: {p}"), true, Vec::new())
            }
        }
        "jac__ui_close_panel" => {
            let p = args.get("panel").and_then(|x| x.as_str()).unwrap_or("");
            if let Some(pid) = PanelId::from_name(p) {
                if pid == PanelId::Chat {
                    ("Cannot close the Chat panel.".into(), true, Vec::new())
                } else {
                    emit(tx, wake, UiEvent::ClosePanel(pid));
                    (format!("Closed panel: {}", pid.label()), false, Vec::new())
                }
            } else {
                (format!("Unknown panel: {p}"), true, Vec::new())
            }
        }
        "jac__ui_open_file" => {
            let p = args.get("path").and_then(|x| x.as_str()).unwrap_or("");
            let beside_chat = args.get("split").and_then(|x| x.as_bool()).unwrap_or(true);
            let full = resolve_path(cwd, p);
            if full.is_file() {
                if full
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
                {
                    emit(
                        tx,
                        wake,
                        UiEvent::OpenPdf {
                            path: full.clone(),
                            page: None,
                            search_query: None,
                            beside_chat,
                        },
                    );
                    (format!("Opened {} in native PDF Viewer", full.display()), false, Vec::new())
                } else {
                    emit(tx, wake, UiEvent::OpenFile { path: full.clone(), beside_chat });
                    (format!("Opened {} in Code Editor", full.display()), false, Vec::new())
                }
            } else {
                (format!("File not found: {}", full.display()), true, Vec::new())
            }
        }
        "jac__open_datasheet" => {
            let q = args
                .get("device_or_path")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let page = args
                .get("page")
                .and_then(|x| x.as_u64())
                .map(|n| n.max(1) as usize);
            let beside_chat = args.get("split").and_then(|x| x.as_bool()).unwrap_or(true);
            if q.is_empty() {
                ("Missing required 'device_or_path' parameter".into(), true, Vec::new())
            } else {
                let cwd_p = resolve_path(cwd, &q);
                let query_resolved = if cwd_p.is_file() {
                    cwd_p.to_string_lossy().to_string()
                } else {
                    q.clone()
                };
                match tokio::task::spawn_blocking(move || {
                    let pdf_path = crate::pdf::resolve_or_download_datasheet(&query_resolved)?;
                    let pages = crate::pdf::pdf_page_count(&pdf_path).unwrap_or(0);
                    Ok::<(PathBuf, usize), anyhow::Error>((pdf_path, pages))
                })
                .await
                {
                    Ok(Ok((pdf_path, pages))) => {
                        emit(
                            tx,
                            wake,
                            UiEvent::OpenPdf {
                                path: pdf_path.clone(),
                                page,
                                search_query: None,
                                beside_chat,
                            },
                        );
                        let p_note = page
                            .map(|p| format!(" at page {p}"))
                            .unwrap_or_default();
                        (
                            format!(
                                "Opened datasheet `{}` ({pages} pages){p_note} in JAC's native PDF Viewer.",
                                pdf_path.display()
                            ),
                            false,
                            Vec::new(),
                        )
                    }
                    Ok(Err(e)) => (format!("Datasheet resolve/download failed: {e}"), true, Vec::new()),
                    Err(e) => (format!("Datasheet worker panic: {e}"), true, Vec::new()),
                }
            }
        }
        "jac__search_datasheet" => {
            let dev = args
                .get("device_or_path")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let query = args
                .get("query")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let open_first = args
                .get("open_first_hit")
                .and_then(|x| x.as_bool())
                .unwrap_or(true);
            if dev.is_empty() || query.is_empty() {
                (
                    "Both 'device_or_path' and 'query' are required for jac__search_datasheet".into(),
                    true,
                    Vec::new(),
                )
            } else {
                let cwd_p = resolve_path(cwd, &dev);
                let dev_resolved = if cwd_p.is_file() {
                    cwd_p.to_string_lossy().to_string()
                } else {
                    dev.clone()
                };
                let q_clone = query.clone();
                match tokio::task::spawn_blocking(move || {
                    let pdf_path = crate::pdf::resolve_or_download_datasheet(&dev_resolved)?;
                    let hits = crate::pdf::search_pdf_text(&pdf_path, &q_clone, 8)?;
                    Ok::<(PathBuf, Vec<crate::pdf::PdfSearchHit>), anyhow::Error>((pdf_path, hits))
                })
                .await
                {
                    Ok(Ok((pdf_path, hits))) => {
                        if open_first {
                            let first_page = hits.first().map(|h| h.page);
                            emit(
                                tx,
                                wake,
                                UiEvent::OpenPdf {
                                    path: pdf_path.clone(),
                                    page: first_page,
                                    search_query: Some(query.clone()),
                                    beside_chat: true,
                                },
                            );
                        }
                        if hits.is_empty() {
                            (
                                format!(
                                    "No matches for \"{query}\" in `{}`.",
                                    pdf_path.display()
                                ),
                                false,
                                Vec::new(),
                            )
                        } else {
                            let mut out = format!(
                                "Found {} matches for \"{query}\" in `{}`:\n",
                                hits.len(),
                                pdf_path.display()
                            );
                            for h in &hits {
                                out.push_str(&format!("- Page {}: {}\n", h.page, h.snippet));
                            }
                            (out, false, Vec::new())
                        }
                    }
                    Ok(Err(e)) => (format!("Datasheet search failed: {e}"), true, Vec::new()),
                    Err(e) => (format!("Datasheet search panic: {e}"), true, Vec::new()),
                }
            }
        }
        "jac__find_microchip_part" => {
            let q = crate::microchip::PartQuery {
                query: args.get("query").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                arch_group: args.get("arch_group").and_then(|x| x.as_str()).map(|s| s.to_string()),
                min_flash_kb: args.get("min_flash_kb").and_then(|x| x.as_u64()).map(|v| v as u32),
                min_sram_kb: args.get("min_sram_kb").and_then(|x| x.as_u64()).map(|v| v as u32),
                min_pins: args.get("min_pins").and_then(|x| x.as_u64()).map(|v| v as u32),
                max_pins: args.get("max_pins").and_then(|x| x.as_u64()).map(|v| v as u32),
                peripherals: args
                    .get("peripherals")
                    .and_then(|x| x.as_array())
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
                    .unwrap_or_default(),
                sort_by: args
                    .get("sort_by")
                    .and_then(|x| x.as_str())
                    .unwrap_or("lowest_power")
                    .to_string(),
                only_sim_ready: args.get("only_sim_ready").and_then(|x| x.as_bool()).unwrap_or(false),
                only_ultra_low_power: args
                    .get("only_ultra_low_power")
                    .and_then(|x| x.as_bool())
                    .unwrap_or(false),
                limit: args.get("limit").and_then(|x| x.as_u64()).unwrap_or(12) as usize,
            };
            match tokio::task::spawn_blocking(move || {
                let cat = crate::microchip::load_catalog();
                let hits = crate::microchip::search_parts(cat, &q);
                crate::microchip::format_search_report(&q, &hits, cat.len())
            })
            .await
            {
                Ok(report) => (report, false, Vec::new()),
                Err(e) => (format!("Microchip part search panic: {e}"), true, Vec::new()),
            }
        }
        "jac__compare_microchip_power" => {
            let dev_q = args
                .get("device")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let max_alt = args
                .get("max_alternatives")
                .and_then(|x| x.as_u64())
                .unwrap_or(6) as usize;
            if dev_q.is_empty() {
                ("Missing required 'device' parameter for jac__compare_microchip_power".into(), true, Vec::new())
            } else {
                match tokio::task::spawn_blocking(move || {
                    let cat = crate::microchip::load_catalog();
                    if let Some(base) = crate::microchip::find_device_by_name(cat, &dev_q) {
                        let alts = crate::microchip::find_lower_power_alternatives(cat, base, max_alt);
                        Ok(crate::microchip::format_power_comparison_report(base, &alts))
                    } else {
                        Err(format!(
                            "Device '{dev_q}' not found in Microchip DFP catalog ({} parts). Try `jac__find_microchip_part` with a family/keyword.",
                            cat.len()
                        ))
                    }
                })
                .await
                {
                    Ok(Ok(report)) => (report, false, Vec::new()),
                    Ok(Err(msg)) => (msg, true, Vec::new()),
                    Err(e) => (format!("Microchip power comparison panic: {e}"), true, Vec::new()),
                }
            }
        }
        "jac__power_budget" => {
            let dev_list: Vec<String> = args
                .get("devices")
                .and_then(|x| x.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.trim().to_string())).filter(|s| !s.is_empty()).collect())
                .unwrap_or_default();
            let auto_alt = args
                .get("include_lower_power_alternatives")
                .and_then(|x| x.as_bool())
                .unwrap_or(dev_list.len() == 1);
            let bat_name = args.get("battery").and_then(|x| x.as_str()).unwrap_or("cr2032");
            let preset = crate::microchip::find_battery_preset(bat_name);
            let custom_mah = args.get("battery_mah").and_then(|x| x.as_f64());
            let workload = crate::microchip::PowerWorkload {
                battery_label: if let Some(m) = custom_mah {
                    format!("Custom Battery ({m:.0} mAh)")
                } else {
                    preset.label.to_string()
                },
                battery_mah: custom_mah.unwrap_or(preset.mah),
                usable_factor: preset.usable_factor,
                self_discharge_ua: preset.self_discharge_ua,
                active_mhz: args.get("active_mhz").and_then(|x| x.as_f64()).unwrap_or(12.0),
                active_ms: args.get("active_ms").and_then(|x| x.as_f64()).unwrap_or(5.0),
                period_s: args.get("period_s").and_then(|x| x.as_f64()).unwrap_or(10.0),
                deep_sleep: args
                    .get("sleep_mode")
                    .and_then(|x| x.as_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case("deep_sleep")),
                external_active_ma: args.get("external_active_ma").and_then(|x| x.as_f64()).unwrap_or(0.0),
                external_sleep_ua: args.get("external_sleep_ua").and_then(|x| x.as_f64()).unwrap_or(0.0),
            };
            if dev_list.is_empty() {
                ("Provide at least one device name in 'devices' for jac__power_budget.".into(), true, Vec::new())
            } else {
                match tokio::task::spawn_blocking(move || {
                    let cat = crate::microchip::load_catalog();
                    let mut chosen: Vec<&crate::microchip::MicrochipDevice> = Vec::new();
                    for name in &dev_list {
                        if let Some(d) = crate::microchip::find_device_by_name(cat, name) {
                            if !chosen.iter().any(|x| x.name == d.name) {
                                chosen.push(d);
                            }
                        }
                    }
                    let baseline_name = chosen.first().map(|d| d.name.clone());
                    if auto_alt {
                        if let Some(base) = chosen.first().copied() {
                            for alt in crate::microchip::find_lower_power_alternatives(cat, base, 5) {
                                if !chosen.iter().any(|x| x.name == alt.name) {
                                    chosen.push(alt);
                                }
                            }
                        }
                    }
                    let rows: Vec<crate::microchip::PowerBudgetRow> = chosen
                        .iter()
                        .map(|d| crate::microchip::estimate_power_budget(d, &workload))
                        .collect();
                    crate::microchip::format_power_budget_report(
                        &workload,
                        &rows,
                        baseline_name.as_deref(),
                    )
                })
                .await
                {
                    Ok(report) => (report, false, Vec::new()),
                    Err(e) => (format!("Power budget calculation panic: {e}"), true, Vec::new()),
                }
            }
        }
        "jac__inspect_silicon" => {
            let dev_q = args
                .get("device")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let section = args
                .get("section")
                .and_then(|x| x.as_str())
                .unwrap_or("summary")
                .trim()
                .to_ascii_lowercase();
            let filter = args
                .get("filter")
                .and_then(|x| x.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if dev_q.is_empty() {
                ("Missing required 'device' parameter for jac__inspect_silicon".into(), true, Vec::new())
            } else {
                match tokio::task::spawn_blocking(move || {
                    let dev = crate::dfp::load_silicon_device(&dev_q)?;
                    let md = match section.as_str() {
                        "pinout" | "pins" | "pinmux" => {
                            crate::dfp::format_pinout_table(&dev, filter.as_deref(), 48)
                        }
                        "registers" | "regs" | "sfr" | "bitfields" => {
                            let fq = filter.as_deref().unwrap_or("");
                            crate::dfp::format_register_map(&dev, fq, 22)
                        }
                        _ => crate::dfp::format_silicon_summary(&dev),
                    };
                    Ok::<String, anyhow::Error>(md)
                })
                .await
                {
                    Ok(Ok(md)) => (md, false, Vec::new()),
                    Ok(Err(e)) => (format!("Silicon inspection error: {e}"), true, Vec::new()),
                    Err(e) => (format!("Silicon inspection panic: {e}"), true, Vec::new()),
                }
            }
        }
        "jac__find_silicon_by_peripherals" => {
            let periphs: Vec<String> = args
                .get("peripherals")
                .and_then(|x| x.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
                .unwrap_or_default();
            let arch = args.get("arch_group").and_then(|x| x.as_str()).map(|s| s.to_string());
            let min_flash = args.get("min_flash_kb").and_then(|x| x.as_u64()).map(|v| v as u32);
            let max_pins = args.get("max_pins").and_then(|x| x.as_u64()).map(|v| v as u32);
            let limit = args.get("limit").and_then(|x| x.as_u64()).unwrap_or(10) as usize;
            match tokio::task::spawn_blocking(move || {
                crate::dfp::find_silicon_verified_parts(
                    &periphs,
                    arch.as_deref(),
                    min_flash,
                    max_pins,
                    limit,
                )
            })
            .await
            {
                Ok(report) => (report, false, Vec::new()),
                Err(e) => (format!("Silicon peripheral search panic: {e}"), true, Vec::new()),
            }
        }
        "jac__drop_mcu_to_pcb" => {
            let dev_q = args
                .get("device")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let reset_board = args.get("reset_board").and_then(|x| x.as_bool()).unwrap_or(true);
            let do_route = args.get("auto_route").and_then(|x| x.as_bool()).unwrap_or(true);
            let open_view = args.get("open_view").and_then(|x| x.as_str()).unwrap_or("pcb").to_string();
            if dev_q.is_empty() {
                ("Missing required 'device' parameter for jac__drop_mcu_to_pcb".into(), true, Vec::new())
            } else {
                match drop_microchip_mcu_to_pcb(http, &dev_q, reset_board, do_route).await {
                    Ok(summary) => {
                        active_toolkits.insert("pcb".into());
                        emit(tx, wake, UiEvent::PcbUpdated);
                        match open_view.to_ascii_lowercase().as_str() {
                            "schematic" => emit(
                                tx,
                                wake,
                                UiEvent::OpenPanelSplit {
                                    panel: PanelId::Schematic,
                                    beside_chat: true,
                                },
                            ),
                            "none" => {}
                            _ => emit(
                                tx,
                                wake,
                                UiEvent::OpenPanelSplit {
                                    panel: PanelId::Pcb,
                                    beside_chat: true,
                                },
                            ),
                        }
                        (summary, false, Vec::new())
                    }
                    Err(e) => (format!("Drop MCU to PCB failed: {e}"), true, Vec::new()),
                }
            }
        }
        "jac__simulate_any_chip" => {
            let dev_q = args
                .get("device")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let pkg_opt = args
                .get("package")
                .and_then(|x| x.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let open_sim = args.get("open_sim").and_then(|x| x.as_bool()).unwrap_or(true);
            if dev_q.is_empty() {
                ("Missing required 'device' parameter for jac__simulate_any_chip".into(), true, Vec::new())
            } else {
                let repo = {
                    let cfg = crate::config::JacConfig::load();
                    let mut cands = Vec::new();
                    if !cfg.sim_repo_path.trim().is_empty() {
                        cands.push(PathBuf::from(&cfg.sim_repo_path));
                    }
                    if let Some(home) = dirs::home_dir() {
                        cands.push(home.join("Projects").join("Peripheral Pretender"));
                        cands.push(home.join("Desktop").join("Projects").join("Peripheral Pretender"));
                    }
                    cands.push(PathBuf::from("/vault/Projects/Peripheral Pretender"));
                    cands.push(PathBuf::from(r"C:\Users\Black Mamba\Desktop\Projects\Peripheral Pretender"));
                    cands.push(PathBuf::from(r"E:\pp-wt\jac-renode"));
                    cands
                        .into_iter()
                        .find(|p| p.join("scripts").join("synthesize_chip.py").is_file())
                };
                match repo {
                    None => (
                        "Could not locate scripts/synthesize_chip.py in configured simRepoPath.".into(),
                        true,
                        Vec::new(),
                    ),
                    Some(repo_dir) => {
                        let dev_for_cmd = dev_q.clone();
                        let pkg_for_cmd = pkg_opt.clone();
                        let run = tokio::task::spawn_blocking(move || {
                            let py_exe: PathBuf = if cfg!(windows) {
                                PathBuf::from("py")
                            } else {
                                dirs::home_dir()
                                    .map(|h| h.join("venvs/jac-mcp/bin/python"))
                                    .filter(|p| p.is_file())
                                    .unwrap_or_else(|| PathBuf::from("python3"))
                            };
                            let mut cmd = std::process::Command::new(py_exe);
                            cmd.current_dir(&repo_dir)
                                .arg("scripts/synthesize_chip.py")
                                .arg(&dev_for_cmd)
                                .arg("--json")
                                .stdin(std::process::Stdio::null());
                            if let Some(pk) = pkg_for_cmd {
                                cmd.arg("--package").arg(pk);
                            }
                            #[cfg(windows)]
                            {
                                use std::os::windows::process::CommandExt;
                                cmd.creation_flags(0x08000000);
                            }
                            cmd.output()
                        })
                        .await;
                        match run {
                            Ok(Ok(out)) => {
                                let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                                let parsed = serde_json::from_str::<Value>(&stdout).ok();
                                if let Some(v) = parsed {
                                    if v.get("ok").and_then(|b| b.as_bool()) == Some(true) {
                                        let bid = v.get("board_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                        let name = v.get("name").and_then(|x| x.as_str()).unwrap_or(&bid).to_string();
                                        let synth = v.get("synthesized").and_then(|x| x.as_bool()).unwrap_or(false);
                                        let arch = v.get("arch").and_then(|x| x.as_str()).unwrap_or("Renode");
                                        let console = v.get("console").and_then(|x| x.as_str()).unwrap_or("VCOM");
                                        // Hot-switch live Renode :8080 if running
                                        let live_switched = http
                                            .post("http://127.0.0.1:8080/api/request")
                                            .timeout(Duration::from_secs(10))
                                            .json(&json!({ "type": "select-board", "board": bid }))
                                            .send()
                                            .await
                                            .map(|r| r.status().is_success())
                                            .unwrap_or(false);
                                        if open_sim {
                                            emit(
                                                tx,
                                                wake,
                                                UiEvent::OpenPanelSplit {
                                                    panel: PanelId::Sim,
                                                    beside_chat: true,
                                                },
                                            );
                                        }
                                        let status_tag = if synth { "Synthesized on-demand" } else { "Loaded existing bare-chip" };
                                        let live_note = if live_switched {
                                            "and switched live Renode (:8080) onto it."
                                        } else {
                                            "(open the Simulator panel to boot Renode :8080)."
                                        };
                                        (
                                            format!(
                                                "{status_tag}: **{name}** (`{bid}`, arch={arch}, console={console}) {live_note}"
                                            ),
                                            false,
                                            Vec::new(),
                                        )
                                    } else {
                                        let err = v
                                            .get("error")
                                            .and_then(|x| x.as_str())
                                            .unwrap_or("Unknown synthesis error");
                                        (format!("Any-chip synthesis failed: {err}"), true, Vec::new())
                                    }
                                } else {
                                    let stderr = String::from_utf8_lossy(&out.stderr);
                                    (
                                        format!("Any-chip synthesis failed: {stdout} {stderr}").trim().to_string(),
                                        true,
                                        Vec::new(),
                                    )
                                }
                            }
                            Ok(Err(e)) => (format!("Failed to launch synthesize_chip.py: {e}"), true, Vec::new()),
                            Err(e) => (format!("Any-chip synthesis task panic: {e}"), true, Vec::new()),
                        }
                    }
                }
            }
        }
        "jac__ui_set_editor_theme" => {
            let scheme = args.get("scheme").and_then(|x| x.as_str()).unwrap_or("Tokyo Night").to_string();
            emit(tx, wake, UiEvent::SetCodeScheme(scheme.clone()));
            (format!("Switched code editor color scheme to {scheme}"), false, Vec::new())
        }
        "jac__sim_control" => {
            let action = args.get("action").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let arg = args.get("arg").and_then(|x| x.as_str()).map(|s| s.to_string());
            let code = args.get("code").and_then(|x| x.as_str()).map(|s| s.to_string());
            if action.is_empty() {
                ("Missing required 'action' parameter for jac__sim_control".into(), true, Vec::new())
            } else {
                active_toolkits.insert("sim".into());
                emit(
                    tx,
                    wake,
                    UiEvent::SimControl {
                        action: action.clone(),
                        arg: arg.clone(),
                        code,
                    },
                );
                let detail = arg.map(|a| format!(" ({a})")).unwrap_or_default();
                (format!("Executed Simulator action: {action}{detail}"), false, Vec::new())
            }
        }
        "jac__read_file" => {
            let p = args.get("path").and_then(|x| x.as_str()).unwrap_or("");
            let full = resolve_path(cwd, p);
            let full_c = full.clone();
            let res = tokio::task::spawn_blocking(move || -> std::io::Result<(String, bool)> {
                use std::io::Read;
                let file = std::fs::File::open(&full_c)?;
                let mut buf = Vec::new();
                let limit = MAX_READ_FILE_BYTES + 1;
                file.take(limit).read_to_end(&mut buf)?;
                let truncated = (buf.len() as u64) > MAX_READ_FILE_BYTES;
                if truncated {
                    buf.truncate(MAX_READ_FILE_BYTES as usize);
                }
                Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
            })
            .await;
            match res {
                Ok(Ok((txt, truncated))) => {
                    let mut out: String = txt.chars().take(MAX_TOOL_OUTPUT_CHARS).collect();
                    if truncated {
                        out.push_str("\n...[file exceeded 256 KB read cap]");
                    }
                    (out, false, Vec::new())
                }
                Ok(Err(e)) => (format!("Read failed ({}): {e}", full.display()), true, Vec::new()),
                Err(e) => (format!("Read task panic ({}): {e}", full.display()), true, Vec::new()),
            }
        }
        "jac__write_file" => {
            let p_raw = args.get("path").and_then(|x| x.as_str()).unwrap_or("");
            let p = p_raw.trim();
            let content = args.get("content").and_then(|x| x.as_str()).unwrap_or("");
            if p.is_empty() {
                (
                    "Write failed: missing non-empty `path` parameter. Pass a target file path first (e.g. `script.py`), then `content`.".into(),
                    true,
                    Vec::new(),
                )
            } else {
                let full = resolve_path(cwd, p);
                if full.is_dir() || p.ends_with('/') || p.ends_with('\\') {
                    (
                        format!(
                            "Write failed: '{}' is a directory, not a file path. Pass a file path inside that directory (or create directories via `jac__run_shell` `mkdir -p`).",
                            full.display()
                        ),
                        true,
                        Vec::new(),
                    )
                } else {
                    if let Some(parent) = full.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    match std::fs::write(&full, content) {
                        Ok(_) => {
                            if should_auto_open_in_editor(&full) {
                                emit(tx, wake, UiEvent::OpenFile { path: full.clone(), beside_chat: true });
                            }
                            (format!("Wrote {} bytes to {}", content.len(), full.display()), false, Vec::new())
                        }
                        Err(e) => (format!("Write failed ({}): {e}", full.display()), true, Vec::new()),
                    }
                }
            }
        }
        "jac__edit_file" => {
            let p = args.get("path").and_then(|x| x.as_str()).unwrap_or("").trim();
            let old_text = args.get("old_text").and_then(|x| x.as_str()).unwrap_or("");
            let new_text = args.get("new_text").and_then(|x| x.as_str()).unwrap_or("");
            let replace_all = args.get("replace_all").and_then(|x| x.as_bool()).unwrap_or(false);
            let full = resolve_path(cwd, p);
            if p.is_empty() {
                ("Edit failed: missing non-empty `path` parameter.".into(), true, Vec::new())
            } else if full.is_dir() {
                (
                    format!("Edit failed: '{}' is a directory, not a file.", full.display()),
                    true,
                    Vec::new(),
                )
            } else if old_text.is_empty() {
                ("Edit failed: `old_text` must not be empty.".into(), true, Vec::new())
            } else {
                match std::fs::read_to_string(&full) {
                    Err(e) => (format!("Edit failed reading {}: {e}", full.display()), true, Vec::new()),
                    Ok(existing) => {
                        let count = existing.matches(old_text).count();
                        let updated_opt = if count > 0 {
                            if !replace_all && count > 1 {
                                Err(format!(
                                    "`old_text` matched {count} locations in {}; include more surrounding context or set replace_all=true.",
                                    full.display()
                                ))
                            } else if replace_all {
                                Ok((existing.replace(old_text, new_text), count))
                            } else {
                                Ok((existing.replacen(old_text, new_text, 1), 1))
                            }
                        } else {
                            let norm_file = existing.replace("\r\n", "\n");
                            let norm_old = old_text.replace("\r\n", "\n");
                            let norm_new = new_text.replace("\r\n", "\n");
                            let n_cnt = norm_file.matches(&norm_old).count();
                            if n_cnt == 0 {
                                Err(format!("`old_text` not found in {}. Read the file first to verify exact text.", full.display()))
                            } else if !replace_all && n_cnt > 1 {
                                Err(format!("`old_text` matched {n_cnt} locations in {}; include more surrounding context.", full.display()))
                            } else if replace_all {
                                Ok((norm_file.replace(&norm_old, &norm_new), n_cnt))
                            } else {
                                Ok((norm_file.replacen(&norm_old, &norm_new, 1), 1))
                            }
                        };
                        match updated_opt {
                            Err(msg) => (msg, true, Vec::new()),
                            Ok((updated, replaced)) => match std::fs::write(&full, &updated) {
                                Ok(_) => {
                                    if should_auto_open_in_editor(&full) {
                                        emit(tx, wake, UiEvent::OpenFile { path: full.clone(), beside_chat: true });
                                    }
                                    (format!("Replaced {replaced} occurrence(s) in {} ({} bytes)", full.display(), updated.len()), false, Vec::new())
                                }
                                Err(e) => (format!("Edit write failed ({}): {e}", full.display()), true, Vec::new()),
                            },
                        }
                    }
                }
            }
        }
        "jac__list_dir" => {
            let p = args.get("path").and_then(|x| x.as_str()).unwrap_or(cwd);
            let full = resolve_path(cwd, p);
            match std::fs::read_dir(&full) {
                Ok(rd) => {
                    let mut rows = Vec::new();
                    for ent in rd.flatten().take(120) {
                        let is_dir = ent.file_type().map(|t| t.is_dir()).unwrap_or(false);
                        rows.push(format!("{}{}", ent.file_name().to_string_lossy(), if is_dir { "/" } else { "" }));
                    }
                    rows.sort();
                    (rows.join("\n"), false, Vec::new())
                }
                Err(e) => (format!("List dir failed: {e}"), true, Vec::new()),
            }
        }
        "jac__grep" => {
            let pattern = args
                .get("pattern")
                .or_else(|| args.get("query"))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let sub_path = args
                .get("path")
                .and_then(|x| x.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let glob = args
                .get("glob")
                .and_then(|x| x.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let ci = args.get("case_insensitive").and_then(|x| x.as_bool()).unwrap_or(false);
            let lit = args.get("literal").and_then(|x| x.as_bool()).unwrap_or(false);
            let max_res = args.get("max_results").and_then(|x| x.as_u64()).unwrap_or(60) as usize;
            let cwd_p = PathBuf::from(cwd);
            match tokio::task::spawn_blocking(move || {
                crate::search::workspace_grep(
                    &cwd_p,
                    &pattern,
                    sub_path.as_deref(),
                    glob.as_deref(),
                    ci,
                    lit,
                    max_res,
                )
            })
            .await
            {
                Ok(Ok(report)) => (report, false, Vec::new()),
                Ok(Err(e)) => (format!("Grep error: {e}"), true, Vec::new()),
                Err(e) => (format!("Grep task panic: {e}"), true, Vec::new()),
            }
        }
        "jac__web_search" => {
            let q = args.get("query").and_then(|x| x.as_str()).unwrap_or("");
            let max_res = args.get("max_results").and_then(|x| x.as_u64()).unwrap_or(8) as usize;
            let cfg_now = JacConfig::load();
            match crate::search::web_search(http, &cfg_now, q, max_res).await {
                Ok(report) => (report, false, Vec::new()),
                Err(e) => (format!("Web search error: {e}"), true, Vec::new()),
            }
        }
        "jac__fetch_url" => {
            let url = args.get("url").and_then(|x| x.as_str()).unwrap_or("");
            let max_chars = args.get("max_chars").and_then(|x| x.as_u64()).unwrap_or(12_000) as usize;
            match crate::search::fetch_url(http, url, max_chars).await {
                Ok(report) => (report, false, Vec::new()),
                Err(e) => (format!("Fetch URL error: {e}"), true, Vec::new()),
            }
        }
        "jac__run_shell" => {
            let raw_cmd_str = args.get("command").and_then(|x| x.as_str()).unwrap_or("");
            #[cfg(not(windows))]
            let cmd_str = raw_cmd_str.replace("\r\n", "\n").replace('\r', "\n");
            #[cfg(windows)]
            let cmd_str = raw_cmd_str.to_string();
            let timeout_sec = args
                .get("timeout_sec")
                .and_then(|x| x.as_u64())
                .unwrap_or(60)
                .clamp(5, 300);
            let dir = cwd.to_string();
            #[cfg(windows)]
            let mut cmd = {
                // Keep normal native-command stderr (e.g. python unittest, git, cargo) clean
                // without PowerShell 5.1 wrapping it in NativeCommandError stack traces.
                let wrapped = format!(
                    "$ErrorActionPreference = 'Continue'; [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; {cmd_str}"
                );
                let mut c = tokio::process::Command::new("powershell.exe");
                c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &wrapped]);
                c.creation_flags(0x08000000);
                c
            };
            #[cfg(not(windows))]
            let mut cmd = {
                let shell = if Path::new("/bin/bash").is_file() {
                    "/bin/bash"
                } else if Path::new("/bin/zsh").is_file() {
                    "/bin/zsh"
                } else {
                    "/bin/sh"
                };
                let mut c = tokio::process::Command::new(shell);
                // Non-login `-c` avoids Pop!_OS `/etc/profile.d/im-config_wayland.sh` 10-fork storm on every tool call.
                c.args(["-c", &cmd_str]);
                #[cfg(unix)]
                c.process_group(0);
                let cur_path = std::env::var("PATH").unwrap_or_default();
                let home = std::env::var("HOME").unwrap_or_default();
                c.env("PATH", format!("{home}/.local/bin:{home}/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:{cur_path}"));
                c.env("PYGAME_HIDE_SUPPORT_PROMPT", "1");
                if std::env::var_os("WAYLAND_DISPLAY").is_some() && std::env::var_os("SDL_VIDEODRIVER").is_none() {
                    c.env("SDL_VIDEODRIVER", "wayland");
                }
                if std::env::var_os("DRI_PRIME").is_none() {
                    if let Some(prime) = detect_linux_connected_dri_prime() {
                        c.env("DRI_PRIME", prime);
                    }
                }
                c
            };
            cmd.current_dir(&dir)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);

            match cmd.spawn() {
                Err(e) => (format!("Shell error: {e}"), true, Vec::new()),
                Ok(mut child) => {
                    let child_pid = child.id();
                    #[cfg(windows)]
                    if let Some(pid) = child_pid {
                        crate::job::assign_to_global_job(pid);
                    }
                    let kill_tree = |pid_opt: Option<u32>| {
                        #[cfg(windows)]
                        if let Some(pid) = pid_opt {
                            use std::os::windows::process::CommandExt;
                            let _ = std::process::Command::new("taskkill")
                                .args(["/F", "/T", "/PID", &pid.to_string()])
                                .creation_flags(0x08000000)
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null())
                                .status();
                        }
                        #[cfg(unix)]
                        if let Some(pid) = pid_opt {
                            unsafe {
                                let _ = libc::kill(-(pid as i32), libc::SIGKILL);
                            }
                        }
                    };
                    let stdout_pipe = child.stdout.take();
                    let stderr_pipe = child.stderr.take();
                    let out_acc = Arc::new(parking_lot::Mutex::new(Vec::<u8>::new()));
                    let err_acc = Arc::new(parking_lot::Mutex::new(Vec::<u8>::new()));
                    let out_acc_c = out_acc.clone();
                    let err_acc_c = err_acc.clone();
                    let read_stdout = tokio::spawn(async move {
                        if let Some(mut s) = stdout_pipe {
                            use tokio::io::AsyncReadExt;
                            let mut chunk = [0u8; 4096];
                            while let Ok(n) = s.read(&mut chunk).await {
                                if n == 0 {
                                    break;
                                }
                                let mut g = out_acc_c.lock();
                                let rem = (512 * 1024usize).saturating_sub(g.len());
                                if rem == 0 {
                                    break;
                                }
                                g.extend_from_slice(&chunk[..n.min(rem)]);
                            }
                        }
                    });
                    let read_stderr = tokio::spawn(async move {
                        if let Some(mut s) = stderr_pipe {
                            use tokio::io::AsyncReadExt;
                            let mut chunk = [0u8; 4096];
                            while let Ok(n) = s.read(&mut chunk).await {
                                if n == 0 {
                                    break;
                                }
                                let mut g = err_acc_c.lock();
                                let rem = (512 * 1024usize).saturating_sub(g.len());
                                if rem == 0 {
                                    break;
                                }
                                g.extend_from_slice(&chunk[..n.min(rem)]);
                            }
                        }
                    });
                    let wait_res = tokio::select! {
                        biased;
                        _ = wait_abort(abort) => {
                            kill_tree(child_pid);
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            Err("Command aborted by user".to_string())
                        }
                        _ = tokio::time::sleep(Duration::from_secs(timeout_sec)) => {
                            kill_tree(child_pid);
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            Err(format!("Shell command timed out after {timeout_sec}s"))
                        }
                        st = child.wait() => {
                            st.map_err(|e| format!("Shell wait error: {e}"))
                        }
                    };
                    match wait_res {
                        Err(msg) => {
                            read_stdout.abort();
                            read_stderr.abort();
                            (msg, true, Vec::new())
                        }
                        Ok(status) => {
                            // Never deadlock if a detached background GUI/daemon inherited stdout/stderr:
                            // drain up to 150 ms after shell exit, then explicitly abort reader tasks to close pipe FDs.
                            let out_abort = read_stdout.abort_handle();
                            let err_abort = read_stderr.abort_handle();
                            if tokio::time::timeout(
                                Duration::from_millis(150),
                                async {
                                    let _ = read_stdout.await;
                                    let _ = read_stderr.await;
                                },
                            )
                            .await
                            .is_err()
                            {
                                out_abort.abort();
                                err_abort.abort();
                            }
                            let stdout_bytes = std::mem::take(&mut *out_acc.lock());
                            let stderr_bytes = std::mem::take(&mut *err_acc.lock());
                            let mut out = String::from_utf8_lossy(&stdout_bytes).to_string();
                            let err = String::from_utf8_lossy(&stderr_bytes);
                            if !err.trim().is_empty() {
                                if !out.is_empty() {
                                    out.push_str("\n[stderr]\n");
                                }
                                out.push_str(&err);
                            }
                            let mut clipped = clip_head_tail(&out, 3_000, 9_000);
                            if clipped.trim().is_empty() {
                                clipped = format!(
                                    "(command exited with code {} and produced no output)",
                                    status.code().unwrap_or(-1)
                                );
                            }
                            (clipped, !status.success(), Vec::new())
                        }
                    }
                }
            }
        }
        "jac__recall" => {
            let q = args.get("query").and_then(|x| x.as_str()).unwrap_or("");
            let limit = args
                .get("max_hits")
                .and_then(|x| x.as_u64())
                .unwrap_or(10)
                .clamp(1, 25) as usize;
            (storage::search_recall(q, limit), false, Vec::new())
        }
        "jac__pcb_state" => {
            if args.get("reset").and_then(|x| x.as_bool()).unwrap_or(false) {
                match call_pcb_rpc(http, "reset", json!({})).await {
                    Ok(_) => {
                        emit(tx, wake, UiEvent::PcbUpdated);
                        ("Cleared schematic and PCB session.".into(), false, Vec::new())
                    }
                    Err(e) => (format!("PCB reset failed: {e}"), true, Vec::new()),
                }
            } else {
                match call_pcb_rpc(http, "get_context", json!({})).await {
                    Ok(v) => {
                        let ctx = v.get("context").and_then(|x| x.as_str()).unwrap_or("");
                        (ctx.to_string(), false, Vec::new())
                    }
                    Err(e) => (format!("PCB state failed: {e}"), true, Vec::new()),
                }
            }
        }
        "jac__pcb_add_component" => {
            let mut props = serde_json::Map::new();
            for k in ["value", "footprint", "lcsc"] {
                if let Some(val) = args.get(k).and_then(|x| x.as_str()) {
                    props.insert(k.to_string(), Value::String(val.to_string()));
                }
            }
            let rpc_args = json!({
                "type": args.get("type").and_then(|x| x.as_str()).unwrap_or(""),
                "ref": args.get("ref").and_then(|x| x.as_str()),
                "x": args.get("x").and_then(|x| x.as_f64()).unwrap_or(0.0),
                "y": args.get("y").and_then(|x| x.as_f64()).unwrap_or(0.0),
                "rotation": args.get("rotation").and_then(|x| x.as_f64()).unwrap_or(0.0),
                "properties": if props.is_empty() { Value::Null } else { Value::Object(props) },
            });
            match call_pcb_rpc(http, "add_component", rpc_args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    let comp = v.get("component").cloned().unwrap_or(Value::Null);
                    let refdes = comp.get("ref").and_then(|x| x.as_str()).unwrap_or("?");
                    let id = comp.get("id").and_then(|x| x.as_str()).unwrap_or("?");
                    let ctype = comp.get("type").and_then(|x| x.as_str()).unwrap_or("?");
                    let val = comp.get("properties").and_then(|p| p.get("value")).and_then(|x| x.as_str()).unwrap_or("");
                    let lcsc = comp.get("properties").and_then(|p| p.get("lcsc")).and_then(|x| x.as_str()).unwrap_or("");
                    let pins = v
                        .get("pins")
                        .and_then(|x| x.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|p| p.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    (format!("Placed {refdes} (id={id}, type={ctype}, value={val}, lcsc={lcsc}, pins=[{pins}])"), false, Vec::new())
                }
                Err(e) => (format!("add_component failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_search_library" => {
            match call_pcb_rpc(http, "search_kicad_library", args).await {
                Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false, Vec::new()),
                Err(e) => (format!("search_kicad_library failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_add_kicad_symbol" => {
            match call_pcb_rpc(http, "add_kicad_symbol", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    let comp = v.get("component").cloned().unwrap_or(Value::Null);
                    let refdes = comp.get("ref").and_then(|x| x.as_str()).unwrap_or("?");
                    let ctype = comp.get("type").and_then(|x| x.as_str()).unwrap_or("?");
                    let fp = v.get("footprint").and_then(|x| x.as_str()).unwrap_or("");
                    let fp_ok = v.get("footprint_found").and_then(|x| x.as_bool()).unwrap_or(false);
                    let pin_map = serde_json::to_string(&v.get("pin_map").cloned().unwrap_or(Value::Null)).unwrap_or_default();
                    (
                        format!("Placed KiCad symbol {refdes} ({ctype}, footprint={fp}, fp_found={fp_ok})\nPins: {pin_map}"),
                        false,
                        Vec::new(),
                    )
                }
                Err(e) => (format!("add_kicad_symbol failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_placement_audit" => {
            let opt = args.get("optimize").and_then(|x| x.as_bool()).unwrap_or(false);
            let mut opt_note = String::new();
            if opt {
                if let Ok(ov) = call_pcb_rpc(http, "optimize_placement", json!({"passes": 2})).await {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    opt_note = format!("Optimization: {}\n", serde_json::to_string(&ov).unwrap_or_default());
                }
            }
            match call_pcb_rpc(http, "placement_audit", json!({})).await {
                Ok(v) => (format!("{opt_note}{}", serde_json::to_string_pretty(&v).unwrap_or_default()), false, Vec::new()),
                Err(e) => (format!("placement_audit failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_place_near_pin" => {
            match call_pcb_rpc(http, "place_near_pin", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    let summary = json!({
                        "ok": v.get("ok"),
                        "placed": v.get("placed"),
                        "anchor": v.get("anchor"),
                        "distance_mm": v.get("distance_mm"),
                        "rotation": v.get("rotation"),
                        "rerouted_nets": v.get("rerouted_nets"),
                        "drc_diff": v.get("drc_diff"),
                        "error": v.get("error"),
                    });
                    (serde_json::to_string_pretty(&summary).unwrap_or_default(), !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false), Vec::new())
                }
                Err(e) => (format!("place_near_pin failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_route_nets" => {
            match call_pcb_rpc(http, "route_nets", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    let summary = json!({
                        "ok": v.get("ok"),
                        "routed_nets": v.get("routed_nets"),
                        "drc_diff": v.get("drc_diff"),
                        "error": v.get("error"),
                    });
                    (serde_json::to_string_pretty(&summary).unwrap_or_default(), !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false), Vec::new())
                }
                Err(e) => (format!("route_nets failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_ripup_nets" => {
            match call_pcb_rpc(http, "ripup_nets", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    let summary = json!({
                        "ok": v.get("ok"),
                        "ripped_tracks": v.get("ripped_tracks"),
                        "nets": v.get("nets"),
                        "error": v.get("error"),
                    });
                    (serde_json::to_string_pretty(&summary).unwrap_or_default(), !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false), Vec::new())
                }
                Err(e) => (format!("ripup_nets failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_set_fab_profile" => {
            match call_pcb_rpc(http, "set_fab_profile", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    (serde_json::to_string_pretty(&v).unwrap_or_default(), !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false), Vec::new())
                }
                Err(e) => (format!("set_fab_profile failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_set_board_constraints" => {
            match call_pcb_rpc(http, "set_board_constraints", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    (serde_json::to_string_pretty(&v).unwrap_or_default(), !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false), Vec::new())
                }
                Err(e) => (format!("set_board_constraints failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_set_diff_pair" => {
            match call_pcb_rpc(http, "set_diff_pair", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    (serde_json::to_string_pretty(&v).unwrap_or_default(), !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false), Vec::new())
                }
                Err(e) => (format!("set_diff_pair failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_add_fiducials" => {
            match call_pcb_rpc(http, "add_fiducials", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    (serde_json::to_string_pretty(&v).unwrap_or_default(), !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false), Vec::new())
                }
                Err(e) => (format!("add_fiducials failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_lookup_lcsc_part" => {
            match call_pcb_rpc(http, "lookup_lcsc_part", args).await {
                Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false), Vec::new()),
                Err(e) => (format!("lookup_lcsc_part failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_run_kicad_erc" => {
            match call_pcb_rpc(http, "run_kicad_erc", args).await {
                Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false), Vec::new()),
                Err(e) => (format!("run_kicad_erc failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_ee_sanity_check" => {
            match call_pcb_rpc(http, "ee_sanity_check", args).await {
                Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false, Vec::new()),
                Err(e) => (format!("ee_sanity_check failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_flip_component" => {
            match call_pcb_rpc(http, "flip_component", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    (serde_json::to_string_pretty(&v).unwrap_or_default(), !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false), Vec::new())
                }
                Err(e) => (format!("flip_component failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_add_split_zone" => {
            match call_pcb_rpc(http, "add_split_zone", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    (serde_json::to_string_pretty(&v).unwrap_or_default(), !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false), Vec::new())
                }
                Err(e) => (format!("add_split_zone failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_add_board_cutout" => {
            match call_pcb_rpc(http, "add_board_cutout", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    (serde_json::to_string_pretty(&v).unwrap_or_default(), !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false), Vec::new())
                }
                Err(e) => (format!("add_board_cutout failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_shove_move" => {
            match call_pcb_rpc(http, "shove_move_component", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    let summary = json!({
                        "ok": v.get("ok"), "ref": v.get("ref"),
                        "shoved_nets": v.get("shoved_nets"),
                        "untouched_tracks": v.get("untouched_tracks"),
                        "elapsed_ms": v.get("elapsed_ms"),
                        "failed": v.get("failed"),
                    });
                    (serde_json::to_string_pretty(&summary).unwrap_or_default(), !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false), Vec::new())
                }
                Err(e) => (format!("shove_move failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_sync_kicad_live" => {
            match call_pcb_rpc(http, "sync_kicad_live", args).await {
                Ok(v) => {
                    if v.get("changed").and_then(|x| x.as_bool()).unwrap_or(false)
                        || v.get("action").and_then(|x| x.as_str()) == Some("pulled")
                    {
                        emit(tx, wake, UiEvent::PcbUpdated);
                    }
                    (serde_json::to_string_pretty(&v).unwrap_or_default(), !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false), Vec::new())
                }
                Err(e) => (format!("sync_kicad_live failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_build_circuit" => {
            match call_pcb_rpc(http, "build_circuit", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    let placed = v.get("placed").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                    let wires_added = v.get("wires_added").and_then(|x| x.as_u64()).unwrap_or(0);
                    let n_nets = v.get("n_nets").and_then(|x| x.as_u64()).unwrap_or(0);
                    let comp_errs = v.get("comp_errors").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                    let wire_errs = v.get("wire_errors").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                    let mut lines = vec![format!(
                        "Built circuit: {} parts placed, {} wires connected ({} nets).",
                        placed.len(),
                        wires_added,
                        n_nets
                    )];
                    for p in &placed {
                        let r = p.get("ref").and_then(|x| x.as_str()).unwrap_or("?");
                        let t = p.get("type").and_then(|x| x.as_str()).unwrap_or("?");
                        let val = p.get("value").and_then(|x| x.as_str()).unwrap_or("");
                        let lcsc = p.get("lcsc").and_then(|x| x.as_str()).unwrap_or("");
                        let pins = p
                            .get("pins")
                            .and_then(|x| x.as_array())
                            .map(|a| a.iter().filter_map(|s| s.as_str()).collect::<Vec<_>>().join(", "))
                            .unwrap_or_default();
                        lines.push(format!("  {r} ({t}, {val}, lcsc={lcsc}) pins=[{pins}]"));
                    }
                    if let Some(rt) = v.get("route").filter(|x| !x.is_null()) {
                        let engine = rt.get("engine").and_then(|x| x.as_str()).unwrap_or("router");
                        let ms = rt.get("elapsed_ms").and_then(|x| x.as_f64()).unwrap_or(0.0);
                        let routed = rt.get("routed").and_then(|x| x.as_u64()).unwrap_or(0);
                        let vias = rt.get("n_vias").and_then(|x| x.as_u64()).unwrap_or(0);
                        let failed = rt.get("failed").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                        lines.push(format!(
                            "Auto-route ({engine}, {ms:.0}ms): {routed} connections, {vias} vias, {} failed{}",
                            failed.len(),
                            if failed.is_empty() {
                                String::new()
                            } else {
                                format!(": {}", serde_json::to_string(&failed).unwrap_or_default())
                            }
                        ));
                        if let Some(dps) = rt.get("diff_pairs").and_then(|x| x.as_array()) {
                            for dp in dps {
                                let nm = dp.get("name").and_then(|x| x.as_str()).unwrap_or("DP");
                                let ohm = dp.get("target_ohm").and_then(|x| x.as_f64()).unwrap_or(90.0);
                                let skew = dp.get("skew_mm").and_then(|x| x.as_f64()).unwrap_or(0.0);
                                let lp = dp.get("pos_len_mm").and_then(|x| x.as_f64()).unwrap_or(0.0);
                                let ln = dp.get("neg_len_mm").and_then(|x| x.as_f64()).unwrap_or(0.0);
                                lines.push(format!("  DiffPair {nm} ({ohm:.0} ohm): P={lp:.2}mm N={ln:.2}mm skew={skew:.3}mm"));
                            }
                        }
                    }
                    if let Some(pa) = v.get("placement_audit").filter(|x| !x.is_null()) {
                        let grade = pa.get("grade").and_then(|x| x.as_str()).unwrap_or("?");
                        let hpwl = pa.get("hpwl_mm").and_then(|x| x.as_f64()).unwrap_or(0.0);
                        let xings = pa.get("airwire_crossings").and_then(|x| x.as_u64()).unwrap_or(0);
                        let ww = pa.get("wrong_way_parts").and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(0);
                        lines.push(format!("Placement Audit: Grade {grade} (HPWL={hpwl:.1}mm, crossings={xings}, wrong_way={ww})"));
                    }
                    if let Some(ee) = v.get("ee_sanity") {
                        if let Some(s) = ee.get("summary").and_then(|x| x.as_str()) {
                            lines.push(s.to_string());
                        }
                    }
                    if let Some(erc) = v.get("erc") {
                        let errs = erc.get("errors").and_then(|x| x.as_u64()).unwrap_or(0);
                        let warns = erc.get("warnings").and_then(|x| x.as_u64()).unwrap_or(0);
                        lines.push(format!("ERC: {errs} errors, {warns} warnings."));
                    }
                    if !comp_errs.is_empty() {
                        lines.push(format!("Component errors: {}", serde_json::to_string(&comp_errs).unwrap_or_default()));
                    }
                    if !wire_errs.is_empty() {
                        lines.push(format!("Wire errors: {}", serde_json::to_string(&wire_errs).unwrap_or_default()));
                    }
                    let has_err = !comp_errs.is_empty() || !wire_errs.is_empty();
                    (lines.join("\n"), has_err, Vec::new())
                }
                Err(e) => (format!("build_circuit failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_add_wire" => {
            match call_pcb_rpc(http, "add_wire", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    let net = v.get("wire").and_then(|w| w.get("net")).and_then(|x| x.as_str()).unwrap_or("?");
                    let n_nets = v.get("n_nets").and_then(|x| x.as_u64()).unwrap_or(0);
                    (format!("Connected wire on net \"{net}\" (total nets: {n_nets})"), false, Vec::new())
                }
                Err(e) => (format!("add_wire failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_remove_component" => {
            match call_pcb_rpc(http, "remove_component", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    let n = v.get("n_components").and_then(|x| x.as_u64()).unwrap_or(0);
                    (format!("Removed component ({n} remaining)."), false, Vec::new())
                }
                Err(e) => (format!("remove_component failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_auto_layout" => {
            let view = args.get("view").and_then(|x| x.as_str()).unwrap_or("both");
            let mut msgs = Vec::new();
            let mut had_err = false;
            if view == "both" || view == "schematic" {
                match call_pcb_rpc(http, "auto_place_sch", json!({})).await {
                    Ok(v) => msgs.push(format!("Schematic placed ({} parts)", v.get("placed").and_then(|x| x.as_u64()).unwrap_or(0))),
                    Err(e) => { had_err = true; msgs.push(format!("Schematic layout err: {e}")); }
                }
            }
            if view == "both" || view == "pcb" {
                match call_pcb_rpc(http, "auto_place_pcb", json!({})).await {
                    Ok(v) => msgs.push(format!("PCB placed ({} parts)", v.get("placed").and_then(|x| x.as_u64()).unwrap_or(0))),
                    Err(e) => { had_err = true; msgs.push(format!("PCB layout err: {e}")); }
                }
            }
            if !had_err {
                emit(tx, wake, UiEvent::PcbUpdated);
            }
            (msgs.join(" | "), had_err, Vec::new())
        }
        "jac__pcb_auto_route" => {
            match call_pcb_rpc(http, "auto_route_all", json!({})).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    let routed = v.get("routed").and_then(|x| x.as_u64()).unwrap_or(0);
                    let vias = v.get("n_vias").and_then(|x| x.as_u64()).unwrap_or(0);
                    let failed = v.get("failed").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                    let fail_str = if failed.is_empty() {
                        "0 failed".to_string()
                    } else {
                        format!("{} failed: {}", failed.len(), serde_json::to_string(&failed).unwrap_or_default())
                    };
                    (format!("2-layer A* routed {routed} connections ({vias} vias, {fail_str})."), false, Vec::new())
                }
                Err(e) => (format!("auto_route_all failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_add_zone" => {
            let rpc_args = json!({
                "layer": args.get("layer").and_then(|x| x.as_i64()).unwrap_or(1),
                "net": args.get("net").and_then(|x| x.as_str()).unwrap_or("GND"),
            });
            match call_pcb_rpc(http, "add_zone", rpc_args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    let zid = v.get("id").and_then(|x| x.as_str()).unwrap_or("?");
                    let lay = if args.get("layer").and_then(|x| x.as_i64()).unwrap_or(1) == 0 { "F.Cu" } else { "B.Cu" };
                    let net = args.get("net").and_then(|x| x.as_str()).unwrap_or("GND");
                    (format!("Added {net} copper pour ({zid}) on {lay}."), false, Vec::new())
                }
                Err(e) => (format!("add_zone failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_rules" => {
            let scene = args.get("scene").and_then(|x| x.as_str());
            let query = args.get("query").and_then(|x| x.as_str());
            let priority = args.get("priority").and_then(|x| x.as_str());
            let limit = args.get("limit").and_then(|x| x.as_u64()).unwrap_or(12) as usize;
            let res = crate::pcb_rules::retrieve_rules(scene, query, priority, limit);
            (serde_json::to_string_pretty(&res).unwrap_or_default(), false, Vec::new())
        }
        "jac__pcb_audit" => {
            match ensure_pcb_server(http).await {
                Ok(()) => match http
                    .get(format!("{PCB_SERVER_URL}/api/board"))
                    .timeout(std::time::Duration::from_secs(10))
                    .send()
                    .await
                {
                    Ok(resp) => match resp.json::<Value>().await {
                        Ok(board) => {
                            let report = crate::pcb_rules::audit_board_json(&board);
                            (serde_json::to_string_pretty(&report).unwrap_or_default(), false, Vec::new())
                        }
                        Err(e) => (format!("pcb_audit parse error: {e}"), true, Vec::new()),
                    },
                    Err(e) => (format!("pcb_audit fetch failed: {e}"), true, Vec::new()),
                },
                Err(e) => (format!("pcb_audit server start failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_erc" => {
            match call_pcb_rpc(http, "run_erc", json!({})).await {
                Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false, Vec::new()),
                Err(e) => (format!("run_erc failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_view_3d" => {
            let enabled = args.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true);
            let side = args
                .get("side")
                .and_then(|x| x.as_str())
                .unwrap_or("iso")
                .to_string();
            emit(
                tx,
                wake,
                UiEvent::PcbView3d {
                    enabled,
                    side: side.clone(),
                },
            );
            (
                if enabled {
                    format!("Switched PCB panel to 3D view ({side}).")
                } else {
                    "Switched PCB panel back to 2D copper view.".into()
                },
                false,
                Vec::new(),
            )
        }
        "jac__pcb_kicad_drc" => {
            match call_pcb_rpc(http, "run_kicad_drc", args).await {
                Ok(v) => {
                    emit(tx, wake, UiEvent::PcbUpdated);
                    let compact = json!({
                        "kicad_version": v.get("kicad_version"),
                        "errors": v.get("errors"),
                        "warnings": v.get("warnings"),
                        "unconnected": v.get("unconnected"),
                        "summary_by_type": v.get("summary_by_type"),
                        "pcb_path": v.get("pcb_path"),
                        "violations": v.get("violations").and_then(|x| x.as_array()).map(|a| a.iter().take(15).cloned().collect::<Vec<_>>()),
                        "unconnected_items": v.get("unconnected_items").and_then(|x| x.as_array()).map(|a| a.iter().take(15).cloned().collect::<Vec<_>>()),
                    });
                    (serde_json::to_string_pretty(&compact).unwrap_or_default(), false, Vec::new())
                }
                Err(e) => (format!("run_kicad_drc failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_export" => {
            let fmt = args.get("format").and_then(|x| x.as_str()).unwrap_or("pcb").to_string();
            let rpc_tool = match fmt.as_str() {
                "schematic" => "export_kicad",
                "bom" => "export_bom",
                "render" => "render_board_png",
                _ => "export_pcb",
            };
            match call_pcb_rpc(http, rpc_tool, args).await {
                Ok(v) => {
                    let mut imgs = Vec::new();
                    if fmt == "render" {
                        if let Some(p) = v.get("path").and_then(|x| x.as_str()) {
                            imgs.push(p.to_string());
                        }
                    }
                    (serde_json::to_string_pretty(&v).unwrap_or_default(), false, imgs)
                }
                Err(e) => (format!("PCB export ({fmt}) failed: {e}"), true, Vec::new()),
            }
        }
        "jac__sim_bench_to_pcb" => {
            let sim_url = args.get("sim_url").and_then(|x| x.as_str()).unwrap_or("http://127.0.0.1:8080");
            let auto_route = args.get("auto_route").and_then(|x| x.as_bool()).unwrap_or(true);
            let add_gnd_pour = args.get("add_gnd_pour").and_then(|x| x.as_bool()).unwrap_or(true);
            let run_drc = args.get("run_drc").and_then(|x| x.as_bool()).unwrap_or(true);
            match import_sim_bench_to_pcb(http, sim_url, auto_route, add_gnd_pour, run_drc).await {
                Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false, Vec::new()),
                Err(e) => (format!("sim_bench_to_pcb failed: {e}"), true, Vec::new()),
            }
        }
        "jac__verify_pcb_copper_in_sim" => {
            let apply = args.get("apply_to_sim").and_then(|x| x.as_bool()).unwrap_or(true);
            let restore = args.get("restore_sim").and_then(|x| x.as_bool()).unwrap_or(false);
            let sim_url = args.get("sim_url").and_then(|x| x.as_str()).unwrap_or("http://127.0.0.1:8080");
            let rpc_args = json!({
                "apply_to_sim": apply,
                "restore_sim": restore,
                "sim_url": sim_url,
            });
            match call_pcb_rpc(http, "verify_copper_connectivity", rpc_args).await {
                Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false, Vec::new()),
                Err(e) => (format!("verify_copper_connectivity failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_import_kicad" => {
            match call_pcb_rpc(http, "import_kicad_pcb", args).await {
                Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false, Vec::new()),
                Err(e) => (format!("import_kicad_pcb failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_checkpoint" => {
            let act = args.get("action").and_then(|x| x.as_str()).unwrap_or("list").to_string();
            let rpc = match act.as_str() {
                "save" => "create_checkpoint",
                "diff" => "diff_checkpoint",
                "restore" => "restore_checkpoint",
                _ => "list_checkpoints",
            };
            match call_pcb_rpc(http, rpc, args).await {
                Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false, Vec::new()),
                Err(e) => (format!("pcb checkpoint ({act}) failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_fab_pack" => {
            if let Some(l) = args.get("layers").and_then(|x| x.as_u64()) {
                let _ = call_pcb_rpc(http, "set_stackup", json!({"layers": l})).await;
            }
            match call_pcb_rpc(http, "export_fab_pack", args).await {
                Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false, Vec::new()),
                Err(e) => (format!("export_fab_pack failed: {e}"), true, Vec::new()),
            }
        }
        "jac__pcb_enclosure_check" => {
            let rpc = if args.get("path").and_then(|x| x.as_str()).is_some() {
                "load_enclosure_mesh"
            } else {
                "generate_enclosure_box"
            };
            match call_pcb_rpc(http, rpc, args).await {
                Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false, Vec::new()),
                Err(e) => (format!("enclosure check failed: {e}"), true, Vec::new()),
            }
        }
        _ => (format!("Unknown tool: {name}"), true, Vec::new()),
    }
}

/// Phase 1 HIL Bridge: Import the live Renode bare-chip bench system (:8080) directly into
/// JAC's KiCad 10 Schematic & PCB server (:5051), mapping real KiCad 10 footprints, wiring all
/// nets, auto-placing, pouring B.Cu GND, 2-layer A* routing, and running KiCad CLI DRC.
pub async fn import_sim_bench_to_pcb(
    http: &reqwest::Client,
    sim_url: &str,
    auto_route: bool,
    add_gnd_pour: bool,
    run_drc: bool,
) -> std::result::Result<Value, String> {
    let args = json!({
        "sim_url": sim_url,
        "auto_route": auto_route,
        "add_gnd_pour": add_gnd_pour,
        "run_drc": run_drc,
    });
    call_pcb_rpc(http, "import_from_sim_bench", args)
        .await
        .map_err(|e| format!("{e}"))
}

fn resolve_path(cwd: &str, p: &str) -> PathBuf {
    let trimmed = p.trim();
    if trimmed.is_empty() {
        return PathBuf::from(cwd);
    }
    if trimmed == "~" {
        if let Some(h) = dirs::home_dir() {
            return h;
        }
    } else if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        if let Some(h) = dirs::home_dir() {
            return h.join(rest);
        }
    }
    let pb = PathBuf::from(trimmed);
    if pb.is_absolute() {
        pb
    } else {
        Path::new(cwd).join(pb)
    }
}

fn encode_image_for_http(raw: &str) -> String {
    if raw.starts_with("data:") || raw.starts_with("http://") || raw.starts_with("https://") {
        return raw.to_string();
    }
    let clean = raw
        .strip_prefix("file:///")
        .unwrap_or(raw)
        .replace("%20", " ");
    let p = Path::new(&clean);
    if let Ok(dyn_img) = image::open(p) {
        let rgb = dyn_img.to_rgb8();
        let (w, h) = rgb.dimensions();
        let resized = if w.max(h) > 1536 {
            let scale = 1536.0f32 / (w.max(h) as f32);
            let nw = ((w as f32) * scale).round().max(1.0) as u32;
            let nh = ((h as f32) * scale).round().max(1.0) as u32;
            image::imageops::resize(&rgb, nw, nh, image::imageops::FilterType::Triangle)
        } else {
            rgb
        };
        let mut jpeg_buf = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg_buf, 82);
        if enc
            .encode(
                resized.as_raw(),
                resized.width(),
                resized.height(),
                image::ExtendedColorType::Rgb8,
            )
            .is_ok()
        {
            use base64::Engine as _;
            let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg_buf);
            return format!("data:image/jpeg;base64,{b64}");
        }
    }
    let Ok(bytes) = std::fs::read(p) else {
        return raw.to_string();
    };
    let mime = match p
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => "image/png",
    };
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    format!("data:{mime};base64,{b64}")
}

pub(crate) fn summarize_tool_call(name: &str, args: &Value) -> String {
    let raw = match name {
        "jac__pcb_add_wire" => {
            let fc = args.get("from_comp").and_then(|x| x.as_str()).unwrap_or("");
            let fp = args.get("from_pin").and_then(|x| x.as_str()).unwrap_or("");
            let tc = args.get("to_comp").and_then(|x| x.as_str()).unwrap_or("");
            let tp = args.get("to_pin").and_then(|x| x.as_str()).unwrap_or("");
            let net = args.get("net").and_then(|x| x.as_str()).unwrap_or("");
            if !fc.is_empty() && !tc.is_empty() {
                if !net.is_empty() {
                    format!("{fc}.{fp} -> {tc}.{tp} ({net})")
                } else {
                    format!("{fc}.{fp} -> {tc}.{tp}")
                }
            } else {
                net.to_string()
            }
        }
        "jac__pcb_add_component" => {
            let ctype = args.get("type").and_then(|x| x.as_str()).unwrap_or("");
            let val = args.get("value").and_then(|x| x.as_str()).unwrap_or("");
            let r = args.get("ref").and_then(|x| x.as_str()).unwrap_or("");
            match (r.is_empty(), val.is_empty()) {
                (false, false) => format!("{r}: {ctype} ({val})"),
                (false, true) => format!("{r}: {ctype}"),
                (true, false) => format!("{ctype} ({val})"),
                (true, true) => ctype.to_string(),
            }
        }
        "jac__pcb_search_library" => args.get("query").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        "jac__pcb_add_kicad_symbol" => args.get("lib_id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        "jac__pcb_placement_audit" => if args.get("optimize").and_then(|x| x.as_bool()).unwrap_or(false) {
            "optimize + audit".to_string()
        } else {
            "audit".to_string()
        },
        "jac__pcb_place_near_pin" => {
            let c = args.get("comp").and_then(|x| x.as_str()).unwrap_or("?");
            let a = args.get("anchor").and_then(|x| x.as_str()).unwrap_or("?");
            let p = args.get("pin").and_then(|x| x.as_str()).unwrap_or("?");
            format!("{c} -> {a}.{p}")
        }
        "jac__pcb_route_nets" => {
            let ns: Vec<&str> = args.get("nets").and_then(|x| x.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str()).collect()).unwrap_or_default();
            ns.join(", ")
        }
        "jac__pcb_ripup_nets" => {
            let ns: Vec<&str> = args.get("nets").and_then(|x| x.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str()).collect()).unwrap_or_default();
            ns.join(", ")
        }
        "jac__pcb_set_fab_profile" => args.get("fab").and_then(|x| x.as_str()).unwrap_or("jlcpcb").to_string(),
        "jac__pcb_set_board_constraints" => args.get("title").and_then(|x| x.as_str()).unwrap_or("board constraints").to_string(),
        "jac__pcb_set_diff_pair" => format!(
            "{}/{} ({:.0}Ω)",
            args.get("pos_net").and_then(|x| x.as_str()).unwrap_or("P"),
            args.get("neg_net").and_then(|x| x.as_str()).unwrap_or("N"),
            args.get("target_ohm").and_then(|x| x.as_f64()).unwrap_or(90.0),
        ),
        "jac__pcb_add_fiducials" => format!("{}x fiducials", args.get("count").and_then(|x| x.as_i64()).unwrap_or(3)),
        "jac__pcb_lookup_lcsc_part" => args.get("query").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        "jac__pcb_run_kicad_erc" => "KiCad 9 ERC".to_string(),
        "jac__pcb_ee_sanity_check" => "EE math & sanity".to_string(),
        "jac__pcb_flip_component" => format!("flip {}", args.get("comp").and_then(|x| x.as_str()).unwrap_or("?")),
        "jac__pcb_add_split_zone" => format!("{}/{}", args.get("net_a").and_then(|x| x.as_str()).unwrap_or("DGND"), args.get("net_b").and_then(|x| x.as_str()).unwrap_or("AGND")),
        "jac__pcb_add_board_cutout" => "board cutout".to_string(),
        "jac__pcb_shove_move" => format!("shove {}", args.get("comp").and_then(|x| x.as_str()).unwrap_or("?")),
        "jac__pcb_sync_kicad_live" => args.get("direction").and_then(|x| x.as_str()).unwrap_or("auto").to_string(),
        "jac__pcb_build_circuit" => {
            let nc = args.get("components").and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(0);
            let nw = args.get("wires").and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(0);
            let route = args.get("auto_route").and_then(|x| x.as_bool()).unwrap_or(false);
            if route {
                format!("{nc} parts, {nw} wires, route")
            } else {
                format!("{nc} parts, {nw} wires")
            }
        }
        "jac__pcb_auto_layout" => args.get("view").and_then(|x| x.as_str()).unwrap_or("both").to_string(),
        "jac__pcb_add_zone" => {
            let net = args.get("net").and_then(|x| x.as_str()).unwrap_or("GND");
            let lay = if args.get("layer").and_then(|x| x.as_i64()).unwrap_or(1) == 0 { "F.Cu" } else { "B.Cu" };
            format!("{net} on {lay}")
        }
        "jac__pcb_export" => args.get("format").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        "jac__pcb_view_3d" => {
            if args.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true) {
                args.get("side").and_then(|x| x.as_str()).unwrap_or("iso").to_string()
            } else {
                "2D".to_string()
            }
        }
        "jac__pcb_remove_component" => args.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        "jac__pcb_state" => if args.get("reset").and_then(|x| x.as_bool()).unwrap_or(false) {
            "reset".to_string()
        } else {
            "inspect".to_string()
        },
        "jac__use_toolkit" => args.get("domain").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        "jac__sim_control" => {
            let act = args.get("action").and_then(|x| x.as_str()).unwrap_or("");
            let arg = args.get("arg").and_then(|x| x.as_str()).unwrap_or("");
            if !arg.is_empty() { format!("{act} · {arg}") } else { act.to_string() }
        }
        "jac__power_budget" => args
            .get("device")
            .or_else(|| args.get("part"))
            .or_else(|| args.get("mcu"))
            .and_then(|x| x.as_str())
            .unwrap_or("MCU power budget")
            .to_string(),
        "jac__find_silicon_by_peripherals" => {
            if let Some(arr) = args.get("peripherals").and_then(|x| x.as_array()) {
                let items: Vec<&str> = arr.iter().filter_map(|v| v.as_str()).collect();
                if !items.is_empty() {
                    return items.join(" + ");
                }
            }
            args.get("family").and_then(|x| x.as_str()).unwrap_or("peripheral filter").to_string()
        }
        "jac__grep" => {
            let pat = args
                .get("pattern")
                .or_else(|| args.get("query"))
                .and_then(|x| x.as_str())
                .unwrap_or("");
            let glob = args.get("glob").and_then(|x| x.as_str()).unwrap_or("");
            let path = args.get("path").and_then(|x| x.as_str()).unwrap_or("");
            match (!glob.is_empty(), !path.is_empty()) {
                (true, true) => format!("'{pat}' in {path} ({glob})"),
                (true, false) => format!("'{pat}' ({glob})"),
                (false, true) => format!("'{pat}' in {path}"),
                (false, false) => format!("'{pat}'"),
            }
        }
        "jac__web_search" => args
            .get("query")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string(),
        "jac__fetch_url" => args
            .get("url")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string(),
        _ => args
            .get("action")
            .or_else(|| args.get("domain"))
            .or_else(|| args.get("part"))
            .or_else(|| args.get("part_number"))
            .or_else(|| args.get("device"))
            .or_else(|| args.get("mcu"))
            .or_else(|| args.get("window"))
            .or_else(|| args.get("path"))
            .or_else(|| args.get("command"))
            .or_else(|| args.get("panel"))
            .or_else(|| args.get("query"))
            .or_else(|| args.get("url"))
            .or_else(|| args.get("mode"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string())
            .or_else(|| args.get("limit").and_then(|x| x.as_i64()).map(|n| format!("limit={n}")))
            .unwrap_or_default(),
    };
    raw.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

fn should_auto_open_in_editor(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "py" | "rs" | "c" | "cpp" | "cc" | "cxx" | "h" | "hpp" | "cuh" | "cu"
            | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "html" | "css"
            | "json" | "toml" | "yaml" | "yml" | "sh" | "bash" | "zsh"
            | "md" | "sql" | "v" | "sv" | "vhd" | "cs" | "zig" | "go" | "lua"
    )
}

#[cfg(not(windows))]
fn detect_linux_connected_dri_prime() -> Option<&'static str> {
    use std::sync::OnceLock;
    static PRIME: OnceLock<Option<String>> = OnceLock::new();
    PRIME
        .get_or_init(|| {
            let drm = Path::new("/sys/class/drm");
            if !drm.is_dir() {
                return None;
            }
            let has_connected = |card: &str| -> bool {
                let Ok(rd) = std::fs::read_dir(drm) else {
                    return false;
                };
                let prefix = format!("{card}-");
                for ent in rd.flatten() {
                    let name = ent.file_name();
                    let s = name.to_string_lossy();
                    if s.starts_with(&prefix) {
                        if let Ok(st) = std::fs::read_to_string(ent.path().join("status")) {
                            if st.trim() == "connected" {
                                return true;
                            }
                        }
                    }
                }
                false
            };
            // Only override DRI_PRIME when card0 has NO connected display (e.g. Ryzen iGPU card0 + RX 7900 XTX card1).
            if has_connected("card0") {
                return None;
            }
            for idx in 1..8 {
                let card = format!("card{idx}");
                if has_connected(&card) {
                    let uevent_p = drm.join(&card).join("device/uevent");
                    if let Ok(uev) = std::fs::read_to_string(uevent_p) {
                        for ln in uev.lines() {
                            if let Some(slot) = ln.strip_prefix("PCI_SLOT_NAME=") {
                                let norm: String = slot
                                    .trim()
                                    .chars()
                                    .map(|ch| if ch == ':' || ch == '.' { '_' } else { ch })
                                    .collect();
                                if !norm.is_empty() {
                                    return Some(format!("pci-{norm}"));
                                }
                            }
                        }
                    }
                    return Some(idx.to_string());
                }
            }
            None
        })
        .as_deref()
}

fn is_mutating_tool(name: &str, args: &Value) -> bool {
    match name {
        "jac__run_shell"
        | "jac__write_file"
        | "jac__edit_file"
        | "jac__desktop_act"
        | "jac__drop_mcu_to_pcb"
        | "jac__sim_bench_to_pcb"
        | "jac__simulate_any_chip"
        | "jac__pcb_build_circuit"
        | "jac__pcb_add_kicad_symbol"
        | "jac__pcb_add_component"
        | "jac__pcb_add_wire"
        | "jac__pcb_remove_component"
        | "jac__pcb_auto_layout"
        | "jac__pcb_auto_route"
        | "jac__pcb_place_near_pin"
        | "jac__pcb_route_nets"
        | "jac__pcb_ripup_nets"
        | "jac__pcb_set_fab_profile"
        | "jac__pcb_set_board_constraints"
        | "jac__pcb_set_diff_pair"
        | "jac__pcb_add_fiducials"
        | "jac__pcb_flip_component"
        | "jac__pcb_add_split_zone"
        | "jac__pcb_add_board_cutout"
        | "jac__pcb_shove_move"
        | "jac__pcb_sync_kicad_live"
        | "jac__pcb_add_zone"
        | "jac__pcb_import_kicad"
        | "jac__pcb_fab_pack"
        | "jac__pcb_export" => true,
        "jac__pcb_state" => args.get("reset").and_then(|x| x.as_bool()).unwrap_or(false),
        "jac__pcb_placement_audit" => args.get("optimize").and_then(|x| x.as_bool()).unwrap_or(false),
        "jac__pcb_checkpoint" => matches!(
            args.get("action").and_then(|x| x.as_str()).unwrap_or(""),
            "save" | "restore"
        ),
        "jac__verify_pcb_copper_in_sim" => {
            args.get("apply_to_sim").and_then(|x| x.as_bool()).unwrap_or(true)
                || args.get("restore_sim").and_then(|x| x.as_bool()).unwrap_or(false)
        }
        "jac__sim_control" => matches!(
            args.get("action").and_then(|x| x.as_str()).unwrap_or(""),
            "set_code" | "build_flash"
        ),
        _ => false,
    }
}

fn cap_tool_output(s: String, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s;
    }
    let mut clipped: String = s.chars().take(max_chars).collect();
    clipped.push_str(&format!("\n...[output truncated to {max_chars} chars]"));
    clipped
}

fn is_image_part(part: &Value) -> bool {
    let pt = part.get("type").and_then(|x| x.as_str()).unwrap_or("");
    matches!(pt, "image_url" | "image" | "input_image")
}

fn clip_head_tail(s: &str, head_chars: usize, tail_chars: usize) -> String {
    let total = s.chars().count();
    if total <= head_chars + tail_chars + 64 {
        return s.to_string();
    }
    let head: String = s.chars().take(head_chars).collect();
    let tail: String = s.chars().skip(total - tail_chars).collect();
    let omitted = total - head_chars - tail_chars;
    format!("{head}\n\n... [{omitted} chars omitted — showing head + tail] ...\n\n{tail}")
}

/// Conservative token estimator tuned against Glimmer 1.5's 200K BPE + `<atem:function_calls>`
/// Jinja chat template (~2.7-2.8 UTF-8 bytes/token across mixed code, paths, JSON, and CJK).
fn estimate_value_tokens(v: &Value) -> usize {
    match v {
        Value::Null => 1,
        Value::Bool(_) | Value::Number(_) => 2,
        Value::String(s) => {
            if s.starts_with("data:image/") {
                1350
            } else {
                s.len().div_ceil(3) + (s.len() / 11)
            }
        }
        Value::Array(arr) => arr.iter().map(estimate_value_tokens).sum::<usize>() + 4,
        Value::Object(map) => {
            if map
                .get("type")
                .and_then(|t| t.as_str())
                .is_some_and(|t| matches!(t, "image_url" | "image" | "input_image"))
            {
                return 1350;
            }
            map.iter()
                .map(|(k, val)| k.len().div_ceil(3) + estimate_value_tokens(val) + 2)
                .sum::<usize>()
                + 6
        }
    }
}

pub(crate) fn estimate_request_tokens(messages: &[Value], tools: &[Value]) -> usize {
    let msg_toks: usize = messages
        .iter()
        .map(|m| estimate_value_tokens(m) + 18)
        .sum();
    let tool_toks: usize = tools.iter().map(|t| estimate_value_tokens(t) + 12).sum();
    msg_toks + tool_toks + 96
}

fn compact_tool_text_block(s: &str, head_chars: usize, tail_chars: usize) -> Option<String> {
    if s.contains("[compacted earlier tool output") {
        return None;
    }
    let total = s.chars().count();
    if total <= head_chars + tail_chars + 160 {
        return None;
    }
    let head: String = s.chars().take(head_chars).collect();
    let tail: String = s.chars().skip(total - tail_chars).collect();
    let omitted = total - head_chars - tail_chars;
    Some(format!(
        "{head}\n... [compacted earlier tool output ({omitted} chars omitted) to preserve KV headroom; re-read file if exact middle lines are needed] ...\n{tail}"
    ))
}

fn compact_tool_args_json(raw_args: &str, keep_chars: usize) -> Option<String> {
    if raw_args.len() <= keep_chars * 2 + 240
        || raw_args.contains("[earlier tool argument compacted")
    {
        return None;
    }
    let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(raw_args) else {
        return None;
    };
    let mut changed = false;
    for (k, v) in map.iter_mut() {
        if matches!(
            k.as_str(),
            "path" | "url" | "query" | "action" | "device" | "part" | "domain" | "pattern"
        ) {
            continue;
        }
        if let Value::String(s) = v {
            let total = s.chars().count();
            if total > keep_chars + 200 {
                let head: String = s.chars().take(keep_chars).collect();
                *v = Value::String(format!(
                    "{head}\n... [earlier tool argument compacted ({total} chars total); target state is on disk]"
                ));
                changed = true;
            }
        }
    }
    if changed {
        serde_json::to_string(&Value::Object(map)).ok()
    } else {
        None
    }
}

/// Hysteresis-based sliding context compaction:
/// - Does ZERO mutations while `est <= high_water_tokens` so `llama-server` gets 100% KV prefix cache hits.
/// - Once `est > high_water_tokens` (or `force_emergency` after a `finish_reason == "length"` truncation),
///   compacts oldest reasoning blocks, oldest tool outputs, and oversized older tool arguments down to
///   `low_water_tokens`, freeing ~15K-35K tokens of generation + DFlash-2 headroom in a single pass.
pub(crate) fn compact_convo_for_context_budget(
    messages: &mut [Value],
    tools: &[Value],
    high_water_tokens: usize,
    low_water_tokens: usize,
    force_emergency: bool,
) -> bool {
    let mut est = estimate_request_tokens(messages, tools);
    if !force_emergency && est <= high_water_tokens {
        return false;
    }
    let target = if force_emergency {
        (low_water_tokens * 3) / 4
    } else {
        low_water_tokens
    };
    let mut mutated = false;

    // Pass 1: Strip older `reasoning_content` (keep latest 1 assistant reasoning block unless emergency).
    let keep_recent_reasoning = if force_emergency { 0usize } else { 1usize };
    let reasoning_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            m.get("reasoning_content")
                .and_then(|r| r.as_str())
                .filter(|s| !s.is_empty())
                .map(|_| i)
        })
        .collect();
    let strip_count = reasoning_indices.len().saturating_sub(keep_recent_reasoning);
    for &idx in reasoning_indices.iter().take(strip_count) {
        if let Some(obj) = messages[idx].as_object_mut() {
            obj.remove("reasoning_content");
            mutated = true;
        }
    }
    est = estimate_request_tokens(messages, tools);
    if est <= target {
        return mutated;
    }

    // Pass 2: Compact older `role == "tool"` outputs from oldest forward, leaving newest tools verbatim.
    let keep_recent_tools = if force_emergency { 2usize } else { 6usize };
    let (head_c, tail_c) = if force_emergency { (220, 140) } else { (360, 220) };
    let tool_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            (m.get("role").and_then(|r| r.as_str()) == Some("tool")).then_some(i)
        })
        .collect();
    let compactable_tools = tool_indices.len().saturating_sub(keep_recent_tools);
    for &idx in tool_indices.iter().take(compactable_tools) {
        let mut did_one = false;
        if let Some(s) = messages[idx].get("content").and_then(|c| c.as_str()) {
            if let Some(short) = compact_tool_text_block(s, head_c, tail_c) {
                messages[idx]["content"] = Value::String(short);
                did_one = true;
            }
        } else if let Some(parts) = messages[idx]
            .get_mut("content")
            .and_then(|c| c.as_array_mut())
        {
            for p in parts.iter_mut() {
                if p.get("type").and_then(|t| t.as_str()) == Some("text") {
                    if let Some(s) = p.get("text").and_then(|t| t.as_str()) {
                        if let Some(short) = compact_tool_text_block(s, head_c, tail_c) {
                            p["text"] = Value::String(short);
                            did_one = true;
                        }
                    }
                }
            }
        }
        if did_one {
            mutated = true;
            est = estimate_request_tokens(messages, tools);
            if est <= target {
                return true;
            }
        }
    }

    // Pass 3: Compact oversized older assistant `tool_calls[].function.arguments` (e.g. old 10 KB write_file payloads),
    // keeping `path`/`url`/`query` intact and preserving valid JSON for llama-server's Jinja template.
    let keep_tail_msgs = if force_emergency { 4usize } else { 8usize };
    let msg_cutoff = messages.len().saturating_sub(keep_tail_msgs);
    for idx in 1..msg_cutoff {
        if messages[idx].get("role").and_then(|r| r.as_str()) != Some("assistant") {
            continue;
        }
        let mut changed_msg = false;
        if let Some(tcs) = messages[idx]
            .get_mut("tool_calls")
            .and_then(|x| x.as_array_mut())
        {
            for tc in tcs.iter_mut() {
                if let Some(args_str) = tc
                    .get("function")
                    .and_then(|f| f.get("arguments"))
                    .and_then(|a| a.as_str())
                {
                    if let Some(compacted) = compact_tool_args_json(args_str, 180) {
                        tc["function"]["arguments"] = Value::String(compacted);
                        changed_msg = true;
                    }
                }
            }
        }
        if changed_msg {
            mutated = true;
            est = estimate_request_tokens(messages, tools);
            if est <= target {
                return true;
            }
        }
    }

    // Pass 4: If still over target (e.g. marathon 200-turn prose history), trim older long assistant replies.
    for idx in 1..msg_cutoff {
        if messages[idx].get("role").and_then(|r| r.as_str()) != Some("assistant") {
            continue;
        }
        let replacement = messages[idx]
            .get("content")
            .and_then(|c| c.as_str())
            .filter(|txt| {
                txt.chars().count() > 2200
                    && !txt.contains("chars omitted — showing head + tail]")
            })
            .map(|txt| clip_head_tail(txt, 750, 550));
        if let Some(clipped) = replacement {
            messages[idx]["content"] = Value::String(clipped);
            mutated = true;
            est = estimate_request_tokens(messages, tools);
            if est <= target {
                return true;
            }
        }
    }

    // Pass 5: Adaptive tail tightening when recent steps themselves carry multiple huge 16 KB payloads:
    // tighten down to preserving only the immediate latest tool call + result verbatim until `est <= target`.
    if est > target {
        let tight_cutoff = messages.len().saturating_sub(2);
        for idx in 1..tight_cutoff {
            let role = messages[idx].get("role").and_then(|r| r.as_str()).unwrap_or("");
            let mut changed_here = false;
            if role == "tool" {
                if let Some(s) = messages[idx].get("content").and_then(|c| c.as_str()) {
                    if let Some(short) = compact_tool_text_block(s, 240, 140) {
                        messages[idx]["content"] = Value::String(short);
                        changed_here = true;
                    }
                }
            } else if role == "assistant" {
                if let Some(obj) = messages[idx].as_object_mut() {
                    if obj.remove("reasoning_content").is_some() {
                        changed_here = true;
                    }
                }
                if let Some(tcs) = messages[idx]
                    .get_mut("tool_calls")
                    .and_then(|x| x.as_array_mut())
                {
                    for tc in tcs.iter_mut() {
                        if let Some(args_str) = tc
                            .get("function")
                            .and_then(|f| f.get("arguments"))
                            .and_then(|a| a.as_str())
                        {
                            if let Some(compacted) = compact_tool_args_json(args_str, 160) {
                                tc["function"]["arguments"] = Value::String(compacted);
                                changed_here = true;
                            }
                        }
                    }
                }
            }
            if changed_here {
                mutated = true;
                est = estimate_request_tokens(messages, tools);
                if est <= target {
                    return true;
                }
            }
        }
    }

    mutated
}

fn context_budget_for_model(cfg: &JacConfig, model_id: &str, is_strata: bool, is_strata_http: bool) -> (usize, usize) {
    if is_strata_http {
        let mut ctx_toks = 65_536usize;
        let raw_p = model_id.strip_prefix("local:").unwrap_or(model_id);
        if raw_p.to_ascii_lowercase().ends_with(".json") {
            if let Ok(txt) = std::fs::read_to_string(raw_p) {
                if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                    if let Some(c) = v
                        .get("context_size")
                        .or_else(|| v.get("ctx_size"))
                        .and_then(|x| x.as_u64())
                    {
                        ctx_toks = (c as usize).clamp(16_384, 262_144);
                    }
                }
            }
        }
        ((ctx_toks * 66) / 100, (ctx_toks * 45) / 100)
    } else if is_strata {
        let ctx_toks = cfg.strata_context.clamp(32_768, 262_144);
        ((ctx_toks * 68) / 100, (ctx_toks * 48) / 100)
    } else if model_id.starts_with("lmstudio:")
        || model_id.starts_with("mlx:")
        || model_id.starts_with("ollama:")
    {
        (42_000, 28_000)
    } else {
        (110_000, 76_000)
    }
}

fn prune_old_images(messages: &mut [Value], keep_latest: usize) {
    let mut kept = 0usize;
    for msg in messages.iter_mut().rev() {
        if let Some(parts) = msg.get_mut("content").and_then(|c| c.as_array_mut()) {
            for part in parts.iter_mut().rev() {
                if is_image_part(part) {
                    if kept < keep_latest {
                        kept += 1;
                    } else {
                        *part = json!({
                            "type": "text",
                            "text": "[earlier screenshot pruned to save context]"
                        });
                    }
                }
            }
        }
    }
}

/// Strip all `image_url` parts when sending to a text-only local GGUF server
/// (no `mmproj` vision projector loaded) so llama-server never returns HTTP 500.
fn strip_images_for_text_only(messages: &[Value]) -> Vec<Value> {
    let mut out = messages.to_vec();
    for msg in &mut out {
        if let Some(parts) = msg.get_mut("content").and_then(|c| c.as_array_mut()) {
            for part in parts.iter_mut() {
                if is_image_part(part) {
                    *part = json!({
                        "type": "text",
                        "text": "[image omitted: loaded local GGUF has no mmproj vision projector — place mmproj*.gguf next to the model to enable vision]"
                    });
                }
            }
        }
    }
    out
}

pub(crate) fn parse_tool_args_strict(raw: &str) -> std::result::Result<(Value, String), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok((json!({}), "{}".to_string()));
    }
    let stripped = if let Some(rest) = trimmed.strip_prefix("```") {
        let after_lang = rest
            .split_once('\n')
            .map(|(_, body)| body)
            .unwrap_or(rest);
        after_lang
            .trim()
            .strip_suffix("```")
            .unwrap_or(after_lang)
            .trim()
    } else {
        trimmed
    };
    if stripped.is_empty() {
        return Ok((json!({}), "{}".to_string()));
    }
    let val: Value = serde_json::from_str(stripped).map_err(|e| format!("Invalid JSON: {e}"))?;
    if !val.is_object() {
        return Err("Tool arguments must be a JSON object".to_string());
    }
    let canonical = serde_json::to_string(&val).unwrap_or_else(|_| "{}".to_string());
    Ok((val, canonical))
}

#[derive(Default)]
pub(crate) struct SseLineDecoder {
    buf: Vec<u8>,
}

impl SseLineDecoder {
    pub(crate) fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub(crate) fn push_bytes(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(bytes);
        let mut lines = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut raw = self.buf.drain(..=pos).collect::<Vec<u8>>();
            if raw.last() == Some(&b'\n') {
                raw.pop();
            }
            if raw.last() == Some(&b'\r') {
                raw.pop();
            }
            lines.push(String::from_utf8_lossy(&raw).into_owned());
        }
        lines
    }

    pub(crate) fn finish(&mut self) -> Option<String> {
        if self.buf.is_empty() {
            return None;
        }
        let mut raw = std::mem::take(&mut self.buf);
        if raw.last() == Some(&b'\r') {
            raw.pop();
        }
        Some(String::from_utf8_lossy(&raw).into_owned())
    }
}

#[derive(Clone, Copy)]
enum EffortTarget<'a> {
    None,
    Strata(&'a EffortMode),
    LlamaServer {
        effort: &'a EffortMode,
        supported_levels: Option<&'a [String]>,
    },
    OpenRouter(&'a EffortMode),
}

#[allow(clippy::too_many_arguments)]
async fn run_turn(
    cfg: JacConfig,
    strata: Arc<AsyncMutex<Option<StrataRuntime>>>,
    strata_http: Arc<AsyncMutex<Option<StrataHttpRuntime>>>,
    strata_in_flight: Arc<AtomicUsize>,
    mcp: Arc<McpManager>,
    history: Arc<AsyncMutex<Vec<Value>>>,
    abort: Arc<AtomicBool>,
    turn_gen: Arc<AtomicU64>,
    my_gen: u64,
    http: reqwest::Client,
    tx: Sender<UiEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
    prompt: String,
    images: Vec<String>,
    cwd: String,
    model_id: String,
    effort: EffortMode,
    permission: PermissionMode,
    open_panels: Vec<PanelId>,
) {
    emit(&tx, &wake, UiEvent::StreamStart);

    let is_strata = cfg.is_strata_model(&model_id);
    let is_strata_http = cfg.is_strata_http_model(&model_id);

    // Build user content
    let user_content = if images.is_empty() {
        Value::String(prompt.clone())
    } else {
        let mut parts = vec![json!({ "type": "text", "text": prompt })];
        for img in &images {
            let url = if is_strata {
                img.clone()
            } else {
                encode_image_for_http(img)
            };
            parts.push(json!({ "type": "image_url", "image_url": { "url": url } }));
        }
        Value::Array(parts)
    };

    let sys_prompt = system_prompt_for(&cfg, &cwd);
    let mut convo = {
        let mut h = history.lock().await;
        if h.is_empty() {
            h.push(json!({ "role": "system", "content": sys_prompt }));
        } else if h[0].get("role").and_then(|r| r.as_str()) == Some("system") {
            h[0]["content"] = Value::String(sys_prompt);
        } else {
            h.insert(0, json!({ "role": "system", "content": sys_prompt }));
        }
        h.push(json!({ "role": "user", "content": user_content }));
        prune_old_images(&mut h, 2);
        h.clone()
    };
    let turn_start_idx = convo.len().saturating_sub(1);

    // Tab-scoped + prompt-intent dynamic toolkits: mount visible split tabs' toolkits + any toolkits
    // already used in this conversation + clear domain intent from the user's prompt (avoids 25K-token
    // background-tab schema bloat while saving a use_toolkit round-trip on direct requests).
    let mut active_toolkits: std::collections::HashSet<String> = std::collections::HashSet::new();
    for p in &open_panels {
        if let Some(tk) = panel_toolkit_name(*p) {
            active_toolkits.insert(tk.to_string());
        }
    }
    for tk in infer_history_toolkits(&convo) {
        active_toolkits.insert(tk);
    }
    let prompt_lc = prompt.to_lowercase();
    if ["pcb", "kicad", "drc", "erc", "gerber", "schematic", "footprint", "lcsc", "auto-route", "autoroute", "copper pour"]
        .iter()
        .any(|kw| prompt_lc.contains(kw))
    {
        active_toolkits.insert("pcb".to_string());
    }
    if ["renode", "sim panel", "sim bench", "simulator", "curiosity nano", "xplained", "click board", "peripheral-pretender"]
        .iter()
        .any(|kw| prompt_lc.contains(kw))
    {
        active_toolkits.insert("sim".to_string());
    }
    if ["bookmark", "x.com", "tweet", "grok", "youtube", "fishbowl", "transcript"]
        .iter()
        .any(|kw| prompt_lc.contains(kw))
    {
        active_toolkits.insert("social-yt".to_string());
    }
    let mcp_summary = mcp.server_summary().await;

    let max_steps = cfg.max_tool_steps.clamp(8, 512);
    let (high_water_toks, low_water_toks) =
        context_budget_for_model(&cfg, &model_id, is_strata, is_strata_http);
    let mut empty_nudges = 0usize;
    let mut trunc_nudges = 0usize;
    let mut force_compact_next = false;
    let mut last_call_key: Option<(String, String)> = None;
    let mut consecutive_dup_iters: usize = 0;
    let mut consecutive_parse_err_iters: usize = 0;

    for step_idx in 0..max_steps {
        if abort.load(Ordering::Acquire) {
            break;
        }
        prune_old_images(&mut convo, 2);
        let mut all_tools = core_tools(&mcp_summary);
        if active_toolkits.contains("pcb") || active_toolkits.contains("all") {
            all_tools.extend(pcb_toolkit_tools());
            if let Some(sys) = convo.first_mut().and_then(|m| m.get_mut("content")).and_then(|c| c.as_str().map(String::from)) {
                if !sys.contains("PCB Design-Rule Knowledge Base") {
                    convo[0]["content"] = Value::String(format!("{sys}\n\n{}", crate::pcb_rules::PCB_SYSTEM_GUARDRAIL));
                }
            }
        }
        if active_toolkits.contains("sim") || active_toolkits.contains("all") {
            all_tools.extend(sim_toolkit_tools());
        }
        all_tools.extend(mcp.tools_for_toolkits(&active_toolkits).await);
        let oa_tools: Vec<Value> = all_tools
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

        let is_wrapup_step = (step_idx + 1 >= max_steps && step_idx > 0)
            || consecutive_parse_err_iters >= 3;
        if is_wrapup_step
            && convo
                .last()
                .and_then(|m| m.get("role"))
                .and_then(|r| r.as_str())
                == Some("tool")
        {
            convo.push(json!({
                "role": "user",
                "content": "[System wrap-up notice: tool-step limit reached for this turn. Summarize clearly what you completed, current files/state on disk, and the exact next step.]"
            }));
        }

        let mut turn_thinking = String::new();
        let mut turn_text = String::new();
        let mut turn_calls: Vec<(String, String, String)> = Vec::new();
        let turn_tools = if is_wrapup_step || empty_nudges > 0 || consecutive_dup_iters >= 2 {
            Vec::new()
        } else {
            oa_tools
        };

        compact_convo_for_context_budget(
            &mut convo,
            &turn_tools,
            high_water_toks,
            low_water_toks,
            force_compact_next,
        );
        force_compact_next = false;

        let step_res: Result<bool> = if is_strata_http {
            let cfg_path = PathBuf::from(model_id.strip_prefix("local:").unwrap_or(&model_id));
            let mut cfg_for_cwd = cfg.clone();
            cfg_for_cwd.last_cwd = cwd.clone();
            let launch_info: Result<(u16, String, bool, bool, Option<Vec<String>>)> = {
                let mut guard = strata_http.lock().await;
                let mut shut_down_old = false;
                let existing = match guard.as_mut() {
                    Some(rt) => {
                        let warm_ok = if !rt.is_alive() || !rt.matches_config(&cfg_path) {
                            false
                        } else if rt.is_gguf && step_idx == 0 {
                            let port = rt.port;
                            let cfg_check = cfg_for_cwd.clone();
                            let cwd_check = cwd.clone();
                            tokio::task::spawn_blocking(move || {
                                crate::sleep::apply_live_lora_scales_for_cwd(port, &cfg_check, &cwd_check)
                            })
                            .await
                            .ok()
                            .and_then(|r| r.ok())
                            .is_some()
                        } else {
                            true
                        };
                        if warm_ok {
                            rt.last_used = std::time::Instant::now();
                            Some((
                                rt.port,
                                rt.model_name.clone(),
                                rt.is_gguf,
                                rt.supports_vision,
                                rt.reasoning_effort_levels.clone(),
                            ))
                        } else {
                            rt.shutdown();
                            *guard = None;
                            shut_down_old = true;
                            None
                        }
                    }
                    None => None,
                };
                if let Some(info) = existing {
                    Ok(info)
                } else {
                    // Only hand off ComfyUI VRAM and shut down native Strata when actually launching
                    if cfg.comfy_vram_handoff {
                        if let Err(e) = free_comfy_vram(&http, &cfg.comfy_url).await {
                            Err(e)
                        } else {
                            if let Some(mut old) = strata.lock().await.take() {
                                old.shutdown();
                            }
                            if shut_down_old {
                                tokio::time::sleep(Duration::from_millis(400)).await;
                            }
                            let cfg_c = cfg_for_cwd.clone();
                            let cp_c = cfg_path.clone();
                            match tokio::task::spawn_blocking(move || StrataHttpRuntime::launch(&cp_c, &cfg_c)).await {
                                Ok(Ok(rt)) => {
                                    let info = (
                                        rt.port,
                                        rt.model_name.clone(),
                                        rt.is_gguf,
                                        rt.supports_vision,
                                        rt.reasoning_effort_levels.clone(),
                                    );
                                    *guard = Some(rt);
                                    emit(
                                        &tx,
                                        &wake,
                                        UiEvent::StrataState {
                                            loaded: true,
                                            active_effort: Some(effort.as_str().into()),
                                            tok_s: None,
                                        },
                                    );
                                    Ok(info)
                                }
                                Ok(Err(e)) => Err(e),
                                Err(e) => Err(anyhow!("Strata HTTP join error: {e}")),
                            }
                        }
                    } else {
                        if let Some(mut old) = strata.lock().await.take() {
                            old.shutdown();
                        }
                        if shut_down_old {
                            tokio::time::sleep(Duration::from_millis(400)).await;
                        }
                        let cfg_c = cfg_for_cwd.clone();
                        let cp_c = cfg_path.clone();
                        match tokio::task::spawn_blocking(move || StrataHttpRuntime::launch(&cp_c, &cfg_c)).await {
                            Ok(Ok(rt)) => {
                                let info = (
                                    rt.port,
                                    rt.model_name.clone(),
                                    rt.is_gguf,
                                    rt.supports_vision,
                                    rt.reasoning_effort_levels.clone(),
                                );
                                *guard = Some(rt);
                                emit(
                                    &tx,
                                    &wake,
                                    UiEvent::StrataState {
                                        loaded: true,
                                        active_effort: Some(effort.as_str().into()),
                                        tok_s: None,
                                    },
                                );
                                Ok(info)
                            }
                            Ok(Err(e)) => Err(e),
                            Err(e) => Err(anyhow!("Strata HTTP join error: {e}")),
                        }
                    }
                }
            };

            match launch_info {
                Err(e) => Err(e),
                Ok((port, model_name, is_gguf, supports_vision, supported_levels)) => {
                    let _in_flight = InFlightGuard::enter(&strata_in_flight);
                    let url = format!("http://127.0.0.1:{port}/v1/chat/completions");
                    let target = if is_gguf {
                        EffortTarget::LlamaServer {
                            effort: &effort,
                            supported_levels: supported_levels.as_deref(),
                        }
                    } else {
                        EffortTarget::Strata(&effort)
                    };
                    let sanitized;
                    let send_msgs: &[Value] = if is_gguf && !supports_vision {
                        sanitized = strip_images_for_text_only(&convo);
                        &sanitized
                    } else {
                        &convo
                    };
                    let res = stream_openai_compat(
                        &http,
                        &url,
                        None,
                        &model_name,
                        send_msgs,
                        &turn_tools,
                        &abort,
                        &tx,
                        &wake,
                        &mut turn_thinking,
                        &mut turn_text,
                        &mut turn_calls,
                        target,
                    )
                    .await;
                    if let Some(ref mut rt) = *strata_http.lock().await {
                        rt.last_used = std::time::Instant::now();
                    }
                    res
                }
            }
        } else if is_strata {
            let need_launch = {
                let mut guard = strata.lock().await;
                match guard.as_mut() {
                    Some(rt) => !rt.is_alive(),
                    None => true,
                }
            };
            let preflight = if need_launch {
                if cfg.comfy_vram_handoff {
                    free_comfy_vram(&http, &cfg.comfy_url).await
                } else {
                    Ok(())
                }
            } else {
                Ok(())
            };
            if let Err(e) = preflight {
                Err(e)
            } else {
                if need_launch {
                    if let Some(mut old) = strata_http.lock().await.take() {
                        old.shutdown();
                    }
                }
                let strata_c = strata.clone();
                let cfg_c = cfg.clone();
                let convo_c = convo.clone();
                let tools_c = turn_tools.clone();
                let prompt_c = prompt.clone();
                let abort_c = abort.clone();
                let tx_c = tx.clone();
                let wake_c = wake.clone();

                let res = tokio::task::spawn_blocking(
                    move || -> Result<(String, String, Vec<(String, String, String)>)> {
                        let mut guard = strata_c.blocking_lock();
                        let alive = match guard.as_mut() {
                            Some(rt) => rt.is_alive(),
                            None => false,
                        };
                        if !alive {
                            *guard = None;
                            let rt = StrataRuntime::launch(&cfg_c)?;
                            *guard = Some(rt);
                            emit(
                                &tx_c,
                                &wake_c,
                                UiEvent::StrataState {
                                    loaded: true,
                                    active_effort: Some(effort.as_str().into()),
                                    tok_s: None,
                                },
                            );
                        }
                        let Some(rt) = guard.as_mut() else {
                            return Err(anyhow!("Strata runtime unavailable after launch"));
                        };
                        let mut acc_thinking = String::new();
                        let mut acc_text = String::new();
                        let mut acc_calls = Vec::new();
                        let mut in_think = false;
                        rt.generate(
                            &convo_c,
                            &tools_c,
                            effort,
                            &prompt_c,
                            16384,
                            0.6,
                            &abort_c,
                            |delta| match delta {
                                StrataDelta::Thinking(t) => {
                                    in_think = true;
                                    acc_thinking.push_str(&t);
                                    emit(&tx_c, &wake_c, UiEvent::ThinkingDelta(t));
                                }
                                StrataDelta::Text(t) => {
                                    if in_think {
                                        in_think = false;
                                        emit(&tx_c, &wake_c, UiEvent::ThinkingEnd);
                                    }
                                    acc_text.push_str(&t);
                                    emit(&tx_c, &wake_c, UiEvent::TextDelta(t));
                                }
                                StrataDelta::ToolCall { id, name, arguments } => {
                                    if in_think {
                                        in_think = false;
                                        emit(&tx_c, &wake_c, UiEvent::ThinkingEnd);
                                    }
                                    acc_calls.push((id, name, arguments));
                                }
                                StrataDelta::Done { tok_s, .. } => {
                                    if in_think {
                                        in_think = false;
                                        emit(&tx_c, &wake_c, UiEvent::ThinkingEnd);
                                    }
                                    emit(
                                        &tx_c,
                                        &wake_c,
                                        UiEvent::StrataState {
                                            loaded: true,
                                            active_effort: Some(effort.as_str().into()),
                                            tok_s: Some(tok_s),
                                        },
                                    );
                                }
                            },
                        )?;
                        Ok((acc_thinking, acc_text, acc_calls))
                    },
                )
                .await;

                match res {
                    Ok(Ok((th, t, c))) => {
                        turn_thinking = th;
                        turn_text = t;
                        turn_calls = c;
                        Ok(false)
                    }
                    Ok(Err(e)) => Err(e),
                    Err(e) => Err(anyhow!("Strata worker join error: {e}")),
                }
            }
        } else if let Some(lm_model) = model_id.strip_prefix("lmstudio:") {
            stream_openai_compat(
                &http,
                "http://127.0.0.1:1234/v1/chat/completions",
                None,
                lm_model,
                &convo,
                &turn_tools,
                &abort,
                &tx,
                &wake,
                &mut turn_thinking,
                &mut turn_text,
                &mut turn_calls,
                EffortTarget::None,
            )
            .await
        } else if let Some(mlx_model) = model_id.strip_prefix("mlx:") {
            stream_openai_compat(
                &http,
                "http://127.0.0.1:8080/v1/chat/completions",
                None,
                mlx_model,
                &convo,
                &turn_tools,
                &abort,
                &tx,
                &wake,
                &mut turn_thinking,
                &mut turn_text,
                &mut turn_calls,
                EffortTarget::None,
            )
            .await
        } else if let Some(ollama_model) = model_id.strip_prefix("ollama:") {
            stream_openai_compat(
                &http,
                "http://127.0.0.1:11434/v1/chat/completions",
                None,
                ollama_model,
                &convo,
                &turn_tools,
                &abort,
                &tx,
                &wake,
                &mut turn_thinking,
                &mut turn_text,
                &mut turn_calls,
                EffortTarget::None,
            )
            .await
        } else {
            let or_model = model_id.strip_prefix("or:").unwrap_or(&model_id);
            let key = cfg.openrouter_api_key.trim();
            if key.is_empty() {
                Err(anyhow!("No OpenRouter API key set (open Settings or select a local model)."))
            } else {
                stream_openai_compat(
                    &http,
                    "https://openrouter.ai/api/v1/chat/completions",
                    Some(key),
                    or_model,
                    &convo,
                    &turn_tools,
                    &abort,
                    &tx,
                    &wake,
                    &mut turn_thinking,
                    &mut turn_text,
                    &mut turn_calls,
                    EffortTarget::OpenRouter(&effort),
                )
                .await
            }
        };

        let was_truncated = match step_res {
            Ok(trunc) => trunc,
            Err(e) => {
                emit(&tx, &wake, UiEvent::StreamError(e.to_string()));
                break;
            }
        };

        if was_truncated {
            force_compact_next = true;
        }

        if abort.load(Ordering::Acquire) {
            if !turn_text.is_empty() {
                convo.push(json!({ "role": "assistant", "content": turn_text }));
            }
            break;
        }

        if turn_calls.is_empty() {
            if turn_text.trim().is_empty() && !abort.load(Ordering::Acquire) {
                if was_truncated && trunc_nudges < 2 {
                    trunc_nudges += 1;
                    convo.push(json!({
                        "role": "user",
                        "content": "[System notice: your previous step hit the context token ceiling before completing its output. Older tool history has now been compacted to free KV headroom — proceed concisely with your next action or direct answer.]"
                    }));
                    continue;
                }
                if empty_nudges < 1 {
                    empty_nudges += 1;
                    convo.push(json!({
                        "role": "user",
                        "content": "Your previous turn produced no visible reply or tool call. Answer the user directly now."
                    }));
                    continue;
                }
            }
            let mut final_msg = json!({ "role": "assistant", "content": turn_text });
            if !turn_thinking.trim().is_empty() {
                final_msg["reasoning_content"] = Value::String(turn_thinking);
            }
            convo.push(final_msg);
            break;
        }

        // Parse & normalize tool-call JSON BEFORE persisting assistant tool_calls to convo
        let mut parsed_calls: Vec<(String, String, String, std::result::Result<(Value, String), String>)> =
            Vec::with_capacity(turn_calls.len());
        let mut tc_json: Vec<Value> = Vec::with_capacity(turn_calls.len());
        for (id, name, raw_args) in turn_calls {
            let parsed = parse_tool_args_strict(&raw_args);
            let stored_args = match &parsed {
                Ok((_, canonical)) => canonical.clone(),
                Err(_) => "{}".to_string(),
            };
            tc_json.push(json!({
                "id": id,
                "type": "function",
                "function": { "name": name, "arguments": stored_args }
            }));
            parsed_calls.push((id, name, raw_args, parsed));
        }

        let mut assistant_msg = json!({
            "role": "assistant",
            "content": if turn_text.is_empty() { Value::Null } else { Value::String(turn_text) },
            "tool_calls": tc_json,
        });
        if !turn_thinking.trim().is_empty() {
            assistant_msg["reasoning_content"] = Value::String(turn_thinking);
        }
        convo.push(assistant_msg);

        let is_openrouter = !is_strata
            && !is_strata_http
            && !model_id.starts_with("lmstudio:")
            && !model_id.starts_with("mlx:")
            && !model_id.starts_with("ollama:");
        let supports_tool_vision = is_strata
            || is_strata_http
            || model_id.starts_with("lmstudio:")
            || model_id.starts_with("mlx:")
            || is_openrouter;

        let mut followup_vision_parts: Vec<Value> = Vec::new();
        let mut all_dups_this_iter = !parsed_calls.is_empty();
        let mut all_parse_errs_this_iter = !parsed_calls.is_empty();
        for (id, name, raw_args, parsed_res) in parsed_calls {
            if abort.load(Ordering::Acquire) {
                convo.push(json!({
                    "role": "tool",
                    "tool_call_id": id,
                    "name": name,
                    "content": "Tool execution aborted by user."
                }));
                continue;
            }

            let (args_val, args_canonical, parse_err_opt) = match parsed_res {
                Ok((val, canon)) => {
                    all_parse_errs_this_iter = false;
                    (val, canon, None)
                }
                Err(err_msg) => (json!({}), "{}".to_string(), Some(err_msg)),
            };

            let summary = summarize_tool_call(&name, &args_val);
            emit(
                &tx,
                &wake,
                UiEvent::ToolUse {
                    id: id.clone(),
                    name: name.clone(),
                    summary,
                    args_json: if parse_err_opt.is_some() { raw_args.clone() } else { args_canonical.clone() },
                },
            );

            let (raw_out, is_err, tool_imgs) = if let Some(perr) = parse_err_opt {
                all_dups_this_iter = false;
                let likely_truncated = was_truncated
                    || perr.contains("EOF while parsing")
                    || perr.contains("unexpected end");
                if likely_truncated {
                    force_compact_next = true;
                    (
                        format!(
                            "Tool call `{name}` was truncated mid-output because generation hit the output/context token ceiling ({perr}). Older tool history will be compacted automatically — retry `{name}` now, pass `path` FIRST before `content`, and write large files in smaller modular chunks."
                        ),
                        true,
                        Vec::new(),
                    )
                } else {
                    (
                        format!(
                            "Could not parse arguments for tool `{name}` ({perr}). Retry `{name}` ensuring every required parameter is complete and properly closed (for `jac__write_file` / `jac__edit_file`, pass `path` first)."
                        ),
                        true,
                        Vec::new(),
                    )
                }
            } else if permission == PermissionMode::Plan && is_mutating_tool(&name, &args_val) {
                all_dups_this_iter = false;
                (
                    format!(
                        "[Plan mode] Blocked mutating tool `{name}` because JAC is currently in Plan (read-only) mode. Present your proposed plan to the user or use read-only inspection tools instead."
                    ),
                    true,
                    Vec::new(),
                )
            } else {
                let mutating = is_mutating_tool(&name, &args_val);
                let never_block_action = name == "jac__desktop_act"
                    && matches!(
                        args_val.get("action").and_then(|x| x.as_str()).unwrap_or(""),
                        "hotkey" | "scroll" | "wait"
                    );
                let call_key = (name.clone(), args_canonical.clone());
                let block_dup = !mutating
                    && !never_block_action
                    && last_call_key.as_ref() == Some(&call_key);

                if block_dup {
                    (
                        "[Loop guard] Duplicate consecutive read-only tool call blocked: you just ran this exact tool with identical arguments. Do NOT repeat it — try a different approach or answer the user with what you already observed.".to_string(),
                        true,
                        Vec::new(),
                    )
                } else {
                    all_dups_this_iter = false;
                    if mutating || never_block_action {
                        last_call_key = None;
                    } else {
                        last_call_key = Some(call_key);
                    }
                    execute_tool(
                        &name,
                        args_val,
                        &cwd,
                        &http,
                        &mcp,
                        &mut active_toolkits,
                        &abort,
                        &tx,
                        &wake,
                    )
                    .await
                }
            };

            let out = cap_tool_output(raw_out, MAX_TOOL_OUTPUT_CHARS);
            emit(
                &tx,
                &wake,
                UiEvent::ToolResult {
                    id: id.clone(),
                    content: out.clone(),
                    is_error: is_err,
                },
            );

            let content = if !tool_imgs.is_empty() && supports_tool_vision {
                if is_openrouter {
                    // OpenRouter / Anthropic reject image_url inside role:"tool"; attach in a follow-up user msg.
                    for u in tool_imgs {
                        let img_url = encode_image_for_http(&u);
                        followup_vision_parts.push(json!({
                            "type": "image_url",
                            "image_url": { "url": img_url }
                        }));
                    }
                    Value::String(out)
                } else {
                    let mut parts = vec![json!({ "type": "text", "text": out })];
                    for u in tool_imgs {
                        let img_url = if is_strata { u } else { encode_image_for_http(&u) };
                        parts.push(json!({ "type": "image_url", "image_url": { "url": img_url } }));
                    }
                    Value::Array(parts)
                }
            } else {
                Value::String(out)
            };
            convo.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "name": name,
                "content": content,
            }));
        }

        if !followup_vision_parts.is_empty() {
            let mut user_parts = vec![json!({
                "type": "text",
                "text": "Attached screenshot(s) captured by the preceding tool call(s)."
            })];
            user_parts.extend(followup_vision_parts);
            convo.push(json!({
                "role": "user",
                "content": user_parts
            }));
        }

        if all_dups_this_iter {
            consecutive_dup_iters += 1;
        } else {
            consecutive_dup_iters = 0;
        }
        if all_parse_errs_this_iter {
            consecutive_parse_err_iters += 1;
        } else {
            consecutive_parse_err_iters = 0;
        }
    }

    // Never leave conversation history ending on a dangling role:"tool" message
    if convo
        .last()
        .and_then(|m| m.get("role"))
        .and_then(|r| r.as_str())
        == Some("tool")
    {
        let notice = if abort.load(Ordering::Acquire) {
            "[Stopped by user]"
        } else {
            "[Reached max tool steps]"
        };
        if !abort.load(Ordering::Acquire) {
            emit(&tx, &wake, UiEvent::TextDelta(format!("\n{notice}")));
        }
        convo.push(json!({ "role": "assistant", "content": notice }));
    }

    // Passively bank oracle-verified on-policy Harmony traces for JAC Sleep Mode BEFORE stripping reasoning_content
    if !abort.load(Ordering::Acquire) {
        let _ = crate::sleep::record_verified_turn_if_eligible(
            &cfg,
            &model_id,
            &cwd,
            &convo,
            turn_start_idx,
        );
    }

    // Strip reasoning_content and prune old images before persisting to long-term history
    prune_old_images(&mut convo, 2);
    for m in &mut convo {
        if let Some(obj) = m.as_object_mut() {
            obj.remove("reasoning_content");
        }
    }
    if turn_gen.load(Ordering::Acquire) == my_gen {
        *history.lock().await = convo;
        emit(&tx, &wake, UiEvent::StreamDone);
        refresh_credits(&http, &cfg, &tx, &wake).await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn stream_openai_compat(
    http: &reqwest::Client,
    url: &str,
    bearer: Option<&str>,
    model: &str,
    messages: &[Value],
    tools: &[Value],
    abort: &Arc<AtomicBool>,
    tx: &Sender<UiEvent>,
    wake: &Arc<dyn Fn() + Send + Sync>,
    out_thinking: &mut String,
    out_text: &mut String,
    out_calls: &mut Vec<(String, String, String)>,
    effort_target: EffortTarget<'_>,
) -> Result<bool> {
    let mut body = json!({
        "model": model,
        "messages": messages,
        "stream": true,
    });
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools.to_vec());
    }
    match effort_target {
        EffortTarget::Strata(eff) => match eff {
            EffortMode::None => {
                body["reasoning_effort"] = Value::String("none".into());
                body["enable_thinking"] = Value::Bool(false);
            }
            EffortMode::Auto => {
                body["reasoning_effort"] = Value::String("auto".into());
            }
            other => {
                body["reasoning_effort"] = Value::String(other.as_str().into());
            }
        },
        EffortTarget::LlamaServer {
            effort,
            supported_levels,
        } => {
            body["temperature"] = json!(0.6);
            if let Some(level) = crate::strata::resolve_llama_reasoning_effort(*effort, supported_levels) {
                body["reasoning_effort"] = Value::String(level.clone());
                body["chat_template_kwargs"] = json!({ "reasoning_effort": level });
            }
        }
        EffortTarget::OpenRouter(eff) => match eff {
            EffortMode::Auto => {}
            EffortMode::None => {
                body["reasoning"] = json!({ "effort": "none" });
            }
            EffortMode::Low => {
                body["reasoning"] = json!({ "effort": "low" });
            }
            EffortMode::Medium => {
                body["reasoning"] = json!({ "effort": "medium" });
            }
            EffortMode::High | EffortMode::Max => {
                body["reasoning"] = json!({ "effort": "high" });
            }
        },
        EffortTarget::None => {}
    }

    let mut req = http.post(url).json(&body);
    if let Some(k) = bearer {
        req = req.bearer_auth(k);
    }
    let resp = tokio::select! {
        biased;
        _ = wait_abort(abort) => return Ok(false),
        r = req.send() => r?,
    };
    if !resp.status().is_success() {
        let code = resp.status();
        let err = resp.text().await.unwrap_or_default();
        return Err(anyhow!("HTTP {code}: {}", err.chars().take(300).collect::<String>()));
    }

    let mut stream = resp.bytes_stream();
    let mut decoder = SseLineDecoder::new();
    let mut partial_calls: std::collections::BTreeMap<usize, (String, String, String)> =
        std::collections::BTreeMap::new();
    let mut last_tc_idx: Option<usize> = None;
    let mut next_tc_idx: usize = 0;
    let mut in_think = false;
    let mut first_tok_t: Option<std::time::Instant> = None;
    let mut delta_chunks: usize = 0;
    let mut server_tok_s: Option<f32> = None;
    let mut completion_tokens: Option<u64> = None;
    let mut hit_length_limit = false;
    let mut aborted = false;

    let process_line = |line: &str,
                            in_think: &mut bool,
                            first_tok_t: &mut Option<std::time::Instant>,
                            delta_chunks: &mut usize,
                            server_tok_s: &mut Option<f32>,
                            completion_tokens: &mut Option<u64>,
                            hit_length_limit: &mut bool,
                            out_thinking: &mut String,
                            out_text: &mut String,
                            partial_calls: &mut std::collections::BTreeMap<usize, (String, String, String)>,
                            last_tc_idx: &mut Option<usize>,
                            next_tc_idx: &mut usize|
     -> Result<()> {
        let trimmed = line.trim();
        let Some(data) = trimmed.strip_prefix("data:") else {
            // Also check for non-SSE raw JSON error body (e.g. OpenRouter streaming error)
            if trimmed.starts_with('{') {
                if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                    if let Some(err) = v.get("error") {
                        let msg = err
                            .get("message")
                            .and_then(|x| x.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| err.to_string());
                        return Err(anyhow!("API error: {msg}"));
                    }
                }
            }
            return Ok(());
        };
        let data = data.trim();
        if data == "[DONE]" || data.is_empty() {
            return Ok(());
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Ok(());
        };
        if let Some(tps) = v
            .get("timings")
            .and_then(|t| t.get("predicted_per_second"))
            .and_then(|x| x.as_f64())
        {
            if tps > 0.1 {
                *server_tok_s = Some(tps as f32);
            }
        }
        if let Some(ct) = v
            .get("usage")
            .and_then(|u| u.get("completion_tokens"))
            .and_then(|x| x.as_u64())
        {
            if ct > 0 {
                *completion_tokens = Some(ct);
            }
        }
        if let Some(err) = v.get("error") {
            let msg = err
                .get("message")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| err.to_string());
            return Err(anyhow!("Stream error: {msg}"));
        }
        if v.get("truncated").and_then(|x| x.as_bool()) == Some(true)
            || v.get("stop_type").and_then(|x| x.as_str()) == Some("limit")
        {
            *hit_length_limit = true;
        }
        let Some(choice0) = v.get("choices").and_then(|c| c.get(0)) else {
            return Ok(());
        };
        if let Some(fr) = choice0.get("finish_reason").and_then(|x| x.as_str()) {
            if fr == "length" || fr == "max_tokens" {
                *hit_length_limit = true;
            }
        }
        let Some(delta) = choice0.get("delta") else {
            return Ok(());
        };
        if let Some(r) = delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(|x| x.as_str())
        {
            if !r.is_empty() {
                if first_tok_t.is_none() {
                    *first_tok_t = Some(std::time::Instant::now());
                }
                *delta_chunks += 1;
                *in_think = true;
                out_thinking.push_str(r);
                emit(tx, wake, UiEvent::ThinkingDelta(r.to_string()));
            }
        }
        if let Some(c) = delta.get("content").and_then(|x| x.as_str()) {
            if !c.is_empty() {
                if first_tok_t.is_none() {
                    *first_tok_t = Some(std::time::Instant::now());
                }
                *delta_chunks += 1;
                if *in_think {
                    *in_think = false;
                    emit(tx, wake, UiEvent::ThinkingEnd);
                }
                out_text.push_str(c);
                emit(tx, wake, UiEvent::TextDelta(c.to_string()));
            }
        }
        if let Some(tcs) = delta.get("tool_calls").and_then(|x| x.as_array()) {
            if first_tok_t.is_none() {
                *first_tok_t = Some(std::time::Instant::now());
            }
            if *in_think {
                *in_think = false;
                emit(tx, wake, UiEvent::ThinkingEnd);
            }
            *delta_chunks += 1;
            for tc in tcs {
                let tc_id = tc
                    .get("id")
                    .and_then(|x| x.as_str())
                    .filter(|s| !s.is_empty());
                let idx = if let Some(i) = tc.get("index").and_then(|x| x.as_u64()) {
                    let i = i as usize;
                    *next_tc_idx = (*next_tc_idx).max(i + 1);
                    *last_tc_idx = Some(i);
                    i
                } else if tc_id.is_some() {
                    let i = *next_tc_idx;
                    *next_tc_idx += 1;
                    *last_tc_idx = Some(i);
                    i
                } else {
                    match *last_tc_idx {
                        Some(i) => i,
                        None => {
                            let i = *next_tc_idx;
                            *next_tc_idx += 1;
                            *last_tc_idx = Some(i);
                            i
                        }
                    }
                };
                let entry = partial_calls.entry(idx).or_insert_with(|| {
                    (
                        format!("call_{}", uuid::Uuid::new_v4().simple()),
                        String::new(),
                        String::new(),
                    )
                });
                if let Some(id) = tc_id {
                    entry.0 = id.to_string();
                }
                if let Some(f) = tc.get("function") {
                    if let Some(n) = f.get("name").and_then(|x| x.as_str()) {
                        if !n.is_empty() && entry.1 != n {
                            entry.1.push_str(n);
                        }
                    }
                    if let Some(a) = f.get("arguments").and_then(|x| x.as_str()) {
                        entry.2.push_str(a);
                    }
                }
            }
        }
        Ok(())
    };

    loop {
        let next_chunk = tokio::select! {
            biased;
            _ = wait_abort(abort) => {
                aborted = true;
                break;
            }
            c = stream.next() => c,
        };
        let Some(chunk) = next_chunk else {
            break;
        };
        let bytes = chunk?;
        for line in decoder.push_bytes(&bytes) {
            process_line(
                &line,
                &mut in_think,
                &mut first_tok_t,
                &mut delta_chunks,
                &mut server_tok_s,
                &mut completion_tokens,
                &mut hit_length_limit,
                out_thinking,
                out_text,
                &mut partial_calls,
                &mut last_tc_idx,
                &mut next_tc_idx,
            )?;
        }
    }

    if !aborted {
        if let Some(tail) = decoder.finish() {
            process_line(
                &tail,
                &mut in_think,
                &mut first_tok_t,
                &mut delta_chunks,
                &mut server_tok_s,
                &mut completion_tokens,
                &mut hit_length_limit,
                out_thinking,
                out_text,
                &mut partial_calls,
                &mut last_tc_idx,
                &mut next_tc_idx,
            )?;
        }
    }

    if in_think {
        emit(tx, wake, UiEvent::ThinkingEnd);
    }

    // Bail immediately on abort BEFORE flushing partial_calls so half-streamed tools never run
    if aborted || abort.load(Ordering::Acquire) {
        return Ok(false);
    }

    let local_effort_label = match effort_target {
        EffortTarget::Strata(eff) => Some(eff.as_str().to_string()),
        EffortTarget::LlamaServer {
            effort,
            supported_levels,
        } => Some(
            crate::strata::resolve_llama_reasoning_effort(*effort, supported_levels)
                .unwrap_or_else(|| effort.as_str().to_string()),
        ),
        _ => None,
    };
    if let (Some(active_eff), Some(t0)) = (local_effort_label, first_tok_t) {
        let secs = t0.elapsed().as_secs_f32().max(0.02);
        let tok_count = completion_tokens.map(|n| n as f32).unwrap_or(delta_chunks as f32);
        let tps = server_tok_s.unwrap_or_else(|| tok_count / secs);
        emit(
            tx,
            wake,
            UiEvent::StrataState {
                loaded: true,
                active_effort: Some(active_eff),
                tok_s: Some(tps),
            },
        );
    }
    for (_, tc) in partial_calls {
        if !tc.1.is_empty() {
            out_calls.push(tc);
        }
    }
    Ok(hit_length_limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_line_decoder_handles_split_multibyte_utf8_and_eof_residual() {
        let mut dec = SseLineDecoder::new();
        let line1 = "data: {\"delta\":{\"content\":\"Sleep 20 µA 🚀 日本語\"}}\r\n";
        let line2 = "data: {\"delta\":{\"content\":\"tail-no-newline\"}}";
        let full = format!("{line1}{line2}");
        let bytes = full.as_bytes();

        // Feed byte-by-byte so every multi-byte UTF-8 sequence is split across chunks!
        let mut collected = Vec::new();
        for b in bytes {
            collected.extend(dec.push_bytes(&[*b]));
        }
        if let Some(rem) = dec.finish() {
            collected.push(rem);
        }
        assert_eq!(collected.len(), 2);
        assert_eq!(collected[0], "data: {\"delta\":{\"content\":\"Sleep 20 µA 🚀 日本語\"}}");
        assert!(!collected[0].contains('\u{FFFD}'));
        assert_eq!(collected[1], line2);
    }

    #[test]
    fn parse_tool_args_strict_normalizes_and_rejects_malformed_json() {
        let (v, canon) = parse_tool_args_strict("  {\"path\": \"Cargo.toml\"} ").unwrap();
        assert_eq!(v["path"], "Cargo.toml");
        assert_eq!(canon, "{\"path\":\"Cargo.toml\"}");

        let (v_empty, canon_empty) = parse_tool_args_strict("   ").unwrap();
        assert_eq!(v_empty, json!({}));
        assert_eq!(canon_empty, "{}");

        let (v_fenced, _) = parse_tool_args_strict("```json\n{\"a\": 1}\n```").unwrap();
        assert_eq!(v_fenced["a"], 1);

        assert!(parse_tool_args_strict("{\"path\": \"unterminated").is_err());
        assert!(parse_tool_args_strict("[1, 2, 3]").is_err());
    }

    #[test]
    fn prune_old_images_keeps_only_latest_two() {
        let mut msgs = vec![
            json!({"role": "user", "content": [{"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,AAA"}}]}),
            json!({"role": "user", "content": [{"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,BBB"}}]}),
            json!({"role": "user", "content": [{"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,CCC"}}]}),
        ];
        prune_old_images(&mut msgs, 2);
        assert_eq!(msgs[0]["content"][0]["type"], "text");
        assert_eq!(msgs[1]["content"][0]["type"], "image_url");
        assert_eq!(msgs[2]["content"][0]["type"], "image_url");
    }

    #[test]
    fn summarize_tool_call_formats_pcb_cards_cleanly() {
        assert_eq!(
            summarize_tool_call(
                "jac__pcb_add_wire",
                &json!({"from_comp": "U1", "from_pin": "3V3", "to_comp": "C1", "to_pin": "1", "net": "3V3"})
            ),
            "U1.3V3 -> C1.1 (3V3)"
        );
        assert_eq!(
            summarize_tool_call(
                "jac__pcb_build_circuit",
                &json!({"components": [{"type": "esp32"}, {"type": "ldo_3v3"}], "wires": [{"from": "U2.VOUT", "to": "U1.3V3"}], "auto_route": true})
            ),
            "2 parts, 1 wires, route"
        );
        assert_eq!(
            summarize_tool_call(
                "jac__pcb_add_component",
                &json!({"type": "ldo_3v3", "ref": "U2", "value": "AMS1117-3.3"})
            ),
            "U2: ldo_3v3 (AMS1117-3.3)"
        );
    }

    #[test]
    fn infer_history_toolkits_persists_mcp_and_domains_across_turns() {
        let convo = vec![
            json!({"role": "user", "content": "hi"}),
            json!({"role": "assistant", "content": null, "tool_calls": [
                {"type": "function", "function": {"name": "jac__use_toolkit", "arguments": "{\"domain\": \"Social-YT\"}"}},
                {"type": "function", "function": {"name": "mcp__social-yt__x_bookmarks", "arguments": "{\"limit\": 1}"}},
                {"type": "function", "function": {"name": "jac__pcb_add_component", "arguments": "{}"}},
            ]}),
        ];
        let tks = infer_history_toolkits(&convo);
        assert_eq!(tks, vec!["pcb".to_string(), "social-yt".to_string()]);
        assert!(infer_history_toolkits(&[json!({"role": "user", "content": "fresh"})]).is_empty());
    }

    #[test]
    fn resolve_path_trims_atem_whitespace_and_expands_tilde() {
        let p = resolve_path("/tmp/work", "\n  /home/blackmamba/extract_dub_assets.sh \n");
        assert_eq!(p, PathBuf::from("/home/blackmamba/extract_dub_assets.sh"));

        let rel = resolve_path("/tmp/work", "  scripts/dub.py\n");
        assert_eq!(rel, PathBuf::from("/tmp/work/scripts/dub.py"));

        if let Some(home) = dirs::home_dir() {
            let tilde = resolve_path("/tmp/work", "  ~/Downloads/test.py ");
            assert_eq!(tilde, home.join("Downloads/test.py"));
        }
    }

    #[test]
    fn summarize_tool_call_collapses_multiline_atem_params() {
        let sum = summarize_tool_call(
            "jac__run_shell",
            &json!({"command": "\n  ffmpeg -i ep01.mkv -vn ep01.wav\n  ls -la\n"}),
        );
        assert_eq!(sum, "ffmpeg -i ep01.mkv -vn ep01.wav");
    }

    #[test]
    fn compact_convo_hysteresis_preserves_cache_below_high_water_and_frees_kv_above() {
        let mut convo = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "dub saiki k"}),
        ];
        // Under high_water: zero mutations for 100% KV prefix cache reuse
        let snap = convo.clone();
        assert!(!compact_convo_for_context_budget(&mut convo, &[], 5000, 3000, false));
        assert_eq!(convo, snap);

        // Push 12 large tool steps + reasoning blocks + large write_file payload
        let big_out = "line of shell output 0123456789abcdef\n".repeat(300);
        let big_code = "def synth_line(idx):\n    return idx * 2\n".repeat(250);
        for i in 0..12 {
            let args_str = serde_json::to_string(&json!({
                "path": format!("/tmp/dub_{i}.py"),
                "content": big_code,
            }))
            .unwrap();
            convo.push(json!({
                "role": "assistant",
                "content": null,
                "reasoning_content": "thinking deeply ".repeat(200),
                "tool_calls": [{
                    "id": format!("c{i}"),
                    "type": "function",
                    "function": { "name": "jac__write_file", "arguments": args_str }
                }]
            }));
            convo.push(json!({
                "role": "tool",
                "tool_call_id": format!("c{i}"),
                "name": "jac__run_shell",
                "content": big_out,
            }));
        }
        let before = estimate_request_tokens(&convo, &[]);
        assert!(before > 40_000, "expected >40K tokens before compaction, got {before}");

        assert!(compact_convo_for_context_budget(&mut convo, &[], 35_000, 20_000, false));
        let after = estimate_request_tokens(&convo, &[]);
        assert!(after <= 20_000, "expected <=20K tokens after compaction, got {after}");

        // Verify older tool_calls arguments remained valid JSON and kept `path`
        let first_asst_args = convo[2]["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .unwrap();
        let parsed_args: Value = serde_json::from_str(first_asst_args).unwrap();
        assert_eq!(parsed_args["path"], "/tmp/dub_0.py");

        // Verify newest tool result was kept intact verbatim
        let newest_tool = convo.last().unwrap()["content"].as_str().unwrap();
        assert!(!newest_tool.contains("[compacted earlier tool output"));
    }
}
