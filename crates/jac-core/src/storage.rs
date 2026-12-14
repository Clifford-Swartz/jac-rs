use crate::config::{atomic_write_bytes, jac_home_dir};
use crate::types::{ConversationMeta, TimelineItem, TimelineKind, ToolStatus};
use anyhow::{anyhow, Result};
use chrono::Utc;
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};

pub fn conversations_dir() -> PathBuf {
    jac_home_dir().join("conversations")
}

fn sanitize_conversation_id(id: &str) -> Result<String> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || trimmed.contains(':')
        || trimmed == "."
    {
        return Err(anyhow!("Invalid conversation id: {:?}", id));
    }
    let mut comps = Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(trimmed.to_string()),
        _ => Err(anyhow!("Invalid conversation id: {:?}", id)),
    }
}

pub fn load_conversation_index() -> Vec<ConversationMeta> {
    let p = conversations_dir().join("index.json");
    let Ok(raw) = std::fs::read_to_string(p) else {
        return Vec::new();
    };
    let clean = raw.trim_start_matches('\u{feff}');
    let Ok(val) = serde_json::from_str::<Value>(clean) else {
        return Vec::new();
    };
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for v in arr {
        let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if id.is_empty() {
            continue;
        }
        let title = v
            .get("title")
            .and_then(|x| x.as_str())
            .unwrap_or("Untitled")
            .to_string();
        let workspace = v
            .get("workspace")
            .and_then(|x| x.as_str())
            .unwrap_or("global")
            .to_string();
        let timestamp = v
            .get("timestamp")
            .and_then(|x| x.as_i64())
            .or_else(|| v.get("updatedAt").and_then(|x| x.as_i64()))
            .unwrap_or(0);
        let message_count = v
            .get("messageCount")
            .and_then(|x| x.as_u64())
            .unwrap_or(0) as usize;
        out.push(ConversationMeta {
            id,
            title,
            workspace,
            timestamp,
            message_count,
        });
    }
    out.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    out
}

pub fn load_conversation(id: &str) -> Vec<TimelineItem> {
    let Ok(safe_id) = sanitize_conversation_id(id) else {
        return Vec::new();
    };
    let p = conversations_dir().join(format!("{safe_id}.json"));
    let Ok(raw) = std::fs::read_to_string(p) else {
        return Vec::new();
    };
    let clean = raw.trim_start_matches('\u{feff}');
    let Ok(val) = serde_json::from_str::<Value>(clean) else {
        return Vec::new();
    };
    let arr = val
        .as_array()
        .or_else(|| val.get("messages").and_then(|m| m.as_array()));
    let Some(arr) = arr else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for (idx, m) in arr.iter().enumerate() {
        let role = m.get("role").and_then(|x| x.as_str()).unwrap_or("assistant");
        let text = m
            .get("text")
            .or_else(|| m.get("content"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let started_at_ms = m.get("startedAt").and_then(|x| x.as_u64());
        let ended_at_ms = m.get("endedAt").and_then(|x| x.as_u64());
        if role == "user" {
            items.push(TimelineItem {
                id: format!("u-{idx}"),
                kind: TimelineKind::User {
                    text,
                    images: Vec::new(),
                },
                started_at_ms,
                ended_at_ms,
            });
        } else {
            if !text.is_empty() {
                items.push(TimelineItem {
                    id: format!("a-{idx}"),
                    kind: TimelineKind::Assistant { text },
                    started_at_ms,
                    ended_at_ms,
                });
            }
            if let Some(tools) = m.get("tools").and_then(|x| x.as_array()) {
                for (ti, t) in tools.iter().enumerate() {
                    let name = t.get("name").and_then(|x| x.as_str()).unwrap_or("tool").to_string();
                    let args_val = t.get("args").cloned().unwrap_or(json!({}));
                    let args_json = serde_json::to_string_pretty(&args_val).unwrap_or_default();
                    let result = t.get("result").and_then(|x| x.as_str()).map(|s| s.to_string());
                    let is_err = t.get("isError").and_then(|x| x.as_bool()).unwrap_or(false);
                    let t_started = t.get("startedAt").and_then(|x| x.as_u64()).or(started_at_ms);
                    let t_ended = t.get("endedAt").and_then(|x| x.as_u64()).or(ended_at_ms);
                    items.push(TimelineItem {
                        id: format!("t-{idx}-{ti}"),
                        kind: TimelineKind::Tool {
                            tool_use_id: format!("restored-{idx}-{ti}"),
                            name,
                            summary: String::new(),
                            args_json,
                            result,
                            status: if is_err { ToolStatus::Error } else { ToolStatus::Done },
                            expanded: false,
                        },
                        started_at_ms: t_started,
                        ended_at_ms: t_ended,
                    });
                }
            }
        }
    }
    items
}

pub fn save_conversation(id: &str, workspace: &str, items: &[TimelineItem]) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let safe_id = sanitize_conversation_id(id)?;
    let dir = conversations_dir();
    std::fs::create_dir_all(&dir)?;
    let mut msgs = Vec::new();
    let mut title = String::new();
    for it in items {
        match &it.kind {
            TimelineKind::User { text, .. } => {
                if title.is_empty() {
                    title = text.chars().take(64).collect();
                }
                msgs.push(json!({
                    "role": "user",
                    "text": text,
                    "startedAt": it.started_at_ms,
                    "endedAt": it.ended_at_ms,
                }));
            }
            TimelineKind::Assistant { text } => {
                msgs.push(json!({
                    "role": "assistant",
                    "text": text,
                    "startedAt": it.started_at_ms,
                    "endedAt": it.ended_at_ms,
                }));
            }
            TimelineKind::Tool { name, args_json, result, status, .. } => {
                let args: Value = serde_json::from_str(args_json).unwrap_or(json!({}));
                msgs.push(json!({
                    "role": "assistant",
                    "text": "",
                    "startedAt": it.started_at_ms,
                    "endedAt": it.ended_at_ms,
                    "tools": [{
                        "name": name,
                        "args": args,
                        "result": result,
                        "isError": matches!(status, ToolStatus::Error),
                        "startedAt": it.started_at_ms,
                        "endedAt": it.ended_at_ms,
                    }]
                }));
            }
            _ => {}
        }
    }
    let convo_json = serde_json::to_string_pretty(&msgs)?;
    atomic_write_bytes(&dir.join(format!("{safe_id}.json")), convo_json.as_bytes())?;

    // Update index.json (preserve custom renamed title if already indexed)
    let mut idx = load_conversation_index();
    let existing_title = idx
        .iter()
        .find(|c| c.id == safe_id)
        .map(|c| c.title.clone())
        .filter(|t| !t.trim().is_empty());
    idx.retain(|c| c.id != safe_id);
    let final_title = existing_title.unwrap_or_else(|| {
        if title.is_empty() {
            "Conversation".into()
        } else {
            title
        }
    });
    idx.insert(
        0,
        ConversationMeta {
            id: safe_id,
            title: final_title,
            workspace: workspace.to_string(),
            timestamp: Utc::now().timestamp_millis(),
            message_count: msgs.len(),
        },
    );
    idx.truncate(200);
    let idx_json: Vec<Value> = idx
        .iter()
        .map(|c| {
            json!({
                "id": c.id,
                "title": c.title,
                "workspace": c.workspace,
                "timestamp": c.timestamp,
                "messageCount": c.message_count,
            })
        })
        .collect();
    let idx_str = serde_json::to_string_pretty(&idx_json)?;
    atomic_write_bytes(&dir.join("index.json"), idx_str.as_bytes())?;
    Ok(())
}

pub fn rename_conversation(id: &str, new_title: &str) -> Result<()> {
    let safe_id = sanitize_conversation_id(id)?;
    let trimmed = new_title.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let dir = conversations_dir();
    let idx_path = dir.join("index.json");
    let raw = std::fs::read_to_string(&idx_path)?;
    let clean = raw.trim_start_matches('\u{feff}');
    let mut val: Value = serde_json::from_str(clean)?;
    if let Some(arr) = val.as_array_mut() {
        for item in arr.iter_mut() {
            if item.get("id").and_then(|x| x.as_str()) == Some(safe_id.as_str()) {
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("title".into(), Value::String(trimmed.to_string()));
                }
                break;
            }
        }
        let out = serde_json::to_string_pretty(&val)?;
        atomic_write_bytes(&idx_path, out.as_bytes())?;
    }
    Ok(())
}

