use crate::context::PanelContext;
use crossbeam_channel::{unbounded, Receiver, Sender};
use egui::epaint::CubicBezierShape;
use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, ScrollArea, Sense,
    Stroke, StrokeKind, Vec2,
};
use jac_core::config::jac_home_dir;
use jac_ui::theme::JacPalette;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeKind {
    Trigger,
    HttpRequest,
    AiQuery,
    Transform,
    IfBranch,
    Delay,
    Log,
}

impl NodeKind {
    const ALL: &'static [NodeKind] = &[
        NodeKind::Trigger,
        NodeKind::HttpRequest,
        NodeKind::AiQuery,
        NodeKind::Transform,
        NodeKind::IfBranch,
        NodeKind::Delay,
        NodeKind::Log,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Trigger => "Trigger",
            Self::HttpRequest => "HTTP Request",
            Self::AiQuery => "AI Query",
            Self::Transform => "Transform",
            Self::IfBranch => "If Branch",
            Self::Delay => "Delay",
            Self::Log => "Log",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::Trigger => "TRG",
            Self::HttpRequest => "HTTP",
            Self::AiQuery => "AI",
            Self::Transform => "XFM",
            Self::IfBranch => "IF",
            Self::Delay => "DLY",
            Self::Log => "LOG",
        }
    }

    fn color(self, pal: &JacPalette) -> Color32 {
        match self {
            Self::Trigger => pal.success,
            Self::HttpRequest => pal.accent,
            Self::AiQuery => pal.violet,
            Self::Transform => pal.amber,
            Self::IfBranch => Color32::from_rgb(236, 128, 178),
            Self::Delay => Color32::from_rgb(100, 200, 210),
            Self::Log => pal.dim,
        }
    }

    fn has_input(self) -> bool {
        !matches!(self, Self::Trigger)
    }

    fn output_ports(self) -> &'static [&'static str] {
        match self {
            Self::IfBranch => &["True", "False"],
            _ => &["Out"],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WorkflowNode {
    id: u64,
    kind: NodeKind,
    title: String,
    pos: [f32; 2],
    #[serde(default)]
    payload: String,
    #[serde(default)]
    http_method: String,
    #[serde(default)]
    http_url: String,
    #[serde(default)]
    http_body: String,
    #[serde(default)]
    ai_prompt: String,
    #[serde(default)]
    ai_model: String,
    #[serde(default)]
    transform_mode: String,
    #[serde(default)]
    transform_arg: String,
    #[serde(default)]
    transform_arg2: String,
    #[serde(default)]
    if_op: String,
    #[serde(default)]
    if_value: String,
    #[serde(default)]
    delay_ms: u64,
    #[serde(default)]
    log_prefix: String,
}

impl WorkflowNode {
    fn new(id: u64, kind: NodeKind, pos: Pos2) -> Self {
        Self {
            id,
            kind,
            title: kind.label().to_string(),
            pos: [pos.x, pos.y],
            payload: if kind == NodeKind::Trigger {
                "Hello from JAC Workflow".into()
            } else {
                String::new()
            },
            http_method: "GET".into(),
            http_url: "https://httpbin.org/get".into(),
            http_body: String::new(),
            ai_prompt: "Summarize cleanly:\n{{input}}".into(),
            ai_model: String::new(),
            transform_mode: "uppercase".into(),
            transform_arg: String::new(),
            transform_arg2: String::new(),
            if_op: "contains".into(),
            if_value: "ok".into(),
            delay_ms: 400,
            log_prefix: "Result".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct WorkflowWire {
    id: u64,
    from_node: u64,
    from_port: usize,
    to_node: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WorkflowFile {
    name: String,
    nodes: Vec<WorkflowNode>,
    wires: Vec<WorkflowWire>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeRunState {
    Idle,
    Running,
    Done,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogLevel {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone)]
struct ExecLogEntry {
    time: String,
    node_title: String,
    level: LogLevel,
    message: String,
}

enum ExecEvent {
    NodeStarted(u64),
    NodeFinished {
        node_id: u64,
        output: String,
        elapsed_ms: u128,
    },
    NodeError {
        node_id: u64,
        error: String,
    },
    Log {
        node_title: String,
        level: LogLevel,
        message: String,
    },
    RunFinished {
        cancelled: bool,
    },
}

#[derive(Debug, Clone, Copy)]
enum PendingWire {
    FromOutput { node_id: u64, port: usize },
    FromInput { node_id: u64 },
}

pub struct WorkflowPanel {
    workflow_name: String,
    nodes: Vec<WorkflowNode>,
    wires: Vec<WorkflowWire>,
    next_node_id: u64,
    next_wire_id: u64,

    // Canvas camera
    pan: Vec2,
    zoom: f32,
    spawn_counter: usize,

    // Selection & interaction
    selected_node: Option<u64>,
    selected_wire: Option<u64>,
    dragging_node: Option<u64>,
    panning_canvas: bool,
    pending_wire: Option<PendingWire>,

    // Execution state
    running: bool,
    cancel_flag: Option<Arc<AtomicBool>>,
    cancel_notify: Option<Arc<tokio::sync::Notify>>,
    node_states: HashMap<u64, NodeRunState>,
    node_outputs: HashMap<u64, String>,
    node_timings: HashMap<u64, u128>,
    logs: Vec<ExecLogEntry>,
    log_drawer_open: bool,

    // Persistence
    saved_files: Vec<String>,
    files_loaded: bool,
    status_msg: String,

    tx: Sender<ExecEvent>,
    rx: Receiver<ExecEvent>,
}

impl Default for WorkflowPanel {
    fn default() -> Self {
        let (tx, rx) = unbounded();
        let mut p = Self {
            workflow_name: "starter-pipeline".into(),
            nodes: Vec::new(),
            wires: Vec::new(),
            next_node_id: 1,
            next_wire_id: 1,
            pan: Vec2::new(40.0, 40.0),
            zoom: 1.0,
            spawn_counter: 0,
            selected_node: None,
            selected_wire: None,
            dragging_node: None,
            panning_canvas: false,
            pending_wire: None,
            running: false,
            cancel_flag: None,
            cancel_notify: None,
            node_states: HashMap::new(),
            node_outputs: HashMap::new(),
            node_timings: HashMap::new(),
            logs: Vec::new(),
            log_drawer_open: true,
            saved_files: Vec::new(),
            files_loaded: false,
            status_msg: "Click ports to wire nodes. Drag background to pan, scroll to zoom.".into(),
            tx,
            rx,
        };
        p.load_starter_graph();
        p
    }
}

impl WorkflowPanel {
    fn load_starter_graph(&mut self) {
        self.nodes.clear();
        self.wires.clear();
        self.node_states.clear();
        self.node_outputs.clear();
        self.node_timings.clear();

        let mut n1 = WorkflowNode::new(1, NodeKind::Trigger, Pos2::new(60.0, 120.0));
        n1.payload = "JAC native workflow engine ready".into();

        let mut n2 = WorkflowNode::new(2, NodeKind::Transform, Pos2::new(320.0, 120.0));
        n2.transform_mode = "template".into();
        n2.transform_arg = "[PROCESSED] {{input}}".into();

        let mut n3 = WorkflowNode::new(3, NodeKind::Log, Pos2::new(580.0, 120.0));
        n3.log_prefix = "Pipeline Output".into();

        self.nodes = vec![n1, n2, n3];
        self.wires = vec![
            WorkflowWire {
                id: 1,
                from_node: 1,
                from_port: 0,
                to_node: 2,
            },
            WorkflowWire {
                id: 2,
                from_node: 2,
                from_port: 0,
                to_node: 3,
            },
        ];
        self.next_node_id = 4;
        self.next_wire_id = 3;
        self.selected_node = Some(1);
    }

    fn workflows_dir() -> PathBuf {
        jac_home_dir().join("workflows")
    }

    fn refresh_saved_files(&mut self) {
        let dir = Self::workflows_dir();
        let mut names = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.extension().and_then(|e| e.to_str()) == Some("json") {
                    if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                        names.push(stem.to_string());
                    }
                }
            }
        }
        names.sort();
        self.saved_files = names;
        self.files_loaded = true;
    }

    fn save_workflow(&mut self) {
        let dir = Self::workflows_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.status_msg = format!("Failed to create workflows dir: {e}");
            return;
        }
        let slug: String = self
            .workflow_name
            .trim()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let file_stem = if slug.is_empty() { "untitled".to_string() } else { slug };
        let path = dir.join(format!("{file_stem}.json"));
        let data = WorkflowFile {
            name: self.workflow_name.clone(),
            nodes: self.nodes.clone(),
            wires: self.wires.clone(),
        };
        match serde_json::to_string_pretty(&data) {
            Ok(json_str) => match std::fs::write(&path, json_str) {
                Ok(_) => {
                    self.status_msg = format!("Saved {}", path.display());
                    self.refresh_saved_files();
                }
                Err(e) => self.status_msg = format!("Save failed: {e}"),
            },
            Err(e) => self.status_msg = format!("Serialize failed: {e}"),
        }
    }

    fn load_workflow(&mut self, stem: &str) {
        let path = Self::workflows_dir().join(format!("{stem}.json"));
        match std::fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<WorkflowFile>(&raw) {
                Ok(wf) => {
                    self.workflow_name = wf.name;
                    self.nodes = wf.nodes;
                    self.wires = wf.wires;
                    self.next_node_id = self.nodes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
                    self.next_wire_id = self.wires.iter().map(|w| w.id).max().unwrap_or(0) + 1;
                    self.selected_node = None;
                    self.selected_wire = None;
                    self.node_states.clear();
                    self.node_outputs.clear();
                    self.node_timings.clear();
                    self.status_msg = format!("Loaded workflow '{stem}'");
                }
                Err(e) => self.status_msg = format!("Invalid workflow JSON: {e}"),
            },
            Err(e) => self.status_msg = format!("Failed to read {stem}: {e}"),
        }
    }

    fn poll_events(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                ExecEvent::NodeStarted(id) => {
                    self.node_states.insert(id, NodeRunState::Running);
                }
                ExecEvent::NodeFinished {
                    node_id,
                    output,
                    elapsed_ms,
                } => {
                    self.node_states.insert(node_id, NodeRunState::Done);
                    self.node_outputs.insert(node_id, output);
                    self.node_timings.insert(node_id, elapsed_ms);
                }
                ExecEvent::NodeError { node_id, error } => {
                    self.node_states.insert(node_id, NodeRunState::Error);
                    self.node_outputs.insert(node_id, format!("ERROR: {error}"));
                }
                ExecEvent::Log {
                    node_title,
                    level,
                    message,
                } => {
                    self.logs.push(ExecLogEntry {
                        time: chrono::Local::now().format("%H:%M:%S%.3f").to_string(),
                        node_title,
                        level,
                        message,
                    });
                    if self.logs.len() > 500 {
                        self.logs.drain(0..100);
                    }
                }
                ExecEvent::RunFinished { cancelled } => {
                    self.running = false;
                    self.cancel_flag = None;
                    self.cancel_notify = None;
                    self.status_msg = if cancelled {
                        "Workflow execution stopped.".into()
                    } else {
                        "Workflow execution finished.".into()
                    };
                }
            }
        }
    }

    fn start_execution(&mut self, ctx: &PanelContext<'_>, egui_ctx: egui::Context) {
        if self.running || self.nodes.is_empty() {
            return;
        }
        self.running = true;
        self.log_drawer_open = true;
        self.node_states.clear();
        self.node_outputs.clear();
        self.node_timings.clear();
        self.status_msg = "Executing workflow (BFS)...".into();

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_notify = Arc::new(tokio::sync::Notify::new());
        self.cancel_flag = Some(cancel.clone());
        self.cancel_notify = Some(cancel_notify.clone());

        let nodes_map: HashMap<u64, WorkflowNode> =
            self.nodes.iter().cloned().map(|n| (n.id, n)).collect();
        let wires = self.wires.clone();
        let cfg = ctx.cfg.read();
        let api_key = cfg.openrouter_api_key.clone();
        let default_model = cfg.active_model_id();
        drop(cfg);

        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok();
            let send_ev = |ev: ExecEvent| {
                let _ = tx.send(ev);
                egui_ctx.request_repaint();
            };

            let mut incoming_count: HashMap<u64, usize> = HashMap::new();
            let mut outgoing: HashMap<(u64, usize), Vec<u64>> = HashMap::new();
            for w in &wires {
                *incoming_count.entry(w.to_node).or_insert(0) += 1;
                outgoing
                    .entry((w.from_node, w.from_port))
                    .or_default()
                    .push(w.to_node);
            }

            // Seed BFS queue with Trigger nodes, or all root nodes with 0 incoming edges
            let mut roots: Vec<u64> = nodes_map
                .values()
                .filter(|n| n.kind == NodeKind::Trigger)
                .map(|n| n.id)
                .collect();
            if roots.is_empty() {
                roots = nodes_map
                    .keys()
                    .copied()
                    .filter(|id| incoming_count.get(id).copied().unwrap_or(0) == 0)
                    .collect();
            }
            roots.sort();

            send_ev(ExecEvent::Log {
                node_title: "Runner".into(),
                level: LogLevel::Info,
                message: format!("Starting BFS run with {} entry node(s).", roots.len()),
            });

            let mut queue: VecDeque<(u64, String)> = VecDeque::new();
            for r in roots {
                queue.push_back((r, String::new()));
            }

            let mut visit_count: HashMap<u64, usize> = HashMap::new();
            let mut cancelled = false;

            while let Some((node_id, input)) = queue.pop_front() {
                if cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                let count = visit_count.entry(node_id).or_insert(0);
                *count += 1;
                if *count > 32 {
                    send_ev(ExecEvent::Log {
                        node_title: format!("Node #{node_id}"),
                        level: LogLevel::Error,
                        message: "Cycle guard triggered (>32 visits). Skipping.".into(),
                    });
                    continue;
                }

                let Some(node) = nodes_map.get(&node_id) else {
                    continue;
                };

                send_ev(ExecEvent::NodeStarted(node_id));
                let t0 = Instant::now();

                let exec_res: Result<(String, usize), String> = match node.kind {
                    NodeKind::Trigger => Ok((node.payload.clone(), 0)),
                    NodeKind::Delay => {
                        let total = node.delay_ms;
                        let mut elapsed = 0u64;
                        while elapsed < total {
                            if cancel.load(Ordering::Relaxed) {
                                cancelled = true;
                                break;
                            }
                            let step = (total - elapsed).min(50);
                            std::thread::sleep(Duration::from_millis(step));
                            elapsed += step;
                        }
                        Ok((input.clone(), 0))
                    }
                    NodeKind::Log => {
                        let msg = if node.log_prefix.trim().is_empty() {
                            input.clone()
                        } else {
                            format!("{}: {}", node.log_prefix.trim(), input)
                        };
                        send_ev(ExecEvent::Log {
                            node_title: node.title.clone(),
                            level: LogLevel::Success,
                            message: msg.clone(),
                        });
                        Ok((input.clone(), 0))
                    }
                    NodeKind::Transform => match node.transform_mode.as_str() {
                        "uppercase" => Ok((input.to_uppercase(), 0)),
                        "lowercase" => Ok((input.to_lowercase(), 0)),
                        "trim" => Ok((input.trim().to_string(), 0)),
                        "replace" => Ok((input.replace(&node.transform_arg, &node.transform_arg2), 0)),
                        "json_field" => (|| -> Result<(String, usize), String> {
                            let v = serde_json::from_str::<Value>(&input)
                                .map_err(|e| format!("JSON parse error: {e}"))?;
                            let mut cur = &v;
                            for part in node.transform_arg.split('.').filter(|s| !s.is_empty()) {
                                if let Some(next) = cur
                                    .get(part)
                                    .or_else(|| part.parse::<usize>().ok().and_then(|idx| cur.get(idx)))
                                {
                                    cur = next;
                                } else {
                                    return Err(format!(
                                        "JSON field '{}' not found",
                                        node.transform_arg
                                    ));
                                }
                            }
                            let s = if let Some(str_val) = cur.as_str() {
                                str_val.to_string()
                            } else {
                                cur.to_string()
                            };
                            Ok((s, 0))
                        })(),
                        _ => {
                            // template
                            let out = if node.transform_arg.is_empty() {
                                input.clone()
                            } else {
                                node.transform_arg.replace("{{input}}", &input)
                            };
                            Ok((out, 0))
                        }
                    },
                    NodeKind::IfBranch => {
                        let matched = match node.if_op.as_str() {
                            "equals" => input.trim() == node.if_value.trim(),
                            "starts_with" => input.trim().starts_with(node.if_value.trim()),
                            "not_empty" => !input.trim().is_empty(),
                            "greater_than" => {
                                let a = input.trim().parse::<f64>().unwrap_or(0.0);
                                let b = node.if_value.trim().parse::<f64>().unwrap_or(0.0);
                                a > b
                            }
                            _ => input.to_lowercase().contains(&node.if_value.to_lowercase()),
                        };
                        let port = if matched { 0 } else { 1 };
                        send_ev(ExecEvent::Log {
                            node_title: node.title.clone(),
                            level: LogLevel::Info,
                            message: format!(
                                "Branch -> {} ({} '{}')",
                                if matched { "True" } else { "False" },
                                node.if_op,
                                node.if_value
                            ),
                        });
                        Ok((input.clone(), port))
                    }
                    NodeKind::HttpRequest => {
                        let url = node.http_url.replace("{{input}}", &input);
                        let body = node.http_body.replace("{{input}}", &input);
                        let method = node.http_method.to_uppercase();
                        if let Some(rt_ref) = rt.as_ref() {
                            let c_flag = cancel.clone();
                            let c_not = cancel_notify.clone();
                            let res = rt_ref.block_on(async move {
                                tokio::select! {
                                    _ = wait_for_cancel(&c_flag, &c_not) => None,
                                    r = async {
                                        let client = reqwest::Client::builder()
                                            .timeout(Duration::from_secs(20))
                                            .build()
                                            .map_err(|e| e.to_string())?;
                                        let req = match method.as_str() {
                                            "POST" => client.post(&url).body(body),
                                            "PUT" => client.put(&url).body(body),
                                            "DELETE" => client.delete(&url),
                                            _ => client.get(&url),
                                        };
                                        let resp = req.send().await.map_err(|e| e.to_string())?;
                                        let status = resp.status();
                                        let text = resp.text().await.map_err(|e| e.to_string())?;
                                        if !status.is_success() {
                                            return Err(format!("HTTP {status}: {}", truncate_str(&text, 200)));
                                        }
                                        Ok((text, 0))
                                    } => Some(r),
                                }
                            });
                            match res {
                                Some(r) => r,
                                None => {
                                    cancelled = true;
                                    Err("Cancelled".into())
                                }
                            }
                        } else {
                            Err("Failed to create tokio runtime".into())
                        }
                    }
                    NodeKind::AiQuery => {
                        let prompt = node.ai_prompt.replace("{{input}}", &input);
                        let chosen_model = if !node.ai_model.trim().is_empty() {
                            node.ai_model.trim().to_string()
                        } else {
                            default_model
                                .strip_prefix("or:")
                                .unwrap_or("anthropic/claude-sonnet-4")
                                .to_string()
                        };
                        if let Some(rt_ref) = rt.as_ref() {
                            let c_flag = cancel.clone();
                            let c_not = cancel_notify.clone();
                            let api_key_c = api_key.clone();
                            let res = rt_ref.block_on(async move {
                                tokio::select! {
                                    _ = wait_for_cancel(&c_flag, &c_not) => None,
                                    r = async {
                                        let client = reqwest::Client::builder()
                                            .timeout(Duration::from_secs(45))
                                            .build()
                                            .map_err(|e| e.to_string())?;
                                        if !api_key_c.trim().is_empty() {
                                            let resp = client
                                                .post("https://openrouter.ai/api/v1/chat/completions")
                                                .bearer_auth(&api_key_c)
                                                .json(&json!({
                                                    "model": chosen_model,
                                                    "messages": [{ "role": "user", "content": prompt }],
                                                    "max_tokens": 512,
                                                }))
                                                .send()
                                                .await
                                                .map_err(|e| e.to_string())?;
                                            let status = resp.status();
                                            let v: Value = resp.json().await.map_err(|e| e.to_string())?;
                                            if !status.is_success() {
                                                return Err(format!("OpenRouter HTTP {status}: {v}"));
                                            }
                                            let text = v["choices"][0]["message"]["content"]
                                                .as_str()
                                                .unwrap_or("")
                                                .to_string();
                                            Ok((text, 0))
                                        } else {
                                            // Try local inference fallback
                                            let resp = client
                                                .post("http://127.0.0.1:5055/generate")
                                                .json(&json!({ "prompt": prompt, "max_tokens": 128 }))
                                                .send()
                                                .await
                                                .map_err(|_| "No OpenRouter API key and local server 127.0.0.1:5055 unreachable".to_string())?;
                                            let v: Value = resp.json().await.map_err(|e| e.to_string())?;
                                            let text = v
                                                .get("text")
                                                .or_else(|| v.get("output"))
                                                .and_then(Value::as_str)
                                                .unwrap_or("")
                                                .to_string();
                                            Ok((text, 0))
                                        }
                                    } => Some(r),
                                }
                            });
                            match res {
                                Some(r) => r,
                                None => {
                                    cancelled = true;
                                    Err("Cancelled".into())
                                }
                            }
                        } else {
                            Err("Failed to create tokio runtime".into())
                        }
                    }
                };

                if cancelled || cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }

                let elapsed_ms = t0.elapsed().as_millis();
                match exec_res {
                    Ok((output, out_port)) => {
                        send_ev(ExecEvent::NodeFinished {
                            node_id,
                            output: output.clone(),
                            elapsed_ms,
                        });
                        if node.kind != NodeKind::Log {
                            send_ev(ExecEvent::Log {
                                node_title: node.title.clone(),
                                level: LogLevel::Info,
                                message: format!("Done ({elapsed_ms}ms) -> {}", truncate_str(&output, 120)),
                            });
                        }
                        if let Some(nexts) = outgoing.get(&(node_id, out_port)) {
                            for &next_id in nexts {
                                queue.push_back((next_id, output.clone()));
                            }
                        }
                    }
                    Err(err) => {
                        send_ev(ExecEvent::NodeError {
                            node_id,
                            error: err.clone(),
                        });
                        send_ev(ExecEvent::Log {
                            node_title: node.title.clone(),
                            level: LogLevel::Error,
                            message: err,
                        });
                    }
                }
            }

            send_ev(ExecEvent::RunFinished { cancelled });
        });
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut PanelContext<'_>) {
        if !self.files_loaded {
            self.refresh_saved_files();
        }
        self.poll_events();
        if self.running {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }

        let pal = ctx.pal;

        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.pending_wire = None;
        }

        // Top toolbar
        egui::TopBottomPanel::top("wf_toolbar")
            .frame(
                Frame::NONE
                    .fill(pal.chrome)
                    .stroke(Stroke::new(1.0, pal.border))
                    .inner_margin(Margin::symmetric(10, 6)),
            )
            .show_inside(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("WORKFLOW").strong().size(12.5).color(pal.fg));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.workflow_name)
                            .desired_width(150.0)
                            .hint_text("Workflow name"),
                    );
                    ui.separator();

                    let run_btn = egui::Button::new(
                        RichText::new(if self.running { "Running..." } else { "Run" })
                            .strong()
                            .color(Color32::WHITE),
                    )
                    .fill(pal.success)
                    .corner_radius(CornerRadius::same(6));
                    if ui.add_enabled(!self.running, run_btn).clicked() {
                        self.start_execution(ctx, ui.ctx().clone());
                    }

                    let stop_btn = egui::Button::new(RichText::new("Stop").color(pal.error))
                        .fill(pal.error.gamma_multiply(0.14))
                        .stroke(Stroke::new(1.0, pal.error.gamma_multiply(0.5)))
                        .corner_radius(CornerRadius::same(6));
                    if ui.add_enabled(self.running, stop_btn).clicked() {
                        if let Some(flag) = &self.cancel_flag {
                            flag.store(true, Ordering::Relaxed);
                        }
                        if let Some(notify) = &self.cancel_notify {
                            notify.notify_waiters();
                        }
                    }

                    ui.separator();

                    if ui.button("Save").clicked() {
                        self.save_workflow();
                    }

                    ui.menu_button("Load", |ui| {
                        if ui.button("Refresh List").clicked() {
                            self.refresh_saved_files();
                        }
                        ui.separator();
                        if self.saved_files.is_empty() {
                            ui.label(RichText::new("No saved workflows in ~/.jac/workflows/").small().color(pal.dim));
                        } else {
                            let list = self.saved_files.clone();
                            for stem in list {
                                if ui.button(&stem).clicked() {
                                    self.load_workflow(&stem);
                                    ui.close_menu();
                                }
                            }
                        }
                    });

                    if ui.button("Clear").clicked() {
                        self.nodes.clear();
                        self.wires.clear();
                        self.selected_node = None;
                        self.selected_wire = None;
                        self.pending_wire = None;
                        self.node_states.clear();
                        self.node_outputs.clear();
                        self.node_timings.clear();
                        self.status_msg = "Canvas cleared.".into();
                    }

                    if ui.button("Demo").clicked() {
                        self.load_starter_graph();
                        self.status_msg = "Loaded starter graph.".into();
                    }

                    if ui.button("Reset View").clicked() {
                        self.pan = Vec2::new(40.0, 40.0);
                        self.zoom = 1.0;
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{}%", (self.zoom * 100.0).round() as i32))
                                .small()
                                .monospace()
                                .color(pal.dim),
                        );
                        ui.label(
                            RichText::new(&self.status_msg)
                                .small()
                                .color(pal.dim),
                        );
                    });
                });
            });

        // Bottom collapsible execution log drawer
        egui::TopBottomPanel::bottom("wf_log_drawer")
            .resizable(self.log_drawer_open)
            .default_height(140.0)
            .min_height(28.0)
            .frame(
                Frame::NONE
                    .fill(pal.chrome)
                    .stroke(Stroke::new(1.0, pal.border))
                    .inner_margin(Margin::symmetric(10, 5)),
            )
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    let arrow = if self.log_drawer_open { "v" } else { ">" };
                    if ui
                        .small_button(format!("{arrow} Execution Log ({})", self.logs.len()))
                        .clicked()
                    {
                        self.log_drawer_open = !self.log_drawer_open;
                    }
                    if self.running {
                        ui.spinner();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Clear Log").clicked() {
                            self.logs.clear();
                        }
                    });
                });

                if self.log_drawer_open {
                    ui.separator();
                    ScrollArea::vertical()
                        .id_salt("wf_exec_log_scroll")
                        .stick_to_bottom(true)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if self.logs.is_empty() {
                                ui.label(
                                    RichText::new("Press Run to execute the graph.")
                                        .small()
                                        .color(pal.dim),
                                );
                            }
                            for entry in &self.logs {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(&entry.time)
                                            .monospace()
                                            .small()
                                            .color(pal.dim),
                                    );
                                    let lc = match entry.level {
                                        LogLevel::Info => pal.accent,
                                        LogLevel::Success => pal.success,
                                        LogLevel::Error => pal.error,
                                    };
                                    ui.label(
                                        RichText::new(format!("[{}]", entry.node_title))
                                            .monospace()
                                            .small()
                                            .strong()
                                            .color(lc),
                                    );
                                    ui.label(
                                        RichText::new(&entry.message)
                                            .monospace()
                                            .small()
                                            .color(pal.fg),
                                    );
                                });
                            }
                        });
                }
            });

        // Left node palette
        egui::SidePanel::left("wf_palette")
            .resizable(false)
            .exact_width(166.0)
            .frame(
                Frame::NONE
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0, pal.border))
                    .inner_margin(Margin::symmetric(8, 10)),
            )
            .show_inside(ui, |ui| {
                ui.label(RichText::new("NODE PALETTE").small().strong().color(pal.dim));
                ui.add_space(6.0);
                for &kind in NodeKind::ALL {
                    let c = kind.color(pal);
                    let btn = egui::Button::new(
                        RichText::new(format!("+ {}", kind.label())).color(pal.fg),
                    )
                    .min_size(Vec2::new(ui.available_width(), 30.0))
                    .fill(c.gamma_multiply(0.14))
                    .stroke(Stroke::new(1.0, c.gamma_multiply(0.45)))
                    .corner_radius(CornerRadius::same(7));
                    if ui.add(btn).clicked() {
                        self.spawn_node(kind);
                    }
                    ui.add_space(5.0);
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Controls:\n- Click ports to wire\n- Drag node to move\n- Drag bg to pan\n- Scroll to zoom\n- Del to delete")
                        .small()
                        .color(pal.dim),
                );
            });

        // Right property inspector
        egui::SidePanel::right("wf_inspector")
            .resizable(true)
            .default_width(265.0)
            .min_width(210.0)
            .frame(
                Frame::NONE
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0, pal.border))
                    .inner_margin(Margin::symmetric(10, 10)),
            )
            .show_inside(ui, |ui| {
                self.ui_inspector(ui, pal);
            });

        // Center node graph canvas
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(pal.bg))
            .show_inside(ui, |ui| {
                self.ui_canvas(ui, pal);
            });
    }

    fn spawn_node(&mut self, kind: NodeKind) {
        let id = self.next_node_id;
        self.next_node_id += 1;
        let offset = (self.spawn_counter % 6) as f32 * 28.0;
        self.spawn_counter += 1;
        let world_pos = Pos2::new(
            (-self.pan.x + 140.0 + offset) / self.zoom,
            (-self.pan.y + 100.0 + offset) / self.zoom,
        );
        self.nodes.push(WorkflowNode::new(id, kind, world_pos));
        self.selected_node = Some(id);
        self.selected_wire = None;
    }

    fn delete_node(&mut self, nid: u64) {
        self.nodes.retain(|n| n.id != nid);
        self.wires.retain(|w| w.from_node != nid && w.to_node != nid);
        if self.selected_node == Some(nid) {
            self.selected_node = None;
        }
        self.node_states.remove(&nid);
        self.node_outputs.remove(&nid);
        self.node_timings.remove(&nid);
    }

    fn add_wire(&mut self, from_node: u64, from_port: usize, to_node: u64) {
        if from_node == to_node {
            return;
        }
        let dup = self
            .wires
            .iter()
            .any(|w| w.from_node == from_node && w.from_port == from_port && w.to_node == to_node);
        if dup {
            return;
        }
        let id = self.next_wire_id;
        self.next_wire_id += 1;
        self.wires.push(WorkflowWire {
            id,
            from_node,
            from_port,
            to_node,
        });
        self.status_msg = format!("Connected node #{from_node} -> node #{to_node}");
    }

    fn ui_inspector(&mut self, ui: &mut egui::Ui, pal: &JacPalette) {
        ui.label(RichText::new("INSPECTOR").small().strong().color(pal.dim));
        ui.add_space(6.0);

        if let Some(wid) = self.selected_wire {
            if let Some(w) = self.wires.iter().find(|w| w.id == wid).cloned() {
                ui.label(RichText::new(format!("Wire #{}", w.id)).strong().color(pal.accent));
                ui.label(
                    RichText::new(format!(
                        "From Node #{} (port {}) -> Node #{}",
                        w.from_node, w.from_port, w.to_node
                    ))
                    .small()
                    .color(pal.dim),
                );
                ui.add_space(8.0);
                if ui.button("Delete Wire").clicked() {
                    self.wires.retain(|x| x.id != wid);
                    self.selected_wire = None;
                }
                return;
            }
        }

        let Some(sel_id) = self.selected_node else {
            ui.label(
                RichText::new("Select a node or wire on the canvas to edit its properties.")
                    .small()
                    .color(pal.dim),
            );
            ui.add_space(10.0);
            ui.label(
                RichText::new(format!("Nodes: {}   Wires: {}", self.nodes.len(), self.wires.len()))
                    .small()
                    .monospace()
                    .color(pal.dim),
            );
            return;
        };

        let mut delete_me = false;
        let mut remove_wire_id: Option<u64> = None;

        ScrollArea::vertical()
            .id_salt("wf_inspector_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(node) = self.nodes.iter_mut().find(|n| n.id == sel_id) {
                    let kc = node.kind.color(pal);
                    ui.horizontal(|ui| {
                        Frame::NONE
                            .fill(kc.gamma_multiply(0.2))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::symmetric(6, 2))
                            .show(ui, |ui| {
                                ui.label(RichText::new(node.kind.tag()).monospace().small().strong().color(kc));
                            });
                        ui.label(RichText::new(format!("Node #{}", node.id)).small().color(pal.dim));
                    });

                    ui.add_space(6.0);
                    ui.label(RichText::new("Title").small().color(pal.dim));
                    ui.add(egui::TextEdit::singleline(&mut node.title).desired_width(f32::INFINITY));

                    ui.add_space(8.0);
                    match node.kind {
                        NodeKind::Trigger => {
                            ui.label(RichText::new("Initial Payload").small().color(pal.dim));
                            ui.add(
                                egui::TextEdit::multiline(&mut node.payload)
                                    .desired_rows(4)
                                    .desired_width(f32::INFINITY),
                            );
                        }
                        NodeKind::HttpRequest => {
                            ui.label(RichText::new("Method").small().color(pal.dim));
                            egui::ComboBox::from_id_salt("wf_http_method")
                                .selected_text(&node.http_method)
                                .show_ui(ui, |ui| {
                                    for m in ["GET", "POST", "PUT", "DELETE"] {
                                        ui.selectable_value(&mut node.http_method, m.to_string(), m);
                                    }
                                });
                            ui.add_space(4.0);
                            ui.label(RichText::new("URL (supports {{input}})").small().color(pal.dim));
                            ui.add(egui::TextEdit::singleline(&mut node.http_url).desired_width(f32::INFINITY));
                            ui.add_space(4.0);
                            ui.label(RichText::new("Body").small().color(pal.dim));
                            ui.add(
                                egui::TextEdit::multiline(&mut node.http_body)
                                    .desired_rows(3)
                                    .desired_width(f32::INFINITY),
                            );
                        }
                        NodeKind::AiQuery => {
                            ui.label(RichText::new("Model Override (optional)").small().color(pal.dim));
                            ui.add(
                                egui::TextEdit::singleline(&mut node.ai_model)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("Uses active config model"),
                            );
                            ui.add_space(4.0);
                            ui.label(RichText::new("Prompt ({{input}} substituted)").small().color(pal.dim));
                            ui.add(
                                egui::TextEdit::multiline(&mut node.ai_prompt)
                                    .desired_rows(5)
                                    .desired_width(f32::INFINITY),
                            );
                        }
                        NodeKind::Transform => {
                            ui.label(RichText::new("Mode").small().color(pal.dim));
                            egui::ComboBox::from_id_salt("wf_transform_mode")
                                .selected_text(&node.transform_mode)
                                .show_ui(ui, |ui| {
                                    for m in ["template", "uppercase", "lowercase", "trim", "replace", "json_field"] {
                                        ui.selectable_value(&mut node.transform_mode, m.to_string(), m);
                                    }
                                });
                            ui.add_space(4.0);
                            match node.transform_mode.as_str() {
                                "template" => {
                                    ui.label(RichText::new("Template ({{input}})").small().color(pal.dim));
                                    ui.add(
                                        egui::TextEdit::multiline(&mut node.transform_arg)
                                            .desired_rows(3)
                                            .desired_width(f32::INFINITY),
                                    );
                                }
                                "replace" => {
                                    ui.label(RichText::new("Find").small().color(pal.dim));
                                    ui.add(egui::TextEdit::singleline(&mut node.transform_arg).desired_width(f32::INFINITY));
                                    ui.label(RichText::new("Replace With").small().color(pal.dim));
                                    ui.add(egui::TextEdit::singleline(&mut node.transform_arg2).desired_width(f32::INFINITY));
                                }
                                "json_field" => {
                                    ui.label(RichText::new("Dot Path (e.g. data.url)").small().color(pal.dim));
                                    ui.add(egui::TextEdit::singleline(&mut node.transform_arg).desired_width(f32::INFINITY));
                                }
                                _ => {}
                            }
                        }
                        NodeKind::IfBranch => {
                            ui.label(RichText::new("Condition").small().color(pal.dim));
                            egui::ComboBox::from_id_salt("wf_if_op")
                                .selected_text(&node.if_op)
                                .show_ui(ui, |ui| {
                                    for op in ["contains", "equals", "starts_with", "not_empty", "greater_than"] {
                                        ui.selectable_value(&mut node.if_op, op.to_string(), op);
                                    }
                                });
                            if node.if_op != "not_empty" {
                                ui.add_space(4.0);
                                ui.label(RichText::new("Compare Value").small().color(pal.dim));
                                ui.add(egui::TextEdit::singleline(&mut node.if_value).desired_width(f32::INFINITY));
                            }
                        }
                        NodeKind::Delay => {
                            ui.label(RichText::new("Delay (ms)").small().color(pal.dim));
                            ui.add(egui::DragValue::new(&mut node.delay_ms).range(0..=60000).speed(25));
                        }
                        NodeKind::Log => {
                            ui.label(RichText::new("Log Prefix").small().color(pal.dim));
                            ui.add(egui::TextEdit::singleline(&mut node.log_prefix).desired_width(f32::INFINITY));
                        }
                    }

                    ui.add_space(10.0);
                    ui.separator();

                    // Connected wires
                    let connected: Vec<WorkflowWire> = self
                        .wires
                        .iter()
                        .filter(|w| w.from_node == sel_id || w.to_node == sel_id)
                        .cloned()
                        .collect();
                    ui.label(
                        RichText::new(format!("Connections ({})", connected.len()))
                            .small()
                            .strong()
                            .color(pal.dim),
                    );
                    for w in connected {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("#{}:p{} -> #{}", w.from_node, w.from_port, w.to_node))
                                    .small()
                                    .monospace()
                                    .color(pal.fg),
                            );
                            if ui.small_button("X").clicked() {
                                remove_wire_id = Some(w.id);
                            }
                        });
                    }

                    if let Some(out) = self.node_outputs.get(&sel_id) {
                        ui.add_space(8.0);
                        ui.separator();
                        ui.label(RichText::new("Last Output").small().strong().color(pal.accent));
                        Frame::NONE
                            .fill(pal.tool_bg)
                            .stroke(Stroke::new(1.0, pal.border))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(6, 5))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(truncate_str(out, 320))
                                        .monospace()
                                        .small()
                                        .color(pal.fg),
                                );
                            });
                    }

                    ui.add_space(12.0);
                    let del_btn = egui::Button::new(RichText::new("Delete Node").color(pal.error))
                        .fill(pal.error.gamma_multiply(0.14))
                        .stroke(Stroke::new(1.0, pal.error.gamma_multiply(0.5)))
                        .min_size(Vec2::new(ui.available_width(), 28.0));
                    if ui.add(del_btn).clicked() {
                        delete_me = true;
                    }
                }
            });

        if let Some(wid) = remove_wire_id {
            self.wires.retain(|w| w.id != wid);
        }
        if delete_me {
            self.delete_node(sel_id);
        }
    }

    fn ui_canvas(&mut self, ui: &mut egui::Ui, pal: &JacPalette) {
        let canvas_rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(canvas_rect, Sense::click_and_drag());
        let painter = ui.painter_at(canvas_rect);

        // Keyboard delete shortcut guarded strictly to when the workflow canvas is hovered or focused
        if (response.hovered() || response.has_focus())
            && !ui.ctx().wants_keyboard_input()
            && ui.input(|i| i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace))
        {
            if let Some(wid) = self.selected_wire.take() {
                self.wires.retain(|w| w.id != wid);
            } else if let Some(nid) = self.selected_node.take() {
                self.delete_node(nid);
            }
        }

        // Zoom toward mouse cursor
        if response.hovered() {
            let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll_y.abs() > 0.1 {
                let factor = (1.0 + scroll_y * 0.0015).clamp(0.85, 1.15);
                let old_zoom = self.zoom;
                let new_zoom = (old_zoom * factor).clamp(0.4, 2.2);
                if let Some(pointer) = ui.input(|i| i.pointer.hover_pos()) {
                    let local = pointer - canvas_rect.min;
                    let world = (local - self.pan) / old_zoom;
                    self.pan = local - world * new_zoom;
                }
                self.zoom = new_zoom;
            }
        }

        let world_to_screen = |origin: Pos2, pan: Vec2, zoom: f32, p: Pos2| -> Pos2 {
            origin + pan + p.to_vec2() * zoom
        };

        // Paint subtle adaptive dot grid
        let base_step = if self.zoom < 0.7 { 48.0 } else { 24.0 };
        let grid_step = base_step * self.zoom;
        if grid_step >= 10.0 {
            let dot_color = pal.border.gamma_multiply(0.75);
            let off_x = self.pan.x.rem_euclid(grid_step);
            let off_y = self.pan.y.rem_euclid(grid_step);
            let mut x = canvas_rect.left() + off_x;
            while x < canvas_rect.right() {
                let mut y = canvas_rect.top() + off_y;
                while y < canvas_rect.bottom() {
                    painter.circle_filled(Pos2::new(x, y), (1.25 * self.zoom).clamp(0.9, 2.2), dot_color);
                    y += grid_step;
                }
                x += grid_step;
            }
        }

        let node_w = 186.0;
        let node_h = 84.0;
        let port_r = (6.5 * self.zoom).clamp(4.5, 10.0);

        // Precompute node screen rects & port centers
        let mut node_rects: HashMap<u64, Rect> = HashMap::new();
        let mut in_ports: HashMap<u64, Pos2> = HashMap::new();
        let mut out_ports: HashMap<(u64, usize), Pos2> = HashMap::new();

        for n in &self.nodes {
            let min = world_to_screen(canvas_rect.min, self.pan, self.zoom, Pos2::new(n.pos[0], n.pos[1]));
            let r = Rect::from_min_size(min, Vec2::new(node_w * self.zoom, node_h * self.zoom));
            node_rects.insert(n.id, r);

            if n.kind.has_input() {
                in_ports.insert(n.id, Pos2::new(r.left(), r.center().y));
            }
            let outs = n.kind.output_ports();
            for (idx, _) in outs.iter().enumerate() {
                let frac = (idx as f32 + 1.0) / (outs.len() as f32 + 1.0);
                out_ports.insert((n.id, idx), Pos2::new(r.right(), r.top() + r.height() * frac));
            }
        }

        // Pointer interaction checks
        let pointer_pos = ui.input(|i| i.pointer.interact_pos());
        let hover_pos = ui.input(|i| i.pointer.hover_pos());
        let primary_pressed = ui.input(|i| i.pointer.primary_pressed());
        let primary_released = ui.input(|i| i.pointer.primary_released());
        let secondary_clicked = response.secondary_clicked();

        if secondary_clicked {
            self.pending_wire = None;
        }

        if primary_pressed && response.hovered() {
            response.request_focus();
        }

        // Handle port clicks first
        let mut consumed_click = false;
        if primary_pressed && response.hovered() {
            if let Some(mp) = pointer_pos {
                // Check output ports
                for (&(nid, port), &pt) in &out_ports {
                    if mp.distance(pt) <= port_r + 6.0 {
                        consumed_click = true;
                        match self.pending_wire.take() {
                            Some(PendingWire::FromInput { node_id: target }) => {
                                self.add_wire(nid, port, target);
                            }
                            _ => {
                                self.pending_wire = Some(PendingWire::FromOutput { node_id: nid, port });
                            }
                        }
                        break;
                    }
                }
                // Check input ports
                if !consumed_click {
                    for (&nid, &pt) in &in_ports {
                        if mp.distance(pt) <= port_r + 6.0 {
                            consumed_click = true;
                            match self.pending_wire.take() {
                                Some(PendingWire::FromOutput { node_id: src, port }) => {
                                    self.add_wire(src, port, nid);
                                }
                                _ => {
                                    self.pending_wire = Some(PendingWire::FromInput { node_id: nid });
                                }
                            }
                            break;
                        }
                    }
                }
            }
        }

        // Handle node click/drag start
        if !consumed_click && primary_pressed && response.hovered() {
            if let Some(mp) = pointer_pos {
                let mut hit_node = None;
                for n in self.nodes.iter().rev() {
                    if let Some(&r) = node_rects.get(&n.id) {
                        if r.contains(mp) {
                            hit_node = Some(n.id);
                            break;
                        }
                    }
                }
                if let Some(nid) = hit_node {
                    self.selected_node = Some(nid);
                    self.selected_wire = None;
                    self.dragging_node = Some(nid);
                    self.pending_wire = None;
                    consumed_click = true;
                }
            }
        }

        // Handle wire click selection/deletion if no node/port clicked
        if !consumed_click && primary_pressed && response.hovered() {
            if let Some(mp) = pointer_pos {
                let mut hit_wire = None;
                for w in &self.wires {
                    if let (Some(&p0), Some(&p3)) = (out_ports.get(&(w.from_node, w.from_port)), in_ports.get(&w.to_node)) {
                        if distance_to_bezier(mp, p0, p3) < 9.0 {
                            hit_wire = Some(w.id);
                            break;
                        }
                    }
                }
                if let Some(wid) = hit_wire {
                    self.selected_wire = Some(wid);
                    self.selected_node = None;
                    self.pending_wire = None;
                    self.panning_canvas = false;
                } else {
                    self.selected_node = None;
                    self.selected_wire = None;
                    self.pending_wire = None;
                    self.panning_canvas = true;
                }
            }
        }

        if primary_released {
            self.dragging_node = None;
            self.panning_canvas = false;
        }

        // Dragging node or panning canvas
        if let Some(drag_id) = self.dragging_node {
            if response.dragged_by(egui::PointerButton::Primary) {
                let delta = response.drag_delta() / self.zoom;
                if let Some(n) = self.nodes.iter_mut().find(|n| n.id == drag_id) {
                    n.pos[0] += delta.x;
                    n.pos[1] += delta.y;
                }
            }
        } else if response.dragged_by(egui::PointerButton::Middle)
            || (self.panning_canvas && response.dragged_by(egui::PointerButton::Primary))
        {
            self.pan += response.drag_delta();
        }

        // Paint existing wires
        let mut active_wires_running: HashSet<u64> = HashSet::new();
        for (&nid, &st) in &self.node_states {
            if st == NodeRunState::Running || st == NodeRunState::Done {
                active_wires_running.insert(nid);
            }
        }

        for w in &self.wires {
            if let (Some(&p0), Some(&p3)) = (out_ports.get(&(w.from_node, w.from_port)), in_ports.get(&w.to_node)) {
                let is_sel = self.selected_wire == Some(w.id);
                let is_lit = active_wires_running.contains(&w.from_node);
                let stroke_color = if is_sel {
                    pal.error
                } else if is_lit {
                    pal.accent
                } else {
                    pal.border_strong.lerp_to_gamma(pal.accent, 0.35)
                };
                let width = if is_sel { 3.0 } else { 2.1 } * self.zoom.sqrt();
                paint_wire(&painter, p0, p3, Stroke::new(width, stroke_color));
            }
        }

        // Paint pending wire preview
        if let (Some(pw), Some(cursor)) = (self.pending_wire, hover_pos) {
            match pw {
                PendingWire::FromOutput { node_id, port } => {
                    if let Some(&p0) = out_ports.get(&(node_id, port)) {
                        paint_wire(&painter, p0, cursor, Stroke::new(2.2, pal.violet));
                    }
                }
                PendingWire::FromInput { node_id } => {
                    if let Some(&p3) = in_ports.get(&node_id) {
                        paint_wire(&painter, cursor, p3, Stroke::new(2.2, pal.violet));
                    }
                }
            }
        }

        // Paint nodes
        let t = ui.ctx().input(|i| i.time) as f32;
        for n in &self.nodes {
            let Some(&r) = node_rects.get(&n.id) else {
                continue;
            };
            let is_sel = self.selected_node == Some(n.id);
            let run_state = self.node_states.get(&n.id).copied().unwrap_or(NodeRunState::Idle);
            let kc = n.kind.color(pal);

            let (border_c, border_w) = match run_state {
                NodeRunState::Running => {
                    let pulse = 0.65 + 0.35 * (t * 6.0).sin();
                    painter.rect_filled(
                        r.expand(4.0 * self.zoom),
                        CornerRadius::same((11.0 * self.zoom) as u8),
                        pal.amber.gamma_multiply(0.16 * pulse),
                    );
                    (pal.amber, 2.2)
                }
                NodeRunState::Done => (pal.success, 2.0),
                NodeRunState::Error => (pal.error, 2.2),
                NodeRunState::Idle => {
                    if is_sel {
                        (pal.accent, 2.0)
                    } else {
                        (pal.border_strong, 1.0)
                    }
                }
            };

            let cr = CornerRadius::same((8.0 * self.zoom).clamp(4.0, 14.0) as u8);
            painter.rect_filled(r, cr, pal.surface);

            // Header bar
            let hdr_h = 26.0 * self.zoom;
            let hdr_rect = Rect::from_min_size(r.min, Vec2::new(r.width(), hdr_h));
            painter.rect_filled(hdr_rect, cr, kc.gamma_multiply(0.22));
            painter.line_segment(
                [Pos2::new(r.left(), r.top() + hdr_h), Pos2::new(r.right(), r.top() + hdr_h)],
                Stroke::new(1.0, pal.border),
            );
            painter.rect_stroke(r, cr, Stroke::new(border_w, border_c), StrokeKind::Inside);

            // Header text
            painter.text(
                Pos2::new(r.left() + 9.0 * self.zoom, r.top() + hdr_h * 0.5),
                Align2::LEFT_CENTER,
                truncate_str(&n.title, 20),
                FontId::proportional((12.5 * self.zoom).clamp(8.0, 18.0)),
                pal.fg,
            );

            // Status / Kind pill on header right
            let status_txt = match run_state {
                NodeRunState::Running => "RUN",
                NodeRunState::Done => "OK",
                NodeRunState::Error => "ERR",
                NodeRunState::Idle => n.kind.tag(),
            };
            let status_c = match run_state {
                NodeRunState::Running => pal.amber,
                NodeRunState::Done => pal.success,
                NodeRunState::Error => pal.error,
                NodeRunState::Idle => kc,
            };
            painter.text(
                Pos2::new(r.right() - 8.0 * self.zoom, r.top() + hdr_h * 0.5),
                Align2::RIGHT_CENTER,
                status_txt,
                FontId::monospace((10.0 * self.zoom).clamp(7.0, 14.0)),
                status_c,
            );

            // Subtitle / preview inside node body
            let summary = node_summary(n);
            painter.text(
                Pos2::new(r.left() + 10.0 * self.zoom, r.top() + hdr_h + 18.0 * self.zoom),
                Align2::LEFT_CENTER,
                truncate_str(&summary, 24),
                FontId::monospace((10.5 * self.zoom).clamp(7.0, 15.0)),
                pal.dim,
            );

            if let Some(&ms) = self.node_timings.get(&n.id) {
                painter.text(
                    Pos2::new(r.left() + 10.0 * self.zoom, r.bottom() - 12.0 * self.zoom),
                    Align2::LEFT_CENTER,
                    format!("{ms} ms"),
                    FontId::monospace((9.5 * self.zoom).clamp(6.5, 13.0)),
                    pal.success,
                );
            }

            // Input port
            if let Some(&pt) = in_ports.get(&n.id) {
                let hovered = hover_pos.map(|m| m.distance(pt) <= port_r + 6.0).unwrap_or(false);
                painter.circle_filled(pt, port_r, if hovered { pal.accent } else { pal.bg });
                painter.circle_stroke(pt, port_r, Stroke::new(1.8, pal.accent));
            }

            // Output ports
            for (idx, label) in n.kind.output_ports().iter().enumerate() {
                if let Some(&pt) = out_ports.get(&(n.id, idx)) {
                    let hovered = hover_pos.map(|m| m.distance(pt) <= port_r + 6.0).unwrap_or(false);
                    let pc = if n.kind == NodeKind::IfBranch {
                        if idx == 0 { pal.success } else { pal.error }
                    } else {
                        kc
                    };
                    painter.circle_filled(pt, port_r, if hovered { pc } else { pal.bg });
                    painter.circle_stroke(pt, port_r, Stroke::new(1.8, pc));
                    if n.kind == NodeKind::IfBranch {
                        painter.text(
                            Pos2::new(pt.x - 10.0 * self.zoom, pt.y),
                            Align2::RIGHT_CENTER,
                            *label,
                            FontId::proportional((9.5 * self.zoom).clamp(6.5, 13.0)),
                            pc,
                        );
                    }
                }
            }
        }
    }
}

