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
                    let summary = crate::agent::summarize_tool_call(&name, &args_val);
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
                            summary,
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

fn is_recall_stopword(w: &str) -> bool {
    matches!(
        w,
        "the"
            | "and"
            | "for"
            | "that"
            | "this"
            | "with"
            | "from"
            | "have"
            | "has"
            | "had"
            | "what"
            | "when"
            | "where"
            | "which"
            | "how"
            | "are"
            | "was"
            | "were"
            | "been"
            | "you"
            | "your"
            | "our"
            | "about"
            | "into"
            | "can"
            | "could"
            | "would"
            | "should"
            | "did"
            | "does"
    )
}

fn tokenize_bm25(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter_map(|tok| {
            let t = tok.trim();
            if t.len() >= 2 || (t.len() == 1 && t.chars().all(|c| c.is_ascii_digit())) {
                Some(t.to_lowercase())
            } else {
                None
            }
        })
        .collect()
}

fn extract_best_snippet(text: &str, query_terms: &[String], window_chars: usize) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = clean.chars().collect();
    if chars.len() <= window_chars {
        return clean;
    }
    if query_terms.is_empty() {
        let head: String = chars.into_iter().take(window_chars).collect();
        return format!("{head}…");
    }

    let lower = clean.to_lowercase();
    let mut best_byte_pos: Option<usize> = None;
    for term in query_terms {
        if let Some(pos) = lower.find(term.as_str()) {
            best_byte_pos = Some(match best_byte_pos {
                Some(cur) => cur.min(pos),
                None => pos,
            });
        }
    }
    let anchor_char = best_byte_pos
        .map(|b| clean[..b.min(clean.len())].chars().count())
        .unwrap_or(0);
    let lead = window_chars / 4;
    let mut start = anchor_char.saturating_sub(lead);
    if start + window_chars > chars.len() {
        start = chars.len().saturating_sub(window_chars);
    }
    let end = (start + window_chars).min(chars.len());
    let slice: String = chars[start..end].iter().collect();
    match (start > 0, end < chars.len()) {
        (true, true) => format!("…{slice}…"),
        (true, false) => format!("…{slice}"),
        (false, true) => format!("{slice}…"),
        (false, false) => slice,
    }
}

pub(crate) struct RecallDoc {
    pub conv_id: String,
    pub conv_rank: usize,
    pub title: String,
    pub timestamp: i64,
    pub role: &'static str,
    pub text: String,
}

pub(crate) fn rank_recall_docs(docs: &[RecallDoc], query: &str, max_hits: usize) -> Vec<String> {
    let limit = max_hits.max(1);
    let q_trimmed = query.trim();
    if docs.is_empty() {
        return Vec::new();
    }

    let format_date = |ts: i64| -> String {
        if ts <= 0 {
            return String::new();
        }
        let secs = if ts > 10_000_000_000 { ts / 1000 } else { ts };
        chrono::DateTime::from_timestamp(secs, 0)
            .map(|dt| format!(" | {}", dt.format("%Y-%m-%d")))
            .unwrap_or_default()
    };

    if q_trimmed.is_empty() {
        return docs
            .iter()
            .take(limit)
            .map(|d| {
                let snip = extract_best_snippet(&d.text, &[], 220);
                format!(
                    "[{} | {}{} | {}] {}",
                    d.conv_id,
                    d.title,
                    format_date(d.timestamp),
                    d.role,
                    snip
                )
            })
            .collect();
    }

    let raw_q_tokens = tokenize_bm25(q_trimmed);
    let filtered_q: Vec<String> = raw_q_tokens
        .iter()
        .filter(|w| !is_recall_stopword(w))
        .cloned()
        .collect();
    let mut query_terms = if filtered_q.is_empty() {
        raw_q_tokens
    } else {
        filtered_q
    };
    query_terms.sort();
    query_terms.dedup();

    let q_lower = q_trimmed.to_lowercase();
    if query_terms.is_empty() {
        return docs
            .iter()
            .filter(|d| {
                d.text.to_lowercase().contains(&q_lower)
                    || d.title.to_lowercase().contains(&q_lower)
            })
            .take(limit)
            .map(|d| {
                let snip = extract_best_snippet(&d.text, &[q_lower.clone()], 220);
                format!(
                    "[{} | {}{} | {}] {}",
                    d.conv_id,
                    d.title,
                    format_date(d.timestamp),
                    d.role,
                    snip
                )
            })
            .collect();
    }

    // Tokenize documents and compute document frequencies for BM25
    let n_docs = docs.len() as f64;
    let mut doc_term_counts: Vec<(usize, std::collections::HashMap<String, usize>, Vec<String>)> =
        Vec::with_capacity(docs.len());
    let mut df: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut total_len = 0usize;

    let q_set: std::collections::HashSet<&str> = query_terms.iter().map(|s| s.as_str()).collect();
    for d in docs {
        let toks = tokenize_bm25(&d.text);
        let dlen = toks.len().max(1);
        total_len += dlen;
        let mut tf_map: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for tok in toks {
            if q_set.contains(tok.as_str()) {
                *tf_map.entry(tok).or_insert(0) += 1;
            }
        }
        let title_toks = tokenize_bm25(&d.title);
        for term in &query_terms {
            if tf_map.contains_key(term) || title_toks.iter().any(|t| t == term) {
                *df.entry(term.clone()).or_insert(0) += 1;
            }
        }
        doc_term_counts.push((dlen, tf_map, title_toks));
    }

    let avgdl = (total_len as f64 / n_docs).max(1.0);
    let k1 = 1.5_f64;
    let b = 0.75_f64;

    let mut scored: Vec<(f64, usize)> = Vec::new();
    for (idx, d) in docs.iter().enumerate() {
        let (dlen, ref tf_map, ref title_toks) = doc_term_counts[idx];
        let mut score = 0.0_f64;
        for term in &query_terms {
            let df_t = *df.get(term).unwrap_or(&0) as f64;
            if df_t == 0.0 {
                continue;
            }
            let idf = (1.0 + (n_docs - df_t + 0.5) / (df_t + 0.5)).ln();
            let tf = *tf_map.get(term).unwrap_or(&0) as f64;
            if tf > 0.0 {
                let norm = tf * (k1 + 1.0) / (tf + k1 * (1.0 - b + b * (dlen as f64 / avgdl)));
                score += idf * norm;
            }
            if title_toks.iter().any(|t| t == term) {
                score += idf * 2.0;
            }
        }
        if q_lower.len() >= 4 {
            if d.text.to_lowercase().contains(&q_lower) {
                score += 2.5;
            }
            if d.title.to_lowercase().contains(&q_lower) {
                score += 2.5;
            }
        }
        if score > 0.0 {
            // Mild recency tie-breaker
            score += 0.12 / (1.0 + d.conv_rank as f64 * 0.1);
            scored.push((score, idx));
        }
    }

    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    // Cap per-conversation dominance to 3 passages when multiple conversations match
    let distinct_convs: std::collections::HashSet<&str> =
        scored.iter().map(|&(_, i)| docs[i].conv_id.as_str()).collect();
    let per_conv_cap = if distinct_convs.len() >= 2 { 3usize } else { limit };
    let mut conv_counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut hits = Vec::new();

    for (score, idx) in scored {
        if hits.len() >= limit {
            break;
        }
        let d = &docs[idx];
        let entry = conv_counts.entry(d.conv_id.as_str()).or_insert(0);
        if *entry >= per_conv_cap {
            continue;
        }
        *entry += 1;
        let snip = extract_best_snippet(&d.text, &query_terms, 240);
        hits.push(format!(
            "[{} | {}{} | {} | score={:.2}] {}",
            d.conv_id,
            d.title,
            format_date(d.timestamp),
            d.role,
            score,
            snip
        ));
    }
    hits
}

