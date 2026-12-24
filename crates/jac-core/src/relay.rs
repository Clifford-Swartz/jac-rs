//! Native outbound WebSocket relay client (`wss://jaccode.org/ws`) for `jac-rs`.
//!
//! Connects outbound to the `JacHub` Cloudflare Durable Object with automatic
//! failover to `remote_fallback_url` while custom-domain DNS propagates,
//! zero router port-forwarding, and non-blocking handlers for:
//!   - Live JAC Agent chat, streaming tokens, thinking & tool cards, model/effort switching
//!   - Low-latency JPEG desktop screen streaming + normalized touch/mouse/keyboard actuation
//!   - Remote workspace file browsing, reading, and atomic saving
//!   - ProcessJob-guarded remote shell execution (`CREATE_NO_WINDOW` on Windows)

use crate::config::{atomic_write_bytes, JacConfig};
use crate::desktop;
use crate::job::ProcessJob;
use crate::types::{PanelId, TimelineItem, TimelineKind, ToolStatus};
use anyhow::{anyhow, Result};
use crossbeam_channel::{Receiver, Sender};
use futures_util::{SinkExt, StreamExt};
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, OnceLock,
};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest,
    http::{header::AUTHORIZATION, HeaderValue},
    Message,
};

#[derive(Debug, Clone, Default)]
pub struct RelayLiveStatus {
    pub enabled: bool,
    pub connected: bool,
    pub state_label: String,
    pub endpoint: String,
    pub last_error: Option<String>,
}

static RELAY_STATUS: OnceLock<RwLock<RelayLiveStatus>> = OnceLock::new();
static ACTIVE_SHELL_ABORTS: OnceLock<
    parking_lot::Mutex<std::collections::HashMap<String, Arc<AtomicBool>>>,
> = OnceLock::new();

fn shell_aborts_map(
) -> &'static parking_lot::Mutex<std::collections::HashMap<String, Arc<AtomicBool>>> {
    ACTIVE_SHELL_ABORTS.get_or_init(|| parking_lot::Mutex::new(std::collections::HashMap::new()))
}

fn status_cell() -> &'static RwLock<RelayLiveStatus> {
    RELAY_STATUS.get_or_init(|| {
        RwLock::new(RelayLiveStatus {
            enabled: false,
            connected: false,
            state_label: "Disabled".into(),
            endpoint: String::new(),
            last_error: None,
        })
    })
}

pub fn current_relay_status() -> RelayLiveStatus {
    status_cell().read().clone()
}

fn set_relay_status(
    enabled: bool,
    connected: bool,
    state_label: impl Into<String>,
    endpoint: impl Into<String>,
    last_error: Option<String>,
) {
    let mut g = status_cell().write();
    g.enabled = enabled;
    g.connected = connected;
    g.state_label = state_label.into();
    g.endpoint = endpoint.into();
    g.last_error = last_error;
}

#[derive(Debug, Clone)]
pub enum RelayAppAction {
    SendPrompt { prompt: String, new_chat: bool },
    AbortChat,
    NewChat,
    LoadConversation(String),
    RenameConversation { id: String, title: String },
    DeleteConversation(String),
    SelectModel(String),
    SelectEffort(String),
    OpenPanel { panel: PanelId, split: bool },
}

pub struct RelayBridgeHandle {
    pub out_tx: mpsc::UnboundedSender<Value>,
    pub action_rx: Receiver<RelayAppAction>,
    pub latest_snapshot: Arc<RwLock<Value>>,
}

pub fn timeline_item_to_wire(it: &TimelineItem) -> Value {
    match &it.kind {
        TimelineKind::User { text, .. } => json!({
            "id": it.id,
            "role": "user",
            "text": text,
            "startedAt": it.started_at_ms,
            "endedAt": it.ended_at_ms,
        }),
        TimelineKind::Thinking {
            text, finished, ..
        } => json!({
            "id": it.id,
            "role": "thinking",
            "text": text,
            "finished": finished,
            "startedAt": it.started_at_ms,
            "endedAt": it.ended_at_ms,
        }),
        TimelineKind::Tool {
            tool_use_id,
            name,
            summary,
            args_json,
            result,
            status,
            ..
        } => {
            let st = match status {
                ToolStatus::Running => "running",
                ToolStatus::Done => "done",
                ToolStatus::Error => "error",
            };
            json!({
                "id": tool_use_id,
                "role": "tool",
                "name": name,
                "summary": summary,
                "argsJson": args_json,
                "result": result.clone().unwrap_or_default(),
                "status": st,
                "startedAt": it.started_at_ms,
                "endedAt": it.ended_at_ms,
            })
        }
        TimelineKind::Assistant { text } => json!({
            "id": it.id,
            "role": "assistant",
            "text": text,
            "startedAt": it.started_at_ms,
            "endedAt": it.ended_at_ms,
        }),
        TimelineKind::Error { text } => json!({
            "id": it.id,
            "role": "error",
            "text": text,
            "startedAt": it.started_at_ms,
            "endedAt": it.ended_at_ms,
        }),
    }
}

pub fn spawn_relay_bridge(
    config: Arc<RwLock<JacConfig>>,
    on_action_wake: impl Fn() + Send + Sync + 'static,
) -> RelayBridgeHandle {
    spawn_relay_bridge_with_snapshot(
        config,
        json!({
            "cwd": "",
            "activeModel": "",
            "effort": "auto",
            "strataLoaded": false,
            "streaming": false,
            "localModels": [],
            "cloudModels": [],
            "chatItems": [],
        }),
        on_action_wake,
    )
}

pub fn spawn_relay_bridge_with_snapshot(
    config: Arc<RwLock<JacConfig>>,
    initial_snapshot: Value,
    on_action_wake: impl Fn() + Send + Sync + 'static,
) -> RelayBridgeHandle {
    let (out_tx, out_rx) = mpsc::unbounded_channel::<Value>();
    let (action_tx, action_rx) = crossbeam_channel::unbounded::<RelayAppAction>();
    let latest_snapshot = Arc::new(RwLock::new(initial_snapshot));
    let snap_clone = latest_snapshot.clone();
    let wake = Arc::new(on_action_wake);

    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("jac relay tokio runtime");
        rt.block_on(relay_loop(config, out_rx, action_tx, snap_clone, wake));
    });

    RelayBridgeHandle {
        out_tx,
        action_rx,
        latest_snapshot,
    }
}