fn node_summary(n: &WorkflowNode) -> String {
    match n.kind {
        NodeKind::Trigger => n.payload.clone(),
        NodeKind::HttpRequest => format!("{} {}", n.http_method, n.http_url),
        NodeKind::AiQuery => n.ai_prompt.lines().next().unwrap_or("").to_string(),
        NodeKind::Transform => format!("{}: {}", n.transform_mode, n.transform_arg),
        NodeKind::IfBranch => format!("{} '{}'", n.if_op, n.if_value),
        NodeKind::Delay => format!("Wait {} ms", n.delay_ms),
        NodeKind::Log => format!("Log [{}]", n.log_prefix),
    }
}

fn paint_wire(painter: &egui::Painter, p0: Pos2, p3: Pos2, stroke: Stroke) {
    let dx = ((p3.x - p0.x).abs() * 0.5).max(48.0);
    let p1 = Pos2::new(p0.x + dx, p0.y);
    let p2 = Pos2::new(p3.x - dx, p3.y);
    let shape = CubicBezierShape::from_points_stroke([p0, p1, p2, p3], false, Color32::TRANSPARENT, stroke);
    painter.add(shape);
}

fn distance_to_bezier(pt: Pos2, p0: Pos2, p3: Pos2) -> f32 {
    let dx = ((p3.x - p0.x).abs() * 0.5).max(48.0);
    let p1 = Pos2::new(p0.x + dx, p0.y);
    let p2 = Pos2::new(p3.x - dx, p3.y);
    let mut best = f32::MAX;
    for i in 0..=20 {
        let t = i as f32 / 20.0;
        let u = 1.0 - t;
        let x = u * u * u * p0.x + 3.0 * u * u * t * p1.x + 3.0 * u * t * t * p2.x + t * t * t * p3.x;
        let y = u * u * u * p0.y + 3.0 * u * u * t * p1.y + 3.0 * u * t * t * p2.y + t * t * t * p3.y;
        best = best.min(pt.distance(Pos2::new(x, y)));
    }
    best
}

async fn wait_for_cancel(cancel: &AtomicBool, notify: &tokio::sync::Notify) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    loop {
        let notified = notify.notified();
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        notified.await;
        if cancel.load(Ordering::Relaxed) {
            return;
        }
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let clean = s.replace('\n', " ");
    if clean.chars().count() <= max_chars {
        clean
    } else {
        let mut out: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
