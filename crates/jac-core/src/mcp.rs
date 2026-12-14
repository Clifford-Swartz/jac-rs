use crate::config::McpServerConfig;
use crate::types::{McpServerStatus, ToolDecl};
use anyhow::{anyhow, Result};
use parking_lot::Mutex as SyncMutex;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, Command};
use tokio::sync::{Mutex, RwLock};

const STDERR_RING_CAP: usize = 4096;

enum RpcError {
    /// Transport died (EOF, broken pipe, timeout) — server should be evicted.
    Dead(anyhow::Error),
    /// Protocol/application error — server is still alive.
    Protocol(anyhow::Error),
}

struct LiveMcpServer {
    name: String,
    command_str: String,
    child: Child,
    _job: Option<crate::job::ProcessJob>,
    stdin: ChildStdin,
    stdout: BufReader<tokio::process::ChildStdout>,
    stderr_ring: Arc<SyncMutex<VecDeque<u8>>>,
    next_id: u64,
    tools: Vec<ToolDecl>,
}

struct ServerEntry {
    tools: Vec<ToolDecl>,
    conn: Arc<Mutex<LiveMcpServer>>,
}

#[cfg(windows)]
fn resolve_mcp_command(raw: &str) -> String {
    let p = std::path::Path::new(raw);
    if p.extension().is_some() || p.is_absolute() {
        return raw.to_string();
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for ext in ["cmd", "exe", "bat"] {
                let cand = dir.join(format!("{raw}.{ext}"));
                if cand.is_file() {
                    return cand.to_string_lossy().into_owned();
                }
            }
        }
    }
    match raw.to_ascii_lowercase().as_str() {
        "npx" => "npx.cmd".into(),
        "npm" => "npm.cmd".into(),
        "pnpm" => "pnpm.cmd".into(),
        "yarn" => "yarn.cmd".into(),
        _ => raw.to_string(),
    }
}

#[cfg(not(windows))]
fn resolve_mcp_command(raw: &str) -> String {
    raw.to_string()
}

fn spawn_stderr_ring(mut stderr: ChildStderr) -> Arc<SyncMutex<VecDeque<u8>>> {
    let ring = Arc::new(SyncMutex::new(VecDeque::with_capacity(STDERR_RING_CAP)));
    let ring_c = ring.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 1024];
        loop {
            match stderr.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut g = ring_c.lock();
                    for &b in &buf[..n] {
                        if g.len() >= STDERR_RING_CAP {
                            g.pop_front();
                        }
                        g.push_back(b);
                    }
                }
            }
        }
    });
    ring
}

impl LiveMcpServer {
    fn stderr_tail(&self) -> String {
        let bytes: Vec<u8> = self.stderr_ring.lock().iter().copied().collect();
        let s = String::from_utf8_lossy(&bytes);
        let trimmed = s.trim();
        if trimmed.is_empty() {
            String::new()
        } else if trimmed.len() > 800 {
            let mut start = trimmed.len() - 800;
            while !trimmed.is_char_boundary(start) && start < trimmed.len() {
                start += 1;
            }
            format!(" | stderr: {}", &trimmed[start..])
        } else {
            format!(" | stderr: {trimmed}")
        }
    }

    async fn shutdown(&mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }

