use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::VecDeque,
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexSessionSummary {
    pub session_id: String,
    pub cwd: String,
    pub summary: String,
    pub path: String,
    pub modified_ms: u128,
}

pub fn list_codex_sessions(work_dir: Option<&Path>) -> Result<Vec<CodexSessionSummary>> {
    let root = codex_sessions_root();
    let mut sessions = Vec::new();
    if root.exists() {
        collect_sessions(&root, work_dir, &mut sessions)?;
    }
    sessions.sort_by(|a, b| b.modified_ms.cmp(&a.modified_ms));
    Ok(sessions)
}

pub fn read_session_events(session_id: &str, limit: usize) -> Result<Vec<String>> {
    let Some(path) = find_session_file(session_id)? else {
        return Ok(Vec::new());
    };
    let file =
        fs::File::open(&path).with_context(|| format!("failed to open {}", path.display()))?;
    let reader = BufReader::new(file);
    let mut events = VecDeque::new();
    for line in reader.lines().map_while(|line| line.ok()) {
        let Ok(record) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if let Some(event) = render_session_record(&record) {
            if events.back() != Some(&event) {
                events.push_back(event);
            }
            while limit > 0 && events.len() > limit {
                events.pop_front();
            }
        }
    }
    Ok(events.into_iter().collect())
}

pub fn find_session_file(session_id: &str) -> Result<Option<PathBuf>> {
    let mut sessions = Vec::new();
    let root = codex_sessions_root();
    if root.exists() {
        collect_matching_session_files(&root, session_id, &mut sessions)?;
    }
    sessions.sort_by(|a, b| {
        let a_modified = file_modified_ms(a);
        let b_modified = file_modified_ms(b);
        b_modified.cmp(&a_modified)
    });
    Ok(sessions.into_iter().next())
}

fn collect_matching_session_files(
    root: &Path,
    session_id: &str,
    sessions: &mut Vec<PathBuf>,
) -> Result<()> {
    for entry in fs::read_dir(root).with_context(|| format!("failed to read {}", root.display()))? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_matching_session_files(&path, session_id, sessions)?;
            continue;
        }
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.contains(session_id) && name.ends_with(".jsonl"))
        {
            sessions.push(path);
        }
    }
    Ok(())
}

fn render_session_record(record: &Value) -> Option<String> {
    let record_type = record.get("type").and_then(Value::as_str)?;
    let payload = record.get("payload")?;
    match record_type {
        "event_msg" => render_event_payload(payload),
        "response_item" => render_response_item(payload),
        _ => None,
    }
}

fn render_event_payload(payload: &Value) -> Option<String> {
    match payload.get("type").and_then(Value::as_str)? {
        "user_message" => payload
            .get("message")
            .and_then(Value::as_str)
            .map(|text| format!("User: {}", text.trim()))
            .filter(|text| !text.trim().is_empty()),
        "agent_message" => payload
            .get("message")
            .and_then(Value::as_str)
            .map(|text| format!("Assistant: {}", text.trim()))
            .filter(|text| !text.trim().is_empty()),
        "task_started" => Some("Status: started".to_string()),
        "task_complete" => Some("Status: completed".to_string()),
        "turn_aborted" => Some("Status: aborted".to_string()),
        _ => None,
    }
}

fn render_response_item(payload: &Value) -> Option<String> {
    if payload.get("type").and_then(Value::as_str) != Some("message") {
        return None;
    }
    let role = payload.get("role").and_then(Value::as_str)?;
    if role != "user" && role != "assistant" {
        return None;
    }
    let text = payload
        .get("content")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    item.get("text")
                        .and_then(Value::as_str)
                        .or_else(|| item.get("input_text").and_then(Value::as_str))
                        .or_else(|| item.get("output_text").and_then(Value::as_str))
                })
                .collect::<Vec<_>>()
                .join("\n")
        })?
        .trim()
        .to_string();
    if text.is_empty() || is_bootstrap_context(&text) {
        return None;
    }
    let label = if role == "assistant" {
        "Assistant"
    } else {
        "User"
    };
    Some(format!("{label}: {text}"))
}

fn is_bootstrap_context(text: &str) -> bool {
    text.contains("# AGENTS.md instructions") || text.contains("<environment_context>")
}