pub fn search_recall(query: &str, max_hits: usize) -> String {
    let idx = load_conversation_index();
    let mut docs: Vec<RecallDoc> = Vec::new();
    for (conv_rank, meta) in idx.into_iter().take(200).enumerate() {
        let items = load_conversation(&meta.id);
        for it in items {
            let (role, txt) = match &it.kind {
                TimelineKind::User { text, .. } => ("User", text.clone()),
                TimelineKind::Assistant { text } => ("Assistant", text.clone()),
                TimelineKind::Tool {
                    name,
                    summary,
                    result,
                    ..
                } => {
                    let res_head: String = result
                        .as_deref()
                        .unwrap_or("")
                        .chars()
                        .take(2_500)
                        .collect();
                    ("Tool", format!("{name} ({summary}): {res_head}"))
                }
                _ => continue,
            };
            if txt.trim().is_empty() {
                continue;
            }
            docs.push(RecallDoc {
                conv_id: meta.id.clone(),
                conv_rank,
                title: meta.title.clone(),
                timestamp: meta.timestamp,
                role,
                text: txt,
            });
        }
    }
    let hits = rank_recall_docs(&docs, query, max_hits);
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

    #[test]
    fn bm25_recall_matches_non_adjacent_terms_and_centers_snippet() {
        let filler = "alpha beta gamma delta epsilon ".repeat(20);
        let docs = vec![
            RecallDoc {
                conv_id: "c1".into(),
                conv_rank: 0,
                title: "General Python chat".into(),
                timestamp: 1_766_200_000,
                role: "Assistant",
                text: "Python dictionaries preserve insertion order since 3.7.".into(),
            },
            RecallDoc {
                conv_id: "c2".into(),
                conv_rank: 1,
                title: "Automotive MCU selection".into(),
                timestamp: 1_766_100_000,
                role: "Assistant",
                text: format!(
                    "{filler} We verified PIC32CM5164JH01048 features dual 5V CAN-FD controllers and 64KB SRAM."
                ),
            },
            RecallDoc {
                conv_id: "c3".into(),
                conv_rank: 2,
                title: "X Bookmarks review".into(),
                timestamp: 1_766_000_000,
                role: "Tool",
                text: "mcp__social-yt__x_bookmarks: Roll-JEPA Tianjin University achieved 96.7% on 40 LIBERO tasks.".into(),
            },
        ];

        // Non-adjacent multi-term query ("PIC32CM5164JH01048" and "SRAM" separated by 8 words + 600 chars of prefix filler)
        let hits = rank_recall_docs(&docs, "PIC32CM5164JH01048 CAN-FD SRAM", 5);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].contains("c2 | Automotive MCU selection"));
        assert!(hits[0].contains("PIC32CM5164JH01048"));
        assert!(hits[0].contains("CAN-FD"));

        // Tool output recall works too
        let tool_hits = rank_recall_docs(&docs, "Roll-JEPA LIBERO", 5);
        assert_eq!(tool_hits.len(), 1);
        assert!(tool_hits[0].contains("c3"));
        assert!(tool_hits[0].contains("96.7%"));
    }
}