    async fn start(name: String, cfg: &McpServerConfig) -> Result<Self> {
        let resolved = resolve_mcp_command(&cfg.command);
        let mut cmd = Command::new(&resolved);
        cmd.args(&cfg.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(env) = &cfg.env {
            cmd.envs(env);
        }
        #[cfg(windows)]
        {
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd.spawn()?;
        let job = crate::job::ProcessJob::new();
        if let Some(pid) = child.id() {
            if let Some(ref j) = job {
                j.assign_pid(pid);
            }
            crate::job::assign_to_global_job(pid);
        }
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("No stdin"))?;
        let stdout = BufReader::new(child.stdout.take().ok_or_else(|| anyhow!("No stdout"))?);
        let stderr_ring = match child.stderr.take() {
            Some(se) => spawn_stderr_ring(se),
            None => Arc::new(SyncMutex::new(VecDeque::new())),
        };
        let mut srv = Self {
            name: name.clone(),
            command_str: format!("{} {}", cfg.command, cfg.args.join(" ")),
            child,
            _job: job,
            stdin,
            stdout,
            stderr_ring,
            next_id: 1,
            tools: Vec::new(),
        };
        if let Err(e) = srv
            .rpc(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": { "name": "jac-rs", "version": "0.4.0" }
                }),
            )
            .await
        {
            srv.shutdown().await;
            return Err(match e {
                RpcError::Dead(err) | RpcError::Protocol(err) => err,
            });
        }
        if let Err(e) = srv.notify("notifications/initialized", json!({})).await {
            let tail = srv.stderr_tail();
            srv.shutdown().await;
            return Err(anyhow!("MCP {} initialized notify failed: {e}{tail}", srv.name));
        }
        let res = match srv.rpc("tools/list", json!({})).await {
            Ok(v) => v,
            Err(e) => {
                srv.shutdown().await;
                return Err(match e {
                    RpcError::Dead(err) | RpcError::Protocol(err) => err,
                });
            }
        };
        if let Some(arr) = res.get("tools").and_then(|x| x.as_array()) {
            for t in arr {
                if let Some(tname) = t.get("name").and_then(|x| x.as_str()) {
                    srv.tools.push(ToolDecl {
                        name: format!("mcp__{name}__{tname}"),
                        description: t
                            .get("description")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                        parameters: t
                            .get("inputSchema")
                            .cloned()
                            .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                    });
                }
            }
        }
        Ok(srv)
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        self.stdin
            .write_all(format!("{}\n", serde_json::to_string(&msg)?).as_bytes())
            .await?;
        self.stdin.flush().await?;
        Ok(())
    }

    async fn rpc(&mut self, method: &str, params: Value) -> std::result::Result<Value, RpcError> {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let payload = serde_json::to_string(&msg)
            .map_err(|e| RpcError::Protocol(anyhow!("JSON encode failed: {e}")))?;
        let timeout_secs = if method == "tools/call" { 90 } else { 30 };
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);

        let write_res = tokio::time::timeout_at(deadline, async {
            self.stdin.write_all(format!("{payload}\n").as_bytes()).await?;
            self.stdin.flush().await
        })
        .await;
        match write_res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                return Err(RpcError::Dead(anyhow!(
                    "MCP server {} write failed: {e}{}",
                    self.name,
                    self.stderr_tail()
                )));
            }
            Err(_) => {
                return Err(RpcError::Dead(anyhow!(
                    "MCP server {} timed out writing {method}{}",
                    self.name,
                    self.stderr_tail()
                )));
            }
        }

        let mut line = String::new();
        loop {
            line.clear();
            let read_res = tokio::time::timeout_at(deadline, self.stdout.read_line(&mut line)).await;
            let n = match read_res {
                Ok(Ok(n)) => n,
                Ok(Err(e)) => {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    return Err(RpcError::Dead(anyhow!(
                        "MCP server {} stdout read error: {e}{}",
                        self.name,
                        self.stderr_tail()
                    )));
                }
                Err(_) => {
                    return Err(RpcError::Dead(anyhow!(
                        "MCP server {} timed out waiting for {method} ({timeout_secs}s){}",
                        self.name,
                        self.stderr_tail()
                    )));
                }
            };
            if n == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                return Err(RpcError::Dead(anyhow!(
                    "MCP server {} closed stdout{}",
                    self.name,
                    self.stderr_tail()
                )));
            }
            if let Ok(val) = serde_json::from_str::<Value>(line.trim()) {
                if val.get("id").and_then(|x| x.as_u64()) == Some(id) {
                    if let Some(err) = val.get("error") {
                        return Err(RpcError::Protocol(anyhow!("MCP error: {err}")));
                    }
                    return Ok(val.get("result").cloned().unwrap_or(Value::Null));
                }
            }
        }
    }

    async fn call_tool(&mut self, raw_tool: &str, args: Value) -> std::result::Result<String, RpcError> {
        let res = self
            .rpc("tools/call", json!({ "name": raw_tool, "arguments": args }))
            .await?;
        let is_error = res.get("isError").and_then(|x| x.as_bool()).unwrap_or(false);
        let text = if let Some(arr) = res.get("content").and_then(|x| x.as_array()) {
            let texts: Vec<&str> = arr
                .iter()
                .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                .collect();
            if !texts.is_empty() {
                texts.join("\n")
            } else {
                serde_json::to_string_pretty(&res)
                    .map_err(|e| RpcError::Protocol(anyhow!("{e}")))?
            }
        } else {
            serde_json::to_string_pretty(&res)
                .map_err(|e| RpcError::Protocol(anyhow!("{e}")))?
        };
        if is_error {
            Err(RpcError::Protocol(anyhow!("{text}")))
        } else {
            Ok(text)
        }
    }
}

