use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const TASKTODO_PATH: &str = "../tasktodo/tasktodo.py";
const EASYCODEX_HOST: &str = "127.0.0.1";
const EASYCODEX_PORT: u16 = 8765;
const EASYCODEX_TOKEN: &str = "easycodex-dev-token";
const EASYCODEX_INSTANCE: &str = "main";
const COMPLETED_STATUS: &str = "已完成";

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "snake_case"))]
struct TaskTodoItem {
    id: i64,
    brief: String,
    status: String,
    detail_link: Option<String>,
    assignee: Option<String>,
    session_id: Option<String>,
    work_dir: Option<String>,
    git_branch: Option<String>,
    start_time: Option<String>,
    end_time: Option<String>,
    updated_at: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct DashboardTask {
    #[serde(flatten)]
    task: TaskTodoItem,
    matched_pane_id: Option<String>,
    matched_window_id: Option<i64>,
    matched_tab_id: Option<i64>,
    matched_pane_title: Option<String>,
    matched_pane_cwd: Option<String>,
    agent_status: AgentStatus,
    agent_status_source: String,
    last_pane_text: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum AgentStatus {
    Working,
    Approval,
    IdleOrDone,
    Unknown,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentPane {
    pane_id: String,
    window_id: i64,
    tab_id: i64,
    title: String,
    display_title: Option<String>,
    codex_session_id: Option<String>,
    cwd: String,
    is_active: bool,
    is_working: bool,
    is_confirm: bool,
    status: AgentStatus,
    status_source: String,
    last_text: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Dashboard {
    tasks: Vec<DashboardTask>,
    agents: Vec<AgentPane>,
    loaded_at: String,
    errors: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EasyCodexEnvelope<T> {
    ok: bool,
    data: Option<T>,
    error: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionTree {
    panes: Vec<PaneSession>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PaneSession {
    pane_id: String,
    window_id: i64,
    tab_id: i64,
    title: String,
    display_title: Option<String>,
    codex_session_id: Option<String>,
    cwd: String,
    is_active: bool,
    is_working: bool,
    is_confirm: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    text: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct TerminalSnapshot {
    pane_id: String,
    text: String,
    captured_at: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SendResult {
    sent: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResumeResult {
    pane_id: String,
    codex_session_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct CodexMessage {
    timestamp: String,
    role: String,
    text: String,
    line: usize,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct CodexHistory {
    session_file: String,
    messages: Vec<CodexMessage>,
}

#[tauri::command]
fn load_dashboard() -> Result<Dashboard, String> {
    let mut errors = Vec::new();
    let tasks = match load_tasks() {
        Ok(items) => items,
        Err(err) => {
            errors.push(err);
            Vec::new()
        }
    };

    let agents = match load_agents() {
        Ok(items) => items,
        Err(err) => {
            errors.push(err);
            Vec::new()
        }
    };

    let dashboard_tasks = merge_tasks(tasks, &agents);

    Ok(Dashboard {
        tasks: dashboard_tasks,
        agents,
        loaded_at: now_rfc3339ish(),
        errors,
    })
}

#[tauri::command]
fn get_pane_snapshot(pane_id: String, lines: Option<u16>) -> Result<TerminalSnapshot, String> {
    let line_count = lines.unwrap_or(100).clamp(1, 1000);
    let text = load_pane_snapshot(&pane_id, line_count)?;
    Ok(TerminalSnapshot {
        pane_id,
        text,
        captured_at: now_rfc3339ish(),
    })
}

#[tauri::command]
fn send_pane_text(
    pane_id: String,
    text: String,
    enter: bool,
    record_input: Option<bool>,
) -> Result<SendResult, String> {
    let path = format!(
        "/api/instances/{EASYCODEX_INSTANCE}/panes/{}/send",
        url_path_escape(&pane_id)
    );
    let body = json!({
        "text": text,
        "enter": enter,
        "noPaste": true,
        "recordInput": record_input,
    });
    let envelope: EasyCodexEnvelope<Value> = easycodex_post_json(&path, &body)
        .map_err(|err| format!("failed to send text to pane {pane_id}: {err}"))?;

    if !envelope.ok {
        return Err(format!("pane {pane_id} send returned ok=false: {:?}", envelope.error));
    }

    Ok(SendResult { sent: true })
}

#[tauri::command]
fn resume_codex_session(session_id: String) -> Result<ResumeResult, String> {
    if !valid_codex_session_id(&session_id) {
        return Err("invalid codex session id".to_string());
    }
    let path = format!(
        "/api/codex/sessions/{}/open",
        url_path_escape(&session_id)
    );
    let body = json!({
        "instanceId": EASYCODEX_INSTANCE,
        "newWindow": true,
    });
    let envelope: EasyCodexEnvelope<Value> = easycodex_post_json(&path, &body)
        .map_err(|err| format!("failed to resume codex session {session_id}: {err}"))?;

    if !envelope.ok {
        return Err(format!("resume codex session returned ok=false: {:?}", envelope.error));
    }

    let data = envelope.data.unwrap_or(Value::Null);
    let pane_id = data
        .get("paneId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    Ok(ResumeResult {
        pane_id,
        codex_session_id: session_id,
    })
}

#[tauri::command]
fn get_codex_session_history(session_id: String) -> Result<CodexHistory, String> {
    if !valid_codex_session_id(&session_id) {
        return Err("invalid codex session id".to_string());
    }
    let root = codex_sessions_root();
    let session_file = find_codex_session_file(&root, &session_id)?;
    let messages = read_codex_messages(&session_file)?;
    Ok(CodexHistory {
        session_file: session_file.display().to_string(),
        messages,
    })
}

fn load_tasks() -> Result<Vec<TaskTodoItem>, String> {
    let script_path = workspace_path(TASKTODO_PATH);
    let output = Command::new("python")
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .arg(&script_path)
        .arg("list")
        .arg("--format")
        .arg("json")
        .output()
        .map_err(|err| format!("failed to run tasktodo.py: {err}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!(
            "tasktodo.py exited with {}: {}",
            output.status,
            if stderr.is_empty() { "no stderr" } else { &stderr }
        ));
    }

    let stdout = decode_tasktodo_stdout(&output.stdout);
    let tasks: Vec<TaskTodoItem> = serde_json::from_str(&stdout)
        .map_err(|err| format!("failed to parse tasktodo JSON: {err}"))?;

    Ok(tasks
        .into_iter()
        .filter(|task| task.status.trim() != COMPLETED_STATUS)
        .collect())
}

fn decode_tasktodo_stdout(bytes: &[u8]) -> String {
    match String::from_utf8(bytes.to_vec()) {
        Ok(text) => text,
        Err(_) => {
            let (text, _, _) = encoding_rs::GBK.decode(bytes);
            text.into_owned()
        }
    }
}

fn load_agents() -> Result<Vec<AgentPane>, String> {
    let sessions_path = format!("/api/instances/{EASYCODEX_INSTANCE}/sessions");
    let envelope: EasyCodexEnvelope<SessionTree> =
        easycodex_get_json(&sessions_path).map_err(|err| format!("failed to query EasyCodex sessions: {err}"))?;

    if !envelope.ok {
        return Err(format!("EasyCodex sessions returned ok=false: {:?}", envelope.error));
    }

    let tree = envelope
        .data
        .ok_or_else(|| "EasyCodex sessions response did not include data".to_string())?;

    let mut agents = Vec::with_capacity(tree.panes.len());
    for pane in tree.panes {
        let snapshot_text = load_pane_snapshot(&pane.pane_id, 50).ok();
        let detected_session = snapshot_text
            .as_deref()
            .and_then(codex_session_id_from_text);
        let session_id = pane.codex_session_id.clone().or(detected_session);
        let (status, source) = classify_agent(&pane, snapshot_text.as_deref());

        agents.push(AgentPane {
            pane_id: pane.pane_id,
            window_id: pane.window_id,
            tab_id: pane.tab_id,
            title: pane.title,
            display_title: pane.display_title,
            codex_session_id: session_id,
            cwd: pane.cwd,
            is_active: pane.is_active,
            is_working: pane.is_working,
            is_confirm: pane.is_confirm,
            status,
            status_source: source,
            last_text: snapshot_text,
        });
    }

    Ok(agents)
}

fn load_pane_snapshot(pane_id: &str, lines: u16) -> Result<String, String> {
    let path = format!(
        "/api/instances/{EASYCODEX_INSTANCE}/panes/{}/snapshot?lines={lines}",
        url_path_escape(pane_id),
    );
    let envelope: EasyCodexEnvelope<Snapshot> = easycodex_get_json(&path)
        .map_err(|err| format!("failed to query pane {pane_id} snapshot: {err}"))?;

    if !envelope.ok {
        return Err(format!("pane {pane_id} snapshot returned ok=false: {:?}", envelope.error));
    }

    Ok(envelope
        .data
        .and_then(|data| data.text)
        .unwrap_or_default())
}

fn easycodex_get_json<T>(path: &str) -> Result<EasyCodexEnvelope<T>, String>
where
    T: for<'de> Deserialize<'de>,
{
    let body = easycodex_request("GET", path, None)?;
    serde_json::from_str(&body).map_err(|err| format!("failed to parse EasyCodex JSON: {err}"))
}

fn easycodex_post_json<T>(path: &str, request_body: &Value) -> Result<EasyCodexEnvelope<T>, String>
where
    T: for<'de> Deserialize<'de>,
{
    let body = easycodex_request("POST", path, Some(&request_body.to_string()))?;
    serde_json::from_str(&body).map_err(|err| format!("failed to parse EasyCodex JSON: {err}"))
}

fn easycodex_request(method: &str, path: &str, body: Option<&str>) -> Result<String, String> {
    let mut stream = TcpStream::connect((EASYCODEX_HOST, EASYCODEX_PORT))
        .map_err(|err| format!("failed to connect EasyCodex: {err}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(4)))
        .map_err(|err| format!("failed to set read timeout: {err}"))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(4)))
        .map_err(|err| format!("failed to set write timeout: {err}"))?;

    let body = body.unwrap_or("");
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {EASYCODEX_HOST}:{EASYCODEX_PORT}\r\nAuthorization: Bearer {EASYCODEX_TOKEN}\r\nAccept: application/json\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.as_bytes().len(),
        body
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|err| format!("failed to write EasyCodex request: {err}"))?;

    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .map_err(|err| format!("failed to read EasyCodex response: {err}"))?;

    parse_http_response(&response)
}

fn parse_http_response(response: &[u8]) -> Result<String, String> {
    let header_end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| "invalid HTTP response: missing header terminator".to_string())?;
    let header_text = String::from_utf8_lossy(&response[..header_end]);
    let mut header_lines = header_text.lines();
    let status_line = header_lines
        .next()
        .ok_or_else(|| "invalid HTTP response: missing status line".to_string())?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| format!("invalid HTTP status line: {status_line}"))?;
    let headers = header_lines.collect::<Vec<_>>();
    let body_bytes = &response[header_end + 4..];
    let body = if headers.iter().any(|line| {
        let lower = line.to_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    }) {
        decode_chunked_body(body_bytes)?
    } else {
        body_bytes.to_vec()
    };
    let body_text = String::from_utf8(body).map_err(|err| format!("EasyCodex response was not utf-8: {err}"))?;
    if !(200..300).contains(&status) {
        return Err(format!("EasyCodex returned HTTP {status}: {body_text}"));
    }
    Ok(body_text)
}

fn decode_chunked_body(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut cursor = 0;
    let mut output = Vec::new();
    loop {
        let line_end = find_crlf(bytes, cursor).ok_or_else(|| "invalid chunked body".to_string())?;
        let size_text = String::from_utf8_lossy(&bytes[cursor..line_end]);
        let size_hex = size_text.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16).map_err(|err| format!("invalid chunk size: {err}"))?;
        cursor = line_end + 2;
        if size == 0 {
            break;
        }
        if cursor + size > bytes.len() {
            return Err("invalid chunked body: truncated chunk".to_string());
        }
        output.extend_from_slice(&bytes[cursor..cursor + size]);
        cursor += size + 2;
    }
    Ok(output)
}

fn find_crlf(bytes: &[u8], start: usize) -> Option<usize> {
    bytes
        .get(start..)?
        .windows(2)
        .position(|window| window == b"\r\n")
        .map(|offset| start + offset)
}

fn merge_tasks(tasks: Vec<TaskTodoItem>, agents: &[AgentPane]) -> Vec<DashboardTask> {
    let by_session: HashMap<String, &AgentPane> = agents
        .iter()
        .filter_map(|pane| pane.codex_session_id.as_ref().map(|id| (id.clone(), pane)))
        .collect();

    tasks
        .into_iter()
        .map(|task| {
            let matched = task
                .session_id
                .as_deref()
                .and_then(|session_id| by_session.get(session_id).copied())
                .or_else(|| match_by_work_dir(&task, agents));

            let (agent_status, agent_status_source) = matched
                .map(|pane| (pane.status, pane.status_source.clone()))
                .unwrap_or((AgentStatus::Unknown, "no matching pane".to_string()));

            DashboardTask {
                task,
                matched_pane_id: matched.map(|pane| pane.pane_id.clone()),
                matched_window_id: matched.map(|pane| pane.window_id),
                matched_tab_id: matched.map(|pane| pane.tab_id),
                matched_pane_title: matched.map(|pane| {
                    pane.display_title
                        .clone()
                        .unwrap_or_else(|| pane.title.clone())
                }),
                matched_pane_cwd: matched.map(|pane| pane.cwd.clone()),
                agent_status,
                agent_status_source,
                last_pane_text: matched.and_then(|pane| pane.last_text.clone()),
            }
        })
        .collect()
}

fn match_by_work_dir<'a>(task: &TaskTodoItem, agents: &'a [AgentPane]) -> Option<&'a AgentPane> {
    let task_dir = normalize_path(task.work_dir.as_deref()?);
    if task_dir.is_empty() {
        return None;
    }
    agents
        .iter()
        .find(|pane| normalize_path(&pane.cwd) == task_dir)
}

fn classify_agent(pane: &PaneSession, text: Option<&str>) -> (AgentStatus, String) {
    if pane.is_working {
        return (AgentStatus::Working, "easycodex isWorking".to_string());
    }
    if pane.is_confirm {
        return (AgentStatus::Approval, "easycodex isConfirm".to_string());
    }

    let haystack = format!(
        "{}\n{}\n{}",
        pane.title,
        pane.display_title.as_deref().unwrap_or(""),
        text.unwrap_or("")
    );
    let lower = haystack.to_lowercase();
    if ["working", "thinking", "running"]
        .iter()
        .any(|marker| lower.contains(marker))
        || ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏", "◐", "◓", "◑", "◒"]
            .iter()
            .any(|frame| haystack.contains(frame))
    {
        return (AgentStatus::Working, "pane text/title".to_string());
    }

    if [
        "confirm",
        "approval",
        "approve",
        "waiting for input",
        "waiting input",
        "needs input",
        "plan mode",
        "planning",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
    {
        return (AgentStatus::Approval, "pane text/title".to_string());
    }

    (AgentStatus::IdleOrDone, "matched pane idle".to_string())
}

fn codex_session_id_from_text(text: &str) -> Option<String> {
    let fields = text.split_whitespace().collect::<Vec<_>>();
    for (index, field) in fields.iter().enumerate() {
        let command = field.trim_matches(|ch| ch == '"' || ch == '\'').to_lowercase();
        if (command == "codex" || command == "codex.exe")
            && fields
                .get(index + 1)
                .is_some_and(|next| next.eq_ignore_ascii_case("resume"))
        {
            if let Some(candidate) = fields.get(index + 2) {
                let cleaned = clean_session_candidate(candidate);
                if valid_codex_session_id(&cleaned) {
                    return Some(cleaned);
                }
            }
        }
    }

    text.split(|ch: char| ch.is_whitespace() || "\"'()[]{}<>.,;:|".contains(ch))
        .rev()
        .map(clean_session_candidate)
        .find(|candidate| valid_codex_session_id(candidate))
}

fn clean_session_candidate(value: &str) -> String {
    value
        .trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-' && ch != '_')
        .to_string()
}

fn valid_codex_session_id(value: &str) -> bool {
    (8..=128).contains(&value.len())
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        && value.matches('-').count() >= 2
}

fn codex_sessions_root() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".codex")
        .join("sessions")
}

fn find_codex_session_file(root: &Path, session_id: &str) -> Result<PathBuf, String> {
    if !root.exists() {
        return Err(format!("Codex sessions root does not exist: {}", root.display()));
    }
    let mut matches = Vec::new();
    collect_session_matches(root, &session_id.to_lowercase(), &mut matches)?;
    if matches.is_empty() {
        return Err(format!(
            "no Codex session JSONL file under {} matched id {session_id}",
            root.display()
        ));
    }
    matches.sort_by(|a, b| {
        let b_time = b.metadata().and_then(|m| m.modified()).ok();
        let a_time = a.metadata().and_then(|m| m.modified()).ok();
        b_time.cmp(&a_time)
    });

    let exact_suffix = matches
        .iter()
        .filter(|path| {
            path.file_stem()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.to_lowercase().ends_with(&session_id.to_lowercase()))
        })
        .cloned()
        .collect::<Vec<_>>();
    if exact_suffix.len() == 1 {
        return Ok(exact_suffix[0].clone());
    }
    Ok(matches[0].clone())
}

fn collect_session_matches(root: &Path, session_id: &str, matches: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(root).map_err(|err| format!("failed to read {}: {err}", root.display()))? {
        let entry = entry.map_err(|err| format!("failed to read directory entry: {err}"))?;
        let path = entry.path();
        if path.is_dir() {
            collect_session_matches(&path, session_id, matches)?;
            continue;
        }
        if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.to_lowercase().contains(session_id))
        {
            matches.push(path);
        }
    }
    Ok(())
}

fn read_codex_messages(path: &Path) -> Result<Vec<CodexMessage>, String> {
    let file = fs::File::open(path)
        .map_err(|err| format!("failed to open Codex session file {}: {err}", path.display()))?;
    let reader = BufReader::new(file);
    let mut messages = Vec::new();
    let mut last_key: Option<(String, String)> = None;

    for (index, line) in reader.lines().enumerate() {
        let line_number = index + 1;
        let line = match line {
            Ok(line) => line,
            Err(_) => continue,
        };
        let raw = line.trim();
        if raw.is_empty() {
            continue;
        }
        let record = match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(record)) => record,
            _ => continue,
        };
        let timestamp = record
            .get("timestamp")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let payload = record
            .get("payload")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(|| record.clone());
        let payload_type = payload.get("type").and_then(Value::as_str).unwrap_or("");
        let (role, text) = match payload_type {
            "message" => {
                let role = payload
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or("message")
                    .to_string();
                let text = content_text(payload.get("content"));
                (role, text)
            }
            "user_message" => (
                "user".to_string(),
                payload
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
            ),
            "agent_message" => (
                "assistant".to_string(),
                payload
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
            ),
            _ => continue,
        };
        if text.is_empty() {
            continue;
        }
        let key = (role.clone(), text.clone());
        if last_key.as_ref() == Some(&key) {
            continue;
        }
        last_key = Some(key);
        messages.push(CodexMessage {
            timestamp,
            role,
            text,
            line: line_number,
        });
    }

    Ok(messages)
}