pub fn delete_conversation(id: &str) -> Result<()> {
    let safe_id = sanitize_conversation_id(id)?;
    let dir = conversations_dir();
    let _ = std::fs::remove_file(dir.join(format!("{safe_id}.json")));
    let mut idx = load_conversation_index();
    idx.retain(|c| c.id != safe_id);
    let idx_json: Vec<Value> = idx
        .iter()
        .map(|c| {
            json!({
                "id": c.id,
                "title": c.title,
                "workspace": c.workspace,
                "timestamp": c.timestamp,
                "messageCount": c.message_count,
            })
        })
        .collect();
    let out = serde_json::to_string_pretty(&idx_json)?;
    atomic_write_bytes(&dir.join("index.json"), out.as_bytes())?;
    Ok(())
}

pub fn append_decision(entry: &Value) {
    let p = jac_home_dir().join("decisions.jsonl");
    if let Ok(line) = serde_json::to_string(entry) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{line}");
        }
    }
}

pub fn search_recall(query: &str, max_hits: usize) -> String {
    let q = query.trim().to_lowercase();
    let idx = load_conversation_index();
    let mut hits = Vec::new();
    for meta in idx.into_iter().take(40) {
        let items = load_conversation(&meta.id);
        for it in items {
            let txt = match &it.kind {
                TimelineKind::User { text, .. } => text,
                TimelineKind::Assistant { text } => text,
                _ => continue,
            };
            if q.is_empty() || txt.to_lowercase().contains(&q) {
                let snippet: String = txt.replace('\n', " ").chars().take(220).collect();
                hits.push(format!("[{} | {}] {}", meta.id, meta.title, snippet));
                if hits.len() >= max_hits {
                    break;
                }
            }
        }
        if hits.len() >= max_hits {
            break;
        }
    }
    if hits.is_empty() {
        format!("No past conversation matches for '{query}'.")
    } else {
        hits.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_conversation_id_blocks_path_traversal() {
        assert!(sanitize_conversation_id("conv-1234_abc").is_ok());
        assert!(sanitize_conversation_id("../secret").is_err());
        assert!(sanitize_conversation_id("..\\secret").is_err());
        assert!(sanitize_conversation_id("a/b").is_err());
        assert!(sanitize_conversation_id("a\\b").is_err());
        assert!(sanitize_conversation_id("..").is_err());
        assert!(sanitize_conversation_id("").is_err());
    }
}
