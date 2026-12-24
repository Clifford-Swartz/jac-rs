use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PanelId {
    Chat,
    Browser,
    Projects,
    Workflow,
    Models,
    Music,
    Mcp,
    Pcb,
    Schematic,
    Sim,
    Cad,
    Capture,
    Stocks,
    Neuro,
    Zeldovich,
    Vesuvius,
    Setup,
    Settings,
}

impl PanelId {
    pub const ALL: &'static [PanelId] = &[
        PanelId::Chat,
        PanelId::Browser,
        PanelId::Projects,
        PanelId::Workflow,
        PanelId::Models,
        PanelId::Music,
        PanelId::Mcp,
        PanelId::Pcb,
        PanelId::Schematic,
        PanelId::Sim,
        PanelId::Cad,
        PanelId::Capture,
        PanelId::Stocks,
        PanelId::Neuro,
        PanelId::Zeldovich,
        PanelId::Vesuvius,
        PanelId::Setup,
        PanelId::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PanelId::Chat => "Chat",
            PanelId::Browser => "Browser",
            PanelId::Projects => "Projects",
            PanelId::Workflow => "Workflow",
            PanelId::Models => "Local Models",
            PanelId::Music => "Music",
            PanelId::Mcp => "MCP Servers",
            PanelId::Pcb => "PCB",
            PanelId::Schematic => "Schematic",
            PanelId::Sim => "Simulator",
            PanelId::Cad => "CAD",
            PanelId::Capture => "Audio Capture",
            PanelId::Stocks => "Stocks",
            PanelId::Neuro => "Steering & Surgery",
            PanelId::Zeldovich => "Zeldovich",
            PanelId::Vesuvius => "Vesuvius",
            PanelId::Setup => "Setup",
            PanelId::Settings => "Settings",
        }
    }

    pub fn from_name(s: &str) -> Option<PanelId> {
        match s.trim().to_lowercase().as_str() {
            "chat" => Some(PanelId::Chat),
            "browser" | "web" | "grok" | "twitter" | "x" | "youtube" => Some(PanelId::Browser),
            "projects" => Some(PanelId::Projects),
            "workflow" => Some(PanelId::Workflow),
            "models" | "local models" => Some(PanelId::Models),
            "music" => Some(PanelId::Music),
            "mcp" | "mcp servers" => Some(PanelId::Mcp),
            "pcb" => Some(PanelId::Pcb),
            "schematic" => Some(PanelId::Schematic),
            "sim" | "simulator" | "pretender" | "peripheral pretender" | "bench" => Some(PanelId::Sim),
            "cad" => Some(PanelId::Cad),
            "capture" | "audio capture" | "banana slug" => Some(PanelId::Capture),
            "stocks" => Some(PanelId::Stocks),
            "neuro" | "steering" | "surgery" | "steering & surgery" => Some(PanelId::Neuro),
            "zeldovich" => Some(PanelId::Zeldovich),
            "vesuvius" => Some(PanelId::Vesuvius),
            "setup" => Some(PanelId::Setup),
            "settings" => Some(PanelId::Settings),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PermissionMode {
    Default,
    AcceptEdits,
    Plan,
    Bypass,
}

impl PermissionMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Ask",
            Self::AcceptEdits => "Accept Edits",
            Self::Plan => "Plan",
            Self::Bypass => "Bypass",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Bypass => Self::Default,
            Self::Default => Self::AcceptEdits,
            Self::AcceptEdits => Self::Plan,
            Self::Plan => Self::Bypass,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffortMode {
    Auto,
    None,
    Low,
    Medium,
    High,
    Max,
}

impl EffortMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::None => "none",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Max => "max",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::None => "Off",
            Self::Low => "Low",
            Self::Medium => "Med",
            Self::High => "High",
            Self::Max => "Max",
        }
    }
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "none" | "off" => Self::None,
            "low" | "minimal" => Self::Low,
            "medium" | "med" => Self::Medium,
            "high" => Self::High,
            "max" | "xhigh" => Self::Max,
            _ => Self::Auto,
        }
    }
    pub fn cycle(self, forward: bool) -> Self {
        let arr = [Self::Auto, Self::None, Self::Low, Self::Medium, Self::High, Self::Max];
        let idx = arr.iter().position(|&x| x == self).unwrap_or(0);
        if forward {
            arr[(idx + 1) % arr.len()]
        } else {
            arr[(idx + arr.len() - 1) % arr.len()]
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    pub label: String,
    pub is_local: bool,
    pub size_label: String,
    pub loaded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolStatus {
    Running,
    Done,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineItem {
    pub id: String,
    pub kind: TimelineKind,
    #[serde(default)]
    pub started_at_ms: Option<u64>,
    #[serde(default)]
    pub ended_at_ms: Option<u64>,
}

pub fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TimelineKind {
    User {
        text: String,
        images: Vec<String>,
    },
    Thinking {
        text: String,
        expanded: bool,
        finished: bool,
    },
    Tool {
        tool_use_id: String,
        name: String,
        summary: String,
        args_json: String,
        result: Option<String>,
        status: ToolStatus,
        expanded: bool,
    },
    Assistant {
        text: String,
    },
    Error {
        text: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationMeta {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    pub timestamp: i64,
    #[serde(default)]
    pub message_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum VoiceStatus {
    #[default]
    Off,
    Loading,
    Listening,
    Speaking,
    Muted,
}

impl VoiceStatus {
    pub fn is_active(self) -> bool {
        !matches!(self, Self::Off)
    }
}

#[derive(Debug, Clone)]
pub enum UiEvent {
    ModelsUpdated {
        cloud: Vec<ModelEntry>,
        local: Vec<ModelEntry>,
        active: String,
    },
    OpenRouterCredits {
        remaining: f64,
        used: f64,
        total: f64,
    },
    StrataState {
        loaded: bool,
        active_effort: Option<String>,
        tok_s: Option<f32>,
    },
    StreamStart,
    ThinkingDelta(String),
    ThinkingEnd,
    TextDelta(String),
    ToolUse {
        id: String,
        name: String,
        summary: String,
        args_json: String,
    },
    ToolResult {
        id: String,
        content: String,
        is_error: bool,
    },
    StreamError(String),
    StreamDone,
    OpenPanel(PanelId),
    ClosePanel(PanelId),
    OpenPanelSplit {
        panel: PanelId,
        beside_chat: bool,
    },
    OpenFile {
        path: std::path::PathBuf,
        beside_chat: bool,
    },
    OpenPdf {
        path: std::path::PathBuf,
        page: Option<usize>,
        search_query: Option<String>,
        beside_chat: bool,
    },
    SimControl {
        action: String,
        arg: Option<String>,
        code: Option<String>,
    },
    SetCodeScheme(String),
    PcbUpdated,
    PcbView3d {
        enabled: bool,
        side: String,
    },
    Toast(String),
    McpStatusUpdated(Vec<McpServerStatus>),
    ConversationRestored(Vec<TimelineItem>),
    VoiceState {
        status: VoiceStatus,
        detail: Option<String>,
        rms: f32,
        step_ms: f32,
    },
    VoiceUserTranscript(String),
    VoiceBargeIn,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerStatus {
    pub name: String,
    pub command: String,
    pub status: String,
    pub error: Option<String>,
    pub tools: Vec<String>,
    pub disabled: bool,
}

#[derive(Debug, Clone)]
pub enum UiCommand {
    SendPrompt {
        prompt: String,
        images: Vec<String>,
        cwd: String,
        model_id: String,
        effort: EffortMode,
        permission: PermissionMode,
        open_panels: Vec<PanelId>,
    },
    AbortStream,
    NewConversation,
    SetModel(String),
    RefreshModels,
    LoadStrata,
    UnloadStrata,
    RefreshCredits,
    SaveConfig(Box<crate::config::JacConfig>),
    ReloadMcp,
    LoadConversation(String),
    DeleteConversation(String),
    SaveConversation {
        id: String,
        workspace: String,
        items: Vec<TimelineItem>,
    },
    RunGpuTune,
    ApplySleepLora,
    TriggerSleepNow {
        dry_run: bool,
    },
    TriggerProjectSleep {
        project: Option<String>,
        force: bool,
    },
    ToggleSleepTimer {
        enable: bool,
        time_hhmm: String,
    },
    ToggleVoice {
        cwd: String,
        open_panels: Vec<PanelId>,
    },
    StopVoice,
    SetVoiceMuted(bool),
    VoiceBargeIn,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDecl {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}