fn with_machine_role_query(raw_url: &str) -> String {
    let trimmed = raw_url.trim();
    if trimmed.contains("role=machine") {
        return trimmed.to_string();
    }
    if trimmed.contains('?') {
        format!("{trimmed}&role=machine")
    } else {
        format!("{trimmed}?role=machine")
    }
}

fn detect_host_info() -> (String, String, String) {
    let os = if cfg!(windows) {
        "Windows 11".to_string()
    } else if cfg!(target_os = "macos") {
        "macOS".to_string()
    } else {
        std::env::consts::OS.to_string()
    };
    let arch = std::env::consts::ARCH.to_string();
    let gpu = detect_gpu_name();
    (os, arch, gpu)
}

#[cfg(windows)]
fn detect_gpu_name() -> String {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    for idx in ["0000", "0001"] {
        let key = format!(
            r"HKLM\SYSTEM\CurrentControlSet\Control\Class\{{4d36e968-e325-11ce-bfc1-08002be10318}}\{idx}"
        );
        if let Ok(out) = std::process::Command::new("reg")
            .args(["query", &key, "/v", "DriverDesc"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            let txt = String::from_utf8_lossy(&out.stdout);
            for line in txt.lines() {
                if let Some((_, rhs)) = line.split_once("REG_SZ") {
                    let name = rhs.trim();
                    if !name.is_empty() && !name.contains("Basic Display") {
                        return name.to_string();
                    }
                }
            }
        }
    }
    String::new()
}

#[cfg(target_os = "macos")]
fn detect_gpu_name() -> String {
    if let Ok(out) = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .output()
    {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    "Apple Silicon".into()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn detect_gpu_name() -> String {
    if let Ok(out) = std::process::Command::new("lspci").output() {
        let txt = String::from_utf8_lossy(&out.stdout);
        for line in txt.lines() {
            if (line.contains("VGA") || line.contains("Display"))
                && (line.contains("RX ") || line.contains("RTX ") || line.contains("Radeon") || line.contains("NVIDIA"))
            {
                if let Some((_, rhs)) = line.split_once(": ") {
                    return rhs.trim().to_string();
                }
            }
        }
    }
    String::new()
}

async fn relay_loop(
    config: Arc<RwLock<JacConfig>>,
    mut app_out_rx: mpsc::UnboundedReceiver<Value>,
    action_tx: Sender<RelayAppAction>,
    latest_snapshot: Arc<RwLock<Value>>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let (host_os, host_arch, host_gpu) = detect_host_info();
    let mut backoff_ms: u64 = 1000;

    loop {
        let (enabled, primary_url, fallback_url, machine_name, token) = {
            let c = config.read();
            (
                c.remote_enabled,
                c.remote_relay_url.trim().to_string(),
                c.remote_fallback_url.trim().to_string(),
                c.remote_machine_name.trim().to_string(),
                c.remote_machine_token.trim().to_string(),
            )
        };

        if !enabled || token.is_empty() || primary_url.is_empty() {
            // Drain any queued outbound deltas while disabled so memory stays flat
            while app_out_rx.try_recv().is_ok() {}
            let label = if !enabled {
                "Disabled"
            } else {
                "Needs machine token"
            };
            set_relay_status(enabled, false, label, "", None);
            backoff_ms = 1000;
            tokio::time::sleep(Duration::from_millis(1200)).await;
            continue;
        }

        let mut candidates = vec![primary_url.clone()];
        if !fallback_url.is_empty() && fallback_url != primary_url {
            candidates.push(fallback_url.clone());
        }

        let mut connected_ws = None;
        let mut connected_endpoint = String::new();
        let mut last_err = String::new();

        for cand in &candidates {
            set_relay_status(true, false, "Connecting…", cand.clone(), None);
            let ws_url = with_machine_role_query(cand);
            match dial_relay(&ws_url, &token).await {
                Ok(stream) => {
                    connected_ws = Some(stream);
                    connected_endpoint = cand.clone();
                    break;
                }
                Err(e) => {
                    last_err = e.to_string();
                }
            }
        }

        let Some(ws_stream) = connected_ws else {
            set_relay_status(
                true,
                false,
                "Reconnecting…",
                primary_url,
                Some(last_err),
            );
            tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
            backoff_ms = (backoff_ms * 2).min(15_000);
            continue;
        };

        backoff_ms = 1000;
        set_relay_status(true, true, "Connected", connected_endpoint.clone(), None);
        wake();

        let (mut ws_sink, mut ws_source) = ws_stream.split();
        let (internal_tx, mut internal_rx) = mpsc::unbounded_channel::<Value>();

        // Send initial machine.hello with hardware metadata + current workbench snapshot
        let snap_now = latest_snapshot.read().clone();
        let hello = json!({
            "type": "machine.hello",
            "hostname": machine_name,
            "os": host_os,
            "arch": host_arch,
            "gpu": host_gpu,
            "cwd": snap_now.get("cwd").and_then(|x| x.as_str()).unwrap_or(""),
            "activeModel": snap_now.get("activeModel").and_then(|x| x.as_str()).unwrap_or(""),
            "strataLoaded": snap_now.get("strataLoaded").and_then(|x| x.as_bool()).unwrap_or(false),
            "streaming": snap_now.get("streaming").and_then(|x| x.as_bool()).unwrap_or(false),
            "snapshot": snap_now,
        });
        if ws_sink
            .send(Message::Text(hello.to_string().into()))
            .await
            .is_err()
        {
            continue;
        }

        let mut heartbeat = tokio::time::interval(Duration::from_secs(20));
        heartbeat.tick().await;
        let mut cfg_watch = tokio::time::interval(Duration::from_secs(2));
        cfg_watch.tick().await;

        let disconnect_err: Option<String> = loop {
            tokio::select! {
                _ = heartbeat.tick() => {
                    if let Err(e) = ws_sink.send(Message::Text("ping".into())).await {
                        break Some(format!("Heartbeat send failed: {e}"));
                    }
                }
                _ = cfg_watch.tick() => {
                    let c = config.read();
                    if !c.remote_enabled
                        || c.remote_machine_token.trim() != token
                        || c.remote_relay_url.trim() != primary_url
                    {
                        let _ = ws_sink.close().await;
                        break None;
                    }
                }
                Some(out_val) = app_out_rx.recv() => {
                    if let Err(e) = ws_sink.send(Message::Text(out_val.to_string().into())).await {
                        break Some(format!("Outbound send failed: {e}"));
                    }
                }
                Some(reply_val) = internal_rx.recv() => {
                    if let Err(e) = ws_sink.send(Message::Text(reply_val.to_string().into())).await {
                        break Some(format!("Reply send failed: {e}"));
                    }
                }
                incoming = ws_source.next() => {
                    match incoming {
                        Some(Ok(Message::Text(txt))) => {
                            let s: &str = txt.as_ref();
                            if s == "pong" {
                                continue;
                            }
                            if s == "ping" {
                                let _ = ws_sink.send(Message::Text("pong".into())).await;
                                continue;
                            }
                            if let Ok(val) = serde_json::from_str::<Value>(s) {
                                handle_incoming_command(
                                    val,
                                    &internal_tx,
                                    &action_tx,
                                    &latest_snapshot,
                                    &wake,
                                );
                            }
                        }
                        Some(Ok(Message::Ping(p))) => {
                            let _ = ws_sink.send(Message::Pong(p)).await;
                        }
                        Some(Ok(Message::Close(frame))) => {
                            let reason = frame
                                .map(|f| f.reason.to_string())
                                .unwrap_or_else(|| "Closed by server".into());
                            break Some(reason);
                        }
                        Some(Err(e)) => {
                            break Some(format!("WebSocket read error: {e}"));
                        }
                        None => {
                            break Some("Connection closed".into());
                        }
                        _ => {}
                    }
                }
            }
        };

        set_relay_status(
            true,
            false,
            "Reconnecting…",
            connected_endpoint,
            disconnect_err,
        );
        wake();
        tokio::time::sleep(Duration::from_millis(1000)).await;
    }
}

async fn dial_relay(
    ws_url: &str,
    token: &str,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
> {
    let mut req = ws_url.into_client_request()?;
    let bearer = HeaderValue::from_str(&format!("Bearer {token}"))?;
    req.headers_mut().insert(AUTHORIZATION, bearer);
    req.headers_mut().insert(
        "User-Agent",
        HeaderValue::from_static(concat!("jac-rs/", env!("CARGO_PKG_VERSION"))),
    );

    let (stream, _) =
        tokio::time::timeout(Duration::from_secs(12), tokio_tungstenite::connect_async(req))
            .await
            .map_err(|_| anyhow!("Timed out connecting to {ws_url}"))??;
    Ok(stream)
}

fn handle_incoming_command(
    msg: Value,
    reply_tx: &mpsc::UnboundedSender<Value>,
    action_tx: &Sender<RelayAppAction>,
    latest_snapshot: &Arc<RwLock<Value>>,
    wake: &Arc<dyn Fn() + Send + Sync>,
) {
    let msg_type = msg.get("type").and_then(|x| x.as_str()).unwrap_or("");
    let client_id = msg
        .get("clientId")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    let req_id = msg
        .get("reqId")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());

    match msg_type {
        "sync.request" => {
            let snap = latest_snapshot.read().clone();
            let mut out = json!({
                "type": "machine.snapshot",
                "snapshot": snap,
            });
            if let Some(cid) = client_id {
                out["clientId"] = Value::String(cid);
            }
            let _ = reply_tx.send(out);
            wake();
        }
        "chat.send" => {
            if let Some(prompt) = msg.get("prompt").and_then(|x| x.as_str()) {
                let new_chat = msg
                    .get("newChat")
                    .and_then(|x| x.as_bool())
                    .unwrap_or(false);
                let _ = action_tx.send(RelayAppAction::SendPrompt {
                    prompt: prompt.to_string(),
                    new_chat,
                });
                wake();
            }
        }
        "chat.abort" => {
            let _ = action_tx.send(RelayAppAction::AbortChat);
            wake();
        }
        "chat.new" => {
            let _ = action_tx.send(RelayAppAction::NewChat);
            wake();
        }
        "chat.load" => {
            if let Some(cid) = msg.get("conversationId").and_then(|x| x.as_str()) {
                let _ = action_tx.send(RelayAppAction::LoadConversation(cid.to_string()));
                wake();
            }
        }
        "chat.rename" => {
            if let (Some(cid), Some(title)) = (
                msg.get("conversationId").and_then(|x| x.as_str()),
                msg.get("title").and_then(|x| x.as_str()),
            ) {
                let _ = action_tx.send(RelayAppAction::RenameConversation {
                    id: cid.to_string(),
                    title: title.to_string(),
                });
                wake();
            }
        }
        "chat.delete" => {
            if let Some(cid) = msg.get("conversationId").and_then(|x| x.as_str()) {
                let _ = action_tx.send(RelayAppAction::DeleteConversation(cid.to_string()));
                wake();
            }
        }
        "models.select" => {
            if let Some(mid) = msg.get("modelId").and_then(|x| x.as_str()) {
                let _ = action_tx.send(RelayAppAction::SelectModel(mid.to_string()));
                wake();
            }
        }
        "effort.select" => {
            if let Some(eff) = msg.get("effort").and_then(|x| x.as_str()) {
                let _ = action_tx.send(RelayAppAction::SelectEffort(eff.to_string()));
                wake();
            }
        }
        "panel.open" => {
            if let Some(pid) = msg
                .get("panel")
                .and_then(|x| x.as_str())
                .and_then(PanelId::from_name)
            {
                let split = msg.get("split").and_then(|x| x.as_bool()).unwrap_or(true);
                let _ = action_tx.send(RelayAppAction::OpenPanel { panel: pid, split });
                wake();
            }
        }
        "screen.capture" => {
            let max_w = msg
                .get("maxWidth")
                .and_then(|x| x.as_u64())
                .unwrap_or(1280)
                .clamp(480, 2560) as u32;
            let quality = msg
                .get("quality")
                .and_then(|x| x.as_u64())
                .unwrap_or(68)
                .clamp(30, 92) as u8;
            let tx = reply_tx.clone();
            tokio::task::spawn_blocking(move || match desktop::capture_screen_jpeg(max_w, quality) {
                Ok(frame) => {
                    let mut out = json!({
                        "type": "screen.frame",
                        "jpeg": frame.jpeg_b64,
                        "originX": frame.origin_x,
                        "originY": frame.origin_y,
                        "screenW": frame.screen_w,
                        "screenH": frame.screen_h,
                        "frameW": frame.frame_w,
                        "frameH": frame.frame_h,
                        "ts": chrono::Utc::now().timestamp_millis(),
                    });
                    if let Some(cid) = client_id {
                        out["clientId"] = Value::String(cid);
                    }
                    if let Some(rid) = req_id {
                        out["reqId"] = Value::String(rid);
                    }
                    let _ = tx.send(out);
                }
                Err(e) => {
                    let mut out = json!({
                        "type": "error",
                        "message": format!("Screen capture error: {e}"),
                    });
                    if let Some(cid) = client_id {
                        out["clientId"] = Value::String(cid);
                    }
                    if let Some(rid) = req_id {
                        out["reqId"] = Value::String(rid);
                    }
                    let _ = tx.send(out);
                }
            });
        }
        "screen.windows" => {
            let tx = reply_tx.clone();
            tokio::task::spawn_blocking(move || {
                let wins: Vec<Value> = desktop::list_visible_windows()
                    .into_iter()
                    .map(|w| {
                        json!({
                            "title": w.title,
                            "x": w.x,
                            "y": w.y,
                            "w": w.w,
                            "h": w.h,
                            "isForeground": w.is_foreground,
                        })
                    })
                    .collect();
                let mut out = json!({
                    "type": "screen.windows.res",
                    "windows": wins,
                });
                if let Some(cid) = client_id {
                    out["clientId"] = Value::String(cid);
                }
                if let Some(rid) = req_id {
                    out["reqId"] = Value::String(rid);
                }
                let _ = tx.send(out);
            });
        }
        "screen.act" => {
            let tx = reply_tx.clone();
            tokio::task::spawn_blocking(move || {
                let (ox, oy, sw, sh) = desktop::primary_monitor_bounds();
                let mut act = msg.clone();
                act["fast"] = Value::Bool(true);
                if let (Some(nx), Some(ny)) = (
                    msg.get("nx").and_then(|x| x.as_f64()),
                    msg.get("ny").and_then(|x| x.as_f64()),
                ) {
                    let px = ox + ((nx.clamp(0.0, 1.0) * (sw as f64)).round() as i32);
                    let py = oy + ((ny.clamp(0.0, 1.0) * (sh as f64)).round() as i32);
                    act["x"] = json!(px);
                    act["y"] = json!(py);
                }
                if let (Some(nx2), Some(ny2)) = (
                    msg.get("nx2").and_then(|x| x.as_f64()),
                    msg.get("ny2").and_then(|x| x.as_f64()),
                ) {
                    let px2 = ox + ((nx2.clamp(0.0, 1.0) * (sw as f64)).round() as i32);
                    let py2 = oy + ((ny2.clamp(0.0, 1.0) * (sh as f64)).round() as i32);
                    act["x2"] = json!(px2);
                    act["y2"] = json!(py2);
                }
                let mut out = match desktop::desktop_act(&act) {
                    Ok(summary) => json!({
                        "type": "screen.act.res",
                        "ok": true,
                        "summary": summary,
                    }),
                    Err(e) => json!({
                        "type": "screen.act.res",
                        "ok": false,
                        "error": e.to_string(),
                    }),
                };
                if let Some(cid) = client_id {
                    out["clientId"] = Value::String(cid);
                }
                if let Some(rid) = req_id {
                    out["reqId"] = Value::String(rid);
                }
                let _ = tx.send(out);
            });
        }
        "fs.list" => {
            let requested = msg
                .get("path")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let fallback_cwd = latest_snapshot
                .read()
                .get("cwd")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let tx = reply_tx.clone();
            tokio::task::spawn_blocking(move || {
                let mut out = handle_fs_list(&requested, &fallback_cwd);
                if let Some(cid) = client_id {
                    out["clientId"] = Value::String(cid);
                }
                if let Some(rid) = req_id {
                    out["reqId"] = Value::String(rid);
                }
                let _ = tx.send(out);
            });
        }
        "fs.read" => {
            let path = msg
                .get("path")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let tx = reply_tx.clone();
            tokio::task::spawn_blocking(move || {
                let mut out = handle_fs_read(&path);
                if let Some(cid) = client_id {
                    out["clientId"] = Value::String(cid);
                }
                if let Some(rid) = req_id {
                    out["reqId"] = Value::String(rid);
                }
                let _ = tx.send(out);
            });
        }
        "fs.write" => {
            let path = msg
                .get("path")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let content = msg
                .get("content")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let tx = reply_tx.clone();
            tokio::task::spawn_blocking(move || {
                let mut out = match atomic_write_bytes(Path::new(&path), content.as_bytes()) {
                    Ok(()) => json!({
                        "type": "fs.write.res",
                        "ok": true,
                        "path": path,
                        "bytes": content.len(),
                    }),
                    Err(e) => json!({
                        "type": "fs.write.res",
                        "ok": false,
                        "path": path,
                        "error": e.to_string(),
                    }),
                };
                if let Some(cid) = client_id {
                    out["clientId"] = Value::String(cid);
                }
                if let Some(rid) = req_id {
                    out["reqId"] = Value::String(rid);
                }
                let _ = tx.send(out);
            });
        }
        "shell.exec" => {
            let command = msg
                .get("command")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let timeout_sec = msg
                .get("timeoutSec")
                .and_then(|x| x.as_u64())
                .unwrap_or(60)
                .clamp(1, 300);
            let req_cwd = msg
                .get("cwd")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let snap_cwd = latest_snapshot
                .read()
                .get("cwd")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let cwd = if !req_cwd.is_empty() && Path::new(&req_cwd).is_dir() {
                req_cwd
            } else if !snap_cwd.is_empty() && Path::new(&snap_cwd).is_dir() {
                snap_cwd
            } else {
                dirs::home_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .display()
                    .to_string()
            };
            let abort_flag = Arc::new(AtomicBool::new(false));
            if let Some(ref rid) = req_id {
                shell_aborts_map().lock().insert(rid.clone(), abort_flag.clone());
            }
            let tx = reply_tx.clone();
            tokio::spawn(async move {
                let mut out =
                    execute_shell_bounded(&command, &cwd, timeout_sec, Some(abort_flag)).await;
                if let Some(ref rid) = req_id {
                    shell_aborts_map().lock().remove(rid);
                }
                if let Some(cid) = client_id {
                    out["clientId"] = Value::String(cid);
                }
                if let Some(rid) = req_id {
                    out["reqId"] = Value::String(rid);
                }
                let _ = tx.send(out);
            });
        }
        "shell.abort" => {
            let target_req = msg
                .get("targetReqId")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim();
            let mut aborted_count = 0usize;
            {
                let map = shell_aborts_map().lock();
                if !target_req.is_empty() {
                    if let Some(flag) = map.get(target_req) {
                        flag.store(true, Ordering::SeqCst);
                        aborted_count += 1;
                    }
                } else {
                    for flag in map.values() {
                        flag.store(true, Ordering::SeqCst);
                        aborted_count += 1;
                    }
                }
            }
            let mut out = json!({
                "type": "shell.abort.res",
                "ok": true,
                "targetReqId": target_req,
                "aborted": aborted_count,
            });
            if let Some(cid) = client_id {
                out["clientId"] = Value::String(cid);
            }
            if let Some(rid) = req_id {
                out["reqId"] = Value::String(rid);
            }
            let _ = reply_tx.send(out);
        }
        _ => {}
    }
}

fn discover_fs_roots() -> Vec<String> {
    let mut roots = Vec::new();
    if let Some(home) = dirs::home_dir() {
        roots.push(home.display().to_string().replace('\\', "/"));
        let proj = home.join("Desktop").join("Projects");
        if proj.is_dir() {
            roots.push(proj.display().to_string().replace('\\', "/"));
        }
    }
    #[cfg(windows)]
    {
        for letter in b'C'..=b'Z' {
            let drive = format!("{}:/", letter as char);
            if Path::new(&drive).is_dir() {
                roots.push(drive);
            }
        }
    }
    #[cfg(not(windows))]
    {
        roots.push("/".into());
    }
    roots
}

fn handle_fs_list(requested: &str, fallback_cwd: &str) -> Value {
    let target = if requested == "~" {
        dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
    } else if !requested.is_empty() {
        PathBuf::from(requested)
    } else if !fallback_cwd.is_empty() && Path::new(fallback_cwd).is_dir() {
        PathBuf::from(fallback_cwd)
    } else {
        dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
    };

    let rd = match std::fs::read_dir(&target) {
        Ok(r) => r,
        Err(e) => {
            return json!({
                "type": "fs.list.res",
                "ok": false,
                "error": format!("{}: {e}", target.display()),
            });
        }
    };

    let mut dirs_vec = Vec::new();
    let mut files_vec = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let meta = entry.metadata().ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let norm_path = path.display().to_string().replace('\\', "/");
        let item = (
            name.to_lowercase(),
            json!({
                "name": name,
                "path": norm_path,
                "isDir": is_dir,
                "size": size,
            }),
        );
        if is_dir {
            dirs_vec.push(item);
        } else {
            files_vec.push(item);
        }
    }
    dirs_vec.sort_by(|a, b| a.0.cmp(&b.0));
    files_vec.sort_by(|a, b| a.0.cmp(&b.0));

    let entries: Vec<Value> = dirs_vec
        .into_iter()
        .chain(files_vec.into_iter())
        .take(500)
        .map(|(_, v)| v)
        .collect();

    let norm_cur = target.display().to_string().replace('\\', "/");
    let parent = target
        .parent()
        .map(|p| p.display().to_string().replace('\\', "/"))
        .unwrap_or_default();

    json!({
        "type": "fs.list.res",
        "ok": true,
        "path": norm_cur,
        "parent": parent,
        "roots": discover_fs_roots(),
        "entries": entries,
    })
}

fn handle_fs_read(path_str: &str) -> Value {
    const MAX_PREVIEW: usize = 256 * 1024;
    let p = Path::new(path_str);
    let bytes = match std::fs::read(p) {
        Ok(b) => b,
        Err(e) => {
            return json!({
                "type": "fs.read.res",
                "ok": false,
                "error": format!("{}: {e}", p.display()),
            });
        }
    };
    let truncated = bytes.len() > MAX_PREVIEW;
    let slice = if truncated {
        &bytes[..MAX_PREVIEW]
    } else {
        &bytes[..]
    };
    let content = String::from_utf8_lossy(slice).to_string();
    json!({
        "type": "fs.read.res",
        "ok": true,
        "path": p.display().to_string().replace('\\', "/"),
        "size": bytes.len(),
        "truncated": truncated,
        "content": content,
    })
}

const CWD_MARKER_START: &[u8] = b"\n__JAC_CWD_8f3a__:";
const CWD_MARKER_END: &[u8] = b":__END_JAC_CWD__";

fn extract_and_strip_cwd_marker(stdout_bytes: &mut Vec<u8>, tail_bytes: &[u8]) -> Option<String> {
    // 1. Check direct suffix inside captured stdout_bytes (normal <= 64 KB output)
    if let Some(end_pos) = stdout_bytes
        .windows(CWD_MARKER_END.len())
        .rposition(|w| w == CWD_MARKER_END)
    {
        if let Some(rel_start) = stdout_bytes[..end_pos]
            .windows(CWD_MARKER_START.len())
            .rposition(|w| w == CWD_MARKER_START)
        {
            let pwd_start = rel_start + CWD_MARKER_START.len();
            let pwd = String::from_utf8_lossy(&stdout_bytes[pwd_start..end_pos]).to_string();
            let after_end = end_pos + CWD_MARKER_END.len();
            // Remove exactly the marker span (keeping any trailing bytes if present)
            stdout_bytes.drain(rel_start..after_end);
            if !pwd.is_empty() && Path::new(&pwd).is_dir() {
                return Some(pwd);
            }
        }
    }
    // 2. Fallback: check rolling tail buffer when stdout exceeded the 64 KB capture cap
    if !tail_bytes.is_empty() {
        if let Some(end_pos) = tail_bytes
            .windows(CWD_MARKER_END.len())
            .rposition(|w| w == CWD_MARKER_END)
        {
            if let Some(rel_start) = tail_bytes[..end_pos]
                .windows(CWD_MARKER_START.len())
                .rposition(|w| w == CWD_MARKER_START)
            {
                let pwd_start = rel_start + CWD_MARKER_START.len();
                let pwd = String::from_utf8_lossy(&tail_bytes[pwd_start..end_pos]).to_string();
                if !pwd.is_empty() && Path::new(&pwd).is_dir() {
                    return Some(pwd);
                }
            }
        }
    }
    None
}

async fn execute_shell_bounded(
    command: &str,
    cwd: &str,
    timeout_sec: u64,
    abort: Option<Arc<AtomicBool>>,
) -> Value {
    let t0 = Instant::now();
    if command.trim().is_empty() {
        return json!({
            "type": "shell.exec.res",
            "ok": false,
            "command": command,
            "code": -1,
            "stdout": "",
            "stderr": "Empty command",
            "durationMs": 0,
        });
    }

    #[cfg(windows)]
    let mut cmd = {
        let wrapped = format!(
            "$ErrorActionPreference = 'Continue'; [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; {command}\n$__jac_ec = if ($LASTEXITCODE -ne $null) {{ $LASTEXITCODE }} elseif ($?) {{ 0 }} else {{ 1 }}; Write-Host -NoNewline (\"`n__JAC_CWD_8f3a__:\" + (Get-Location).Path + \":__END_JAC_CWD__\"); exit $__jac_ec"
        );
        let mut c = tokio::process::Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &wrapped]);
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        c
    };

    #[cfg(not(windows))]
    let mut cmd = {
        // Normalize CRLF / lone CR from mobile/Windows clipboards so multi-line bash & heredocs (`EOF`) never break
        let norm_cmd = command.replace("\r\n", "\n").replace('\r', "\n");
        let (shell, supports_local_trap) = if Path::new("/bin/bash").is_file() {
            ("/bin/bash", true)
        } else if Path::new("/bin/zsh").is_file() {
            ("/bin/zsh", true)
        } else {
            ("/bin/sh", false)
        };
        let wrapped = if supports_local_trap {
            format!(
                "__jac_on_exit() {{\n  local __ec=$?\n  trap - EXIT\n  printf '\\n__JAC_CWD_8f3a__:%s:__END_JAC_CWD__' \"$PWD\"\n  exit \"$__ec\"\n}}\ntrap __jac_on_exit EXIT\n{norm_cmd}\n"
            )
        } else {
            format!("{norm_cmd}\n")
        };
        let mut c = tokio::process::Command::new(shell);
        // Non-login `-c` avoids Pop!_OS `/etc/profile.d/im-config_wayland.sh` fork storm while keeping full Bash syntax
        c.args(["-c", &wrapped]);
        #[cfg(unix)]
        c.process_group(0);
        let cur_path = std::env::var("PATH").unwrap_or_default();
        let home = std::env::var("HOME").unwrap_or_default();
        c.env(
            "PATH",
            format!("{home}/.local/bin:{home}/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:{cur_path}"),
        );
        c
    };

    cmd.current_dir(cwd)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(ch) => ch,
        Err(e) => {
            return json!({
                "type": "shell.exec.res",
                "ok": false,
                "command": command,
                "cwd": cwd,
                "code": -1,
                "stdout": "",
                "stderr": format!("Failed to spawn shell: {e}"),
                "durationMs": t0.elapsed().as_millis() as u64,
            });
        }
    };

    let child_pid = child.id();
    let job = ProcessJob::new();
    if let (Some(ref j), Some(pid)) = (&job, child_pid) {
        j.assign_pid(pid);
    }

    let kill_tree = |pid_opt: Option<u32>, job_opt: &Option<ProcessJob>| {
        if let Some(j) = job_opt {
            j.terminate_all();
        }
        #[cfg(windows)]
        if let Some(pid) = pid_opt {
            use std::os::windows::process::CommandExt;
            let _ = std::process::Command::new("taskkill")
                .args(["/F", "/T", "/PID", &pid.to_string()])
                .creation_flags(0x0800_0000)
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

    const CAP: usize = 64 * 1024;
    const TAIL_CAP: usize = 1024;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_acc = Arc::new(parking_lot::Mutex::new((Vec::<u8>::new(), Vec::<u8>::new(), false)));
    let err_acc = Arc::new(parking_lot::Mutex::new((Vec::<u8>::new(), false)));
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
                let slice = &chunk[..n];
                let mut g = out_acc_c.lock();
                let rem = CAP.saturating_sub(g.0.len());
                if rem > 0 {
                    let take = n.min(rem);
                    g.0.extend_from_slice(&slice[..take]);
                    if take < n {
                        g.2 = true;
                    }
                } else {
                    g.2 = true;
                }
                if g.2 {
                    g.1.extend_from_slice(slice);
                    if g.1.len() > TAIL_CAP {
                        let drop_n = g.1.len() - TAIL_CAP;
                        g.1.drain(..drop_n);
                    }
                }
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
                let rem = CAP.saturating_sub(g.0.len());
                if rem > 0 {
                    let take = n.min(rem);
                    g.0.extend_from_slice(&chunk[..take]);
                    if take < n {
                        g.1 = true;
                    }
                } else {
                    g.1 = true;
                }
            }
        }
    });

    let wait_abort_cancel = async {
        match abort {
            Some(flag) => {
                while !flag.load(Ordering::Acquire) {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            }
            None => std::future::pending::<()>().await,
        }
    };

    enum WaitOutcome {
        Exited(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Aborted,
    }

    let outcome = tokio::select! {
        biased;
        _ = wait_abort_cancel => {
            kill_tree(child_pid, &job);
            let _ = child.kill().await;
            let _ = child.wait().await;
            WaitOutcome::Aborted
        }
        _ = tokio::time::sleep(Duration::from_secs(timeout_sec)) => {
            kill_tree(child_pid, &job);
            let _ = child.kill().await;
            let _ = child.wait().await;
            WaitOutcome::TimedOut
        }
        st = child.wait() => WaitOutcome::Exited(st),
    };

    // Never hang if a background daemon (e.g. `systemctl --user start ...` or `foo &`) inherited stdout/stderr:
    // drain up to 150 ms after shell exit, then abort reader tasks to close pipe FDs cleanly.
    let out_abort = read_stdout.abort_handle();
    let err_abort = read_stderr.abort_handle();
    if tokio::time::timeout(Duration::from_millis(150), async {
        let _ = read_stdout.await;
        let _ = read_stderr.await;
    })
    .await
    .is_err()
    {
        out_abort.abort();
        err_abort.abort();
    }

    let (mut stdout_bytes, tail_bytes, out_trunc) = std::mem::take(&mut *out_acc.lock());
    let (stderr_bytes, err_trunc) = std::mem::take(&mut *err_acc.lock());
    let final_cwd = extract_and_strip_cwd_marker(&mut stdout_bytes, &tail_bytes)
        .unwrap_or_else(|| cwd.to_string())
        .replace('\\', "/");

    let mut stdout = String::from_utf8_lossy(&stdout_bytes).to_string();
    if out_trunc {
        stdout.push_str("\n...[stdout truncated at 64 KB]");
    }
    let mut stderr = String::from_utf8_lossy(&stderr_bytes).to_string();
    if err_trunc {
        stderr.push_str("\n...[stderr truncated at 64 KB]");
    }

    match outcome {
        WaitOutcome::Exited(Ok(status)) => json!({
            "type": "shell.exec.res",
            "ok": true,
            "command": command,
            "cwd": final_cwd,
            "code": status.code().unwrap_or(-1),
            "stdout": stdout,
            "stderr": stderr,
            "durationMs": t0.elapsed().as_millis() as u64,
        }),
        WaitOutcome::Exited(Err(e)) => json!({
            "type": "shell.exec.res",
            "ok": false,
            "command": command,
            "cwd": final_cwd,
            "code": -1,
            "stdout": stdout,
            "stderr": format!("Shell wait error: {e}"),
            "durationMs": t0.elapsed().as_millis() as u64,
        }),
        WaitOutcome::TimedOut => {
            if !stderr.is_empty() && !stderr.ends_with('\n') {
                stderr.push('\n');
            }
            stderr.push_str(&format!(
                "Command timed out after {timeout_sec}s (process group terminated cleanly)"
            ));
            json!({
                "type": "shell.exec.res",
                "ok": false,
                "command": command,
                "cwd": final_cwd,
                "code": -1,
                "stdout": stdout,
                "stderr": stderr,
                "durationMs": t0.elapsed().as_millis() as u64,
            })
        }
        WaitOutcome::Aborted => {
            if !stderr.is_empty() && !stderr.ends_with('\n') {
                stderr.push('\n');
            }
            stderr.push_str("Command aborted by user (process group terminated)");
            json!({
                "type": "shell.exec.res",
                "ok": false,
                "command": command,
                "cwd": final_cwd,
                "code": 130,
                "stdout": stdout,
                "stderr": stderr,
                "aborted": true,
                "durationMs": t0.elapsed().as_millis() as u64,
            })
        }
    }
}

// ---------------------------------------------------------------------------
// 1-Click Browser Device-Code Pairing Flow (RFC 8628 style)
// ---------------------------------------------------------------------------
#[derive(Debug, Clone)]
pub enum BrowserPairStatus {
    Requesting,
    WaitingApproval {
        pair_code: String,
        pair_url: String,
    },
    Approved {
        handle: String,
        machine_id: String,
        machine_name: String,
        machine_token: String,
        relay_url: String,
    },
    Failed(String),
}

pub fn relay_ws_to_http_origin(ws_url: &str) -> String {
    let trimmed = ws_url.trim();
    if trimmed.is_empty() {
        return "https://jaccode.org".to_string();
    }
    let http_url = if let Some(rest) = trimmed.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("ws://") {
        format!("http://{rest}")
    } else if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    if let Some((scheme, after)) = http_url.split_once("://") {
        let host = after.split(['/', '?']).next().unwrap_or("jaccode.org");
        return format!("{scheme}://{host}");
    }
    "https://jaccode.org".to_string()
}

pub fn parse_token_slice_handle(token: &str) -> Option<String> {
    let s = token.trim();
    let rest = s.strip_prefix("mt_")?;
    if let Some((handle, secret)) = rest.split_once('.') {
        if !handle.is_empty() && !secret.is_empty() {
            return Some(handle.to_string());
        }
    }
    if !rest.is_empty() {
        Some("cliff".to_string())
    } else {
        None
    }
}

pub fn start_browser_pair_flow(
    relay_ws_url: String,
    machine_name: String,
) -> (
    Arc<RwLock<BrowserPairStatus>>,
    Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::{AtomicBool, Ordering};

    let status = Arc::new(RwLock::new(BrowserPairStatus::Requesting));
    let cancel = Arc::new(AtomicBool::new(false));
    let status_bg = status.clone();
    let cancel_bg = cancel.clone();

    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(r) => r,
            Err(e) => {
                *status_bg.write() =
                    BrowserPairStatus::Failed(format!("Runtime error: {e}"));
                return;
            }
        };

        rt.block_on(async move {
            let origin = relay_ws_to_http_origin(&relay_ws_url);
            let (os, arch, gpu) = detect_host_info();
            let hostname = std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOSTNAME"))
                .unwrap_or_else(|_| "JAC-Workstation".into());
            let clean_name = if machine_name.trim().is_empty() {
                hostname.clone()
            } else {
                machine_name.trim().to_string()
            };

            let client = match reqwest::Client::builder()
                .timeout(Duration::from_secs(12))
                .build()
            {
                Ok(c) => c,
                Err(e) => {
                    *status_bg.write() =
                        BrowserPairStatus::Failed(format!("HTTP client error: {e}"));
                    return;
                }
            };

            let req_url = format!("{origin}/api/pair/request");
            let req_res = client
                .post(&req_url)
                .json(&json!({
                    "machineName": clean_name,
                    "os": os,
                    "arch": arch,
                    "gpu": gpu,
                    "hostname": hostname,
                }))
                .send()
                .await;

            let body: Value = match req_res {
                Ok(resp) => match resp.json().await {
                    Ok(v) => v,
                    Err(e) => {
                        *status_bg.write() = BrowserPairStatus::Failed(format!(
                            "Invalid gateway response: {e}"
                        ));
                        return;
                    }
                },
                Err(e) => {
                    *status_bg.write() = BrowserPairStatus::Failed(format!(
                        "Could not reach {origin}: {e}"
                    ));
                    return;
                }
            };

            if body.get("ok").and_then(|v| v.as_bool()) != Some(true) {
                let err = body
                    .get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Pairing request rejected");
                *status_bg.write() = BrowserPairStatus::Failed(err.to_string());
                return;
            }

            let pair_code = body
                .get("pairCode")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let poll_secret = body
                .get("pollSecret")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let pair_url = body
                .get("pairUrl")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("{origin}/?pair={pair_code}"));

            if pair_code.is_empty() || poll_secret.is_empty() {
                *status_bg.write() = BrowserPairStatus::Failed(
                    "Gateway returned incomplete pairing challenge".into(),
                );
                return;
            }

            *status_bg.write() = BrowserPairStatus::WaitingApproval {
                pair_code: pair_code.clone(),
                pair_url,
            };

            let poll_url = format!("{origin}/api/pair/poll");
            let deadline = Instant::now() + Duration::from_secs(600);

            while Instant::now() < deadline {
                for _ in 0..10 {
                    if cancel_bg.load(Ordering::Relaxed) {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }

                let poll_res = client
                    .post(&poll_url)
                    .json(&json!({
                        "pairCode": pair_code,
                        "pollSecret": poll_secret,
                    }))
                    .send()
                    .await;

                let Ok(resp) = poll_res else {
                    continue;
                };
                let status_code = resp.status();
                let Ok(v) = resp.json::<Value>().await else {
                    continue;
                };

                if status_code.as_u16() == 404 || status_code.as_u16() == 401 {
                    let err = v
                        .get("error")
                        .and_then(|x| x.as_str())
                        .unwrap_or("Pairing request expired");
                    *status_bg.write() = BrowserPairStatus::Failed(err.to_string());
                    return;
                }

                if v.get("pairStatus").and_then(|x| x.as_str()) == Some("approved") {
                    let token = v
                        .get("machineToken")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string();
                    if !token.is_empty() {
                        let handle = v
                            .get("handle")
                            .and_then(|x| x.as_str())
                            .unwrap_or("slice")
                            .to_string();
                        let machine_id = v
                            .get("machineId")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string();
                        let m_name = v
                            .get("machineName")
                            .and_then(|x| x.as_str())
                            .unwrap_or(&clean_name)
                            .to_string();
                        let r_url = v
                            .get("relayUrl")
                            .and_then(|x| x.as_str())
                            .unwrap_or("wss://jaccode.org/ws")
                            .to_string();
                        *status_bg.write() = BrowserPairStatus::Approved {
                            handle,
                            machine_id,
                            machine_name: m_name,
                            machine_token: token,
                            relay_url: r_url,
                        };
                        return;
                    }
                }
            }

            *status_bg.write() =
                BrowserPairStatus::Failed("Pairing timed out after 10 minutes".into());
        });
    });

    (status, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_relay_ws_url_to_http_origin_and_parses_slice_handles() {
        assert_eq!(
            relay_ws_to_http_origin("wss://jaccode.org/ws"),
            "https://jaccode.org"
        );
        assert_eq!(
            relay_ws_to_http_origin("ws://127.0.0.1:8787/ws?role=machine"),
            "http://127.0.0.1:8787"
        );
        assert_eq!(relay_ws_to_http_origin(""), "https://jaccode.org");

        assert_eq!(
            parse_token_slice_handle("mt_seldon.99aabbcc"),
            Some("seldon".to_string())
        );
        assert_eq!(
            parse_token_slice_handle("mt_legacyhex123456"),
            Some("cliff".to_string())
        );
        assert_eq!(parse_token_slice_handle(""), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn execute_shell_bounded_handles_multiline_heredoc_crlf_bashisms_daemon_and_cd() {
        let tmp = std::env::temp_dir().join(format!("jac_shell_test_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp).unwrap();
        let script_path = tmp.join("guardian_test.sh");

        // 1. Multi-line heredoc with CRLF endings, `#!/usr/bin/env bash`, `set -euo pipefail`, `[[ ]]`, and `{1..3}`
        let cmd = format!(
            "cat << 'EOF' > '{}'\r\n#!/usr/bin/env bash\r\nset -euo pipefail\r\nitems=()\r\nfor i in {{1..3}}; do\r\n  [[ \"$i\" -gt 0 ]] && items+=(\"$i\")\r\ndone\r\necho \"ok:${{#items[@]}}\"\r\nEOF\r\nchmod +x '{}'\r\n'{}'",
            script_path.display(),
            script_path.display(),
            script_path.display()
        );
        let res = execute_shell_bounded(&cmd, tmp.to_str().unwrap(), 10, None).await;
        assert_eq!(res["ok"], true);
        assert_eq!(res["code"], 0, "stderr={}", res["stderr"]);
        assert_eq!(res["stdout"].as_str().unwrap().trim(), "ok:3");

        // 2. Detached background child inheriting stdout/stderr must NOT hang for timeout
        let t0 = Instant::now();
        let res_bg = execute_shell_bounded("(sleep 10) &\necho 'detached-ready'", tmp.to_str().unwrap(), 8, None).await;
        assert_eq!(res_bg["code"], 0);
        assert_eq!(res_bg["stdout"].as_str().unwrap().trim(), "detached-ready");
        assert!(t0.elapsed() < Duration::from_secs(2), "daemon FD leak hung execute_shell_bounded: {:?}", t0.elapsed());

        // 3. Stateful `cd` updates returned `cwd` without polluting stdout, and preserves non-zero exit status
        let sub = tmp.join("nested_dir");
        std::fs::create_dir_all(&sub).unwrap();
        let res_cd = execute_shell_bounded("cd nested_dir && printf 'clean-out'", tmp.to_str().unwrap(), 5, None).await;
        assert_eq!(res_cd["code"], 0);
        assert_eq!(res_cd["stdout"], "clean-out");
        assert!(res_cd["cwd"].as_str().unwrap().ends_with("nested_dir"));

        let res_fail = execute_shell_bounded("set -e\ncd nested_dir\n(exit 17)", tmp.to_str().unwrap(), 5, None).await;
        assert_eq!(res_fail["code"], 17);
        assert!(res_fail["cwd"].as_str().unwrap().ends_with("nested_dir"));

        // 4. Live abort kills entire Unix process group promptly
        let abort = Arc::new(AtomicBool::new(false));
        let abort_c = abort.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            abort_c.store(true, Ordering::SeqCst);
        });
        let t_ab = Instant::now();
        let res_ab = execute_shell_bounded("sleep 30", tmp.to_str().unwrap(), 15, Some(abort)).await;
        assert_eq!(res_ab["aborted"], true);
        assert!(t_ab.elapsed() < Duration::from_secs(2));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