fn content_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                Value::String(text) => Some(text.trim().to_string()),
                Value::Object(map) => {
                    let item_type = map.get("type").and_then(Value::as_str).unwrap_or("");
                    if !matches!(item_type, "input_text" | "output_text" | "text") {
                        return None;
                    }
                    map.get("text")
                        .and_then(Value::as_str)
                        .map(|text| text.trim().to_string())
                }
                _ => None,
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn normalize_path(value: &str) -> String {
    let mut text = value.trim().replace('\\', "/");
    if let Some(rest) = text.strip_prefix("file:///") {
        text = rest.to_string();
    }
    if let Some(rest) = text.strip_prefix('/') {
        if rest.len() > 2 && rest.as_bytes()[1] == b':' {
            text = rest.to_string();
        }
    }
    while text.ends_with('/') {
        text.pop();
    }
    text.to_lowercase()
}

fn workspace_path(relative: &str) -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir.join("..").join(relative)
}

fn now_rfc3339ish() -> String {
    let output = Command::new("powershell")
        .arg("-NoProfile")
        .arg("-Command")
        .arg("(Get-Date).ToString('o')")
        .output();
    match output {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout).trim().to_string(),
        _ => "unknown".to_string(),
    }
}

fn url_path_escape(value: &str) -> String {
    value.replace('%', "%25").replace('/', "%2F")
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            load_dashboard,
            get_pane_snapshot,
            send_pane_text,
            get_codex_session_history,
            resume_codex_session
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tasktodo_snake_case_json() {
        let raw = r#"{
            "id": 13,
            "brief": "demo",
            "status": "进行中",
            "detail_link": null,
            "assignee": "codex",
            "session_id": "019e5f1f-ddd7-7481-b6f8-ffe56e338cfa",
            "work_dir": "C:/projects/mgame",
            "git_branch": "master",
            "start_time": "2026-05-25T12:55:42+00:00",
            "end_time": null,
            "updated_at": "2026-05-25T12:55:42+00:00"
        }"#;

        let task: TaskTodoItem = serde_json::from_str(raw).expect("tasktodo JSON should parse");
        assert_eq!(task.session_id.as_deref(), Some("019e5f1f-ddd7-7481-b6f8-ffe56e338cfa"));
        assert_eq!(task.work_dir.as_deref(), Some("C:/projects/mgame"));

        let serialized = serde_json::to_value(task).expect("task should serialize");
        assert!(serialized.get("sessionId").is_some());
        assert!(serialized.get("session_id").is_none());
    }

    #[test]
    fn decodes_tasktodo_gbk_stdout() {
        let (bytes, _, _) = encoding_rs::GBK.encode(r#"[{"id":29,"brief":"待合并任务","status":"待合并","detail_link":null,"assignee":"codex","session_id":null,"work_dir":"C:/projects/mgame3","git_branch":null,"start_time":null,"end_time":null,"updated_at":"2026-05-28T03:00:18+00:00"}]"#);
        let decoded = decode_tasktodo_stdout(&bytes);
        let tasks: Vec<TaskTodoItem> = serde_json::from_str(&decoded).expect("gbk tasktodo JSON should parse");
        assert_eq!(tasks[0].status, "待合并");
    }
}