pub struct McpManager {
    servers: RwLock<HashMap<String, ServerEntry>>,
    configs: RwLock<HashMap<String, McpServerConfig>>,
    statuses: Mutex<Vec<McpServerStatus>>,
    reload_lock: Mutex<()>,
}

impl McpManager {
    pub fn new() -> Self {
        Self {
            servers: RwLock::new(HashMap::new()),
            configs: RwLock::new(HashMap::new()),
            statuses: Mutex::new(Vec::new()),
            reload_lock: Mutex::new(()),
        }
    }

    pub async fn reload(&self, configs: &HashMap<String, McpServerConfig>) -> Vec<McpServerStatus> {
        let _reload_guard = self.reload_lock.lock().await;
        *self.configs.write().await = configs.clone();
        let old_servers: Vec<Arc<Mutex<LiveMcpServer>>> = {
            let mut map = self.servers.write().await;
            map.drain().map(|(_, entry)| entry.conn).collect()
        };
        for conn in old_servers {
            let mut srv = conn.lock().await;
            srv.shutdown().await;
        }

        let mut statuses = Vec::new();
        let mut join_set = tokio::task::JoinSet::new();
        for (name, cfg) in configs {
            let cmd_str = format!("{} {}", cfg.command, cfg.args.join(" "));
            if cfg.disabled {
                statuses.push(McpServerStatus {
                    name: name.clone(),
                    command: cmd_str,
                    status: "disabled".into(),
                    error: None,
                    tools: Vec::new(),
                    disabled: true,
                });
                continue;
            }
            let n = name.clone();
            let c = cfg.clone();
            join_set.spawn(async move {
                let res = LiveMcpServer::start(n.clone(), &c).await;
                (n, cmd_str, res)
            });
        }
        while let Some(joined) = join_set.join_next().await {
            if let Ok((name, cmd_str, res)) = joined {
                match res {
                    Ok(srv) => {
                        let tools = srv.tools.clone();
                        let tool_names: Vec<String> = tools.iter().map(|t| t.name.clone()).collect();
                        statuses.push(McpServerStatus {
                            name: name.clone(),
                            command: srv.command_str.clone(),
                            status: "ready".into(),
                            error: None,
                            tools: tool_names,
                            disabled: false,
                        });
                        self.servers.write().await.insert(
                            name,
                            ServerEntry {
                                tools,
                                conn: Arc::new(Mutex::new(srv)),
                            },
                        );
                    }
                    Err(e) => {
                        statuses.push(McpServerStatus {
                            name,
                            command: cmd_str,
                            status: "error".into(),
                            error: Some(e.to_string()),
                            tools: Vec::new(),
                            disabled: false,
                        });
                    }
                }
            }
        }
        statuses.sort_by(|a, b| a.name.cmp(&b.name));
        *self.statuses.lock().await = statuses.clone();
        statuses
    }

    pub async fn statuses(&self) -> Vec<McpServerStatus> {
        self.statuses.lock().await.clone()
    }

    pub async fn all_tools(&self) -> Vec<ToolDecl> {
        let map = self.servers.read().await;
        map.values().flat_map(|s| s.tools.clone()).collect()
    }