fn collect_sessions(
    root: &Path,
    work_dir: Option<&Path>,
    sessions: &mut Vec<CodexSessionSummary>,
) -> Result<()> {
    for entry in fs::read_dir(root).with_context(|| format!("failed to read {}", root.display()))? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_sessions(&path, work_dir, sessions)?;
            continue;
        }
        if !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
        {
            continue;
        }
        let Some((session_id, cwd, summary)) = read_session_meta(&path)? else {
            continue;
        };
        if let Some(work_dir) = work_dir {
            if normalize_path(&cwd) != normalize_path(work_dir) {
                continue;
            }
        }
        let modified_ms = file_modified_ms(&path);
        sessions.push(CodexSessionSummary {
            session_id,
            cwd: cwd.display().to_string(),
            summary,
            path: path.display().to_string(),
            modified_ms,
        });
    }
    Ok(())
}

fn file_modified_ms(path: &Path) -> u128 {
    path.metadata()
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis())
        .unwrap_or_default()
}

fn read_session_meta(path: &Path) -> Result<Option<(String, PathBuf, String)>> {
    let file = fs::File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let record = match serde_json::from_str::<Value>(line.trim()) {
        Ok(Value::Object(record)) => record,
        _ => return Ok(None),
    };
    if record.get("type").and_then(Value::as_str) != Some("session_meta") {
        return Ok(None);
    }
    let Some(payload) = record.get("payload").and_then(Value::as_object) else {
        return Ok(None);
    };
    let Some(id) = payload.get("id").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(cwd) = payload.get("cwd").and_then(Value::as_str) else {
        return Ok(None);
    };
    let summary = read_session_summary(reader).unwrap_or_else(|| short_session_id(id));
    Ok(Some((id.to_string(), PathBuf::from(cwd), summary)))
}

fn read_session_summary(reader: BufReader<fs::File>) -> Option<String> {
    let mut fallback = None;
    for line in reader.lines().map_while(|line| line.ok()).take(160) {
        let Ok(record) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let Some(text) = summary_candidate(&record) else {
            continue;
        };
        if is_bootstrap_context(&text) {
            continue;
        }
        let text = compact_summary(&text);
        if text.is_empty() {
            continue;
        }
        if record.get("type").and_then(Value::as_str) == Some("event_msg") {
            return Some(text);
        }
        fallback.get_or_insert(text);
    }
    fallback
}

fn summary_candidate(record: &Value) -> Option<String> {
    match record.get("type").and_then(Value::as_str)? {
        "event_msg" => record
            .get("payload")
            .and_then(|payload| payload.get("message"))
            .and_then(Value::as_str)
            .map(ToString::to_string),
        "response_item" => record
            .get("payload")
            .and_then(|payload| {
                if payload.get("type").and_then(Value::as_str) != Some("message") {
                    return None;
                }
                payload.get("content").and_then(Value::as_array)
            })
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        item.get("text")
                            .and_then(Value::as_str)
                            .or_else(|| item.get("input_text").and_then(Value::as_str))
                            .or_else(|| item.get("output_text").and_then(Value::as_str))
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }),
        _ => None,
    }
}

fn compact_summary(text: &str) -> String {
    let text = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string();
    if text.chars().count() <= 80 {
        text
    } else {
        format!("{}...", text.chars().take(77).collect::<String>())
    }
}

fn short_session_id(value: &str) -> String {
    if value.len() <= 8 {
        value.to_string()
    } else {
        value[value.len() - 8..].to_string()
    }
}

fn codex_sessions_root() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".codex")
        .join("sessions")
}

fn normalize_path(path: &Path) -> String {
    path.display()
        .to_string()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_codex_session_message_events() {
        assert_eq!(
            render_session_record(&json!({
                "type": "event_msg",
                "payload": { "type": "user_message", "message": "hi" }
            })),
            Some("User: hi".to_string())
        );
        assert_eq!(
            render_session_record(&json!({
                "type": "event_msg",
                "payload": { "type": "agent_message", "message": "hello" }
            })),
            Some("Assistant: hello".to_string())
        );
    }

    #[test]
    fn skips_bootstrap_context_messages() {
        assert_eq!(
            render_session_record(&json!({
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": "# AGENTS.md instructions\n<environment_context>" }]
                }
            })),
            None
        );
    }
}