    pub async fn server_summary(&self) -> Vec<(String, usize)> {
        let map = self.servers.read().await;
        let mut out: Vec<(String, usize)> = map
            .iter()
            .map(|(k, v)| (k.clone(), v.tools.len()))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Return only MCP tools belonging to servers whose lowercase name matches an active toolkit.
    pub async fn tools_for_toolkits(&self, active: &std::collections::HashSet<String>) -> Vec<ToolDecl> {
        if active.is_empty() {
            return Vec::new();
        }
        let map = self.servers.read().await;
        let mut out = Vec::new();
        for (name, entry) in map.iter() {
            let nl = name.to_lowercase();
            let matched = active.contains(&nl)
                || active.contains("all")
                || (active.contains("sim") && (nl.contains("pretender") || nl.contains("sim") || nl.contains("pp")))
                || (active.contains("pcb") && (nl.contains("pcb") || nl.contains("kicad") || nl.contains("sch")))
                || (active.contains("cad") && nl.contains("cad"));
            if matched {
                out.extend(entry.tools.clone());
            }
        }
        out
    }

    pub async fn call_tool(&self, qualified: &str, args: Value) -> Result<String> {
        let rest = qualified
            .strip_prefix("mcp__")
            .ok_or_else(|| anyhow!("Not an MCP tool: {qualified}"))?;
        let (srv_name, raw_name) = rest
            .split_once("__")
            .ok_or_else(|| anyhow!("Invalid MCP tool name: {qualified}"))?;
        let conn = {
            let existing = {
                let map = self.servers.read().await;
                map.get(srv_name).map(|e| e.conn.clone())
            };
            if let Some(c) = existing {
                c
            } else {
                let cfg = {
                    let cfgs = self.configs.read().await;
                    cfgs.get(srv_name).filter(|c| !c.disabled).cloned()
                };
                if let Some(cfg) = cfg {
                    let srv = LiveMcpServer::start(srv_name.to_string(), &cfg)
                        .await
                        .map_err(|e| anyhow!("MCP server '{srv_name}' reconnect failed: {e}"))?;
                    let tools = srv.tools.clone();
                    let tool_names: Vec<String> = tools.iter().map(|t| t.name.clone()).collect();
                    let cmd_str = srv.command_str.clone();
                    let conn = Arc::new(Mutex::new(srv));
                    self.servers.write().await.insert(
                        srv_name.to_string(),
                        ServerEntry {
                            tools,
                            conn: conn.clone(),
                        },
                    );
                    {
                        let mut st = self.statuses.lock().await;
                        if let Some(item) = st.iter_mut().find(|s| s.name == srv_name) {
                            item.status = "ready".into();
                            item.error = None;
                            item.tools = tool_names;
                        } else {
                            st.push(McpServerStatus {
                                name: srv_name.to_string(),
                                command: cmd_str,
                                status: "ready".into(),
                                error: None,
                                tools: tool_names,
                                disabled: false,
                            });
                        }
                    }
                    conn
                } else {
                    return Err(anyhow!("MCP server '{srv_name}' not connected"));
                }
            }
        };
        let res = {
            let mut srv = conn.lock().await;
            srv.call_tool(raw_name, args).await
        };
        match res {
            Ok(out) => Ok(out),
            Err(RpcError::Protocol(e)) => Err(e),
            Err(RpcError::Dead(e)) => {
                // Evict dead server so subsequent calls fail fast instead of hanging on broken pipes.
                {
                    let mut srv = conn.lock().await;
                    srv.shutdown().await;
                }
                {
                    let mut map = self.servers.write().await;
                    if map.get(srv_name).is_some_and(|entry| Arc::ptr_eq(&entry.conn, &conn)) {
                        map.remove(srv_name);
                    }
                }
                {
                    let mut st = self.statuses.lock().await;
                    if let Some(item) = st.iter_mut().find(|s| s.name == srv_name) {
                        item.status = "error".into();
                        item.error = Some(e.to_string());
                    }
                }
                Err(e)
            }
        }
    }
}
