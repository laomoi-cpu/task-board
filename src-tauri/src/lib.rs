use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
#[cfg(not(mobile))]
use tauri::Manager;

const TASKTODO_PATH: &str = "../tasktodo/tasktodo.py";
const GIT_TOOLS_ADD_PATH: &str = "../git_tools/add.py";
const ECODEX_HOST: &str = "127.0.0.1";
const ECODEX_PORT: u16 = 8791;
const ECODEX_PATH: &str = "../ecodex/target/debug/ecodex.exe";
const COMPLETED_STATUS: &str = "已完成";
const ALLOWED_WORKTREES: &[&str] = &["mgame3", "mgame4", "mgame5", "mgame6"];
const CODEX_APP_SERVER_LAB_CWD: &str = r"C:\projects\mgame";
#[cfg(not(mobile))]
const TASK_BOARD_BACKEND_ADDRS: &[&str] = &["0.0.0.0:8788", "0.0.0.0:8789"];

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
    can_tail: bool,
    can_send: bool,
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
    aliases: Vec<String>,
    cwd: String,
    is_active: bool,
    is_working: bool,
    is_confirm: bool,
    status: AgentStatus,
    status_source: String,
    last_text: Option<String>,
    can_tail: bool,
    can_send: bool,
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
struct EcodexEnvelope<T> {
    ok: bool,
    data: Option<T>,
    error: Option<Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct EcodexSession {
    session_id: String,
    aliases: Vec<String>,
    pid: Option<u32>,
    cwd: String,
    started_at_ms: u128,
    output_bytes: usize,
    running: bool,
    mode: Option<EcodexMode>,
    control_addr: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum EcodexMode {
    Direct,
    Pty,
    AppServer,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EcodexDirectRegistry {
    sessions: Vec<EcodexSession>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EcodexTail {
    text: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EcodexEvents {
    events: Vec<Value>,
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
struct DeleteTaskResult {
    deleted: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeLaunchResult {
    target: String,
    work_dir: String,
    created_worktree: bool,
    started: bool,
    app_server: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeJobSnapshot {
    job_id: String,
    target: String,
    work_dir: String,
    create_worktree: bool,
    start_ecodex: bool,
    app_server: bool,
    status: WorktreeJobStatus,
    message: String,
    log: Vec<String>,
    result: Option<WorktreeLaunchResult>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum WorktreeJobStatus {
    Running,
    Succeeded,
    Failed,
}

#[derive(Debug, Clone)]
struct WorktreeJob {
    snapshot: WorktreeJobSnapshot,
}

#[derive(Clone, Default)]
struct AppState {
    worktree_jobs: Arc<Mutex<HashMap<String, WorktreeJob>>>,
    codex_appserver_lab: Arc<Mutex<Option<Arc<CodexAppServerLab>>>>,
}

struct CodexAppServerLab {
    session_id: Mutex<Option<String>>,
    thread_id: Mutex<Option<String>>,
    cwd: PathBuf,
    started_at_ms: u128,
    pid: u32,
    stdin: Mutex<ChildStdin>,
    child: Mutex<Child>,
    running: Arc<AtomicBool>,
    pending: Mutex<HashMap<u64, mpsc::Sender<Result<Value, String>>>>,
    events: Mutex<VecDeque<Value>>,
    next_id: Mutex<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct CodexAppServerLabSnapshot {
    session_id: Option<String>,
    cwd: String,
    pid: u32,
    running: bool,
    started_at_ms: u128,
    event_count: usize,
    events: Vec<String>,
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
            if !is_ecodex_unavailable_error(&err) {
                errors.push(err);
            }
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
    let bytes = usize::from(line_count) * 160;
    let text = load_ecodex_snapshot(&pane_id, bytes, usize::from(line_count))?;
    Ok(TerminalSnapshot {
        pane_id,
        text: strip_ansi(&text),
        captured_at: now_rfc3339ish(),
    })
}

#[tauri::command]
fn send_pane_text(
    pane_id: String,
    text: String,
    enter: bool,
    _record_input: Option<bool>,
) -> Result<SendResult, String> {
    let request = json!({
        "type": "send",
        "sessionId": pane_id,
        "text": text,
        "enter": enter,
    });
    let result = if let Some(session) = find_registry_session(&pane_id) {
        if let Some(addr) = session.control_addr.as_deref() {
            ecodex_request_to_addr::<Value>(addr, &request)
        } else {
            ecodex_request::<Value>(&request)
        }
    } else {
        ecodex_request::<Value>(&request)
    };
    let _: Value = result.map_err(|err| format!("failed to send text to ecodex session: {err}"))?;
    Ok(SendResult { sent: true })
}

#[tauri::command]
fn start_codex_appserver_lab(
    state: tauri::State<'_, AppState>,
    cwd: Option<String>,
) -> Result<CodexAppServerLabSnapshot, String> {
    if let Some(existing) = state.codex_appserver_lab.lock().unwrap().clone() {
        if existing.running.load(Ordering::SeqCst) {
            return Ok(codex_appserver_lab_snapshot(&existing));
        }
    }

    let cwd = cwd
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(CODEX_APP_SERVER_LAB_CWD));
    let lab = start_codex_appserver_lab_process(cwd)?;
    let snapshot = codex_appserver_lab_snapshot(&lab);
    *state.codex_appserver_lab.lock().unwrap() = Some(lab);
    Ok(snapshot)
}

#[tauri::command]
fn get_codex_appserver_lab(
    state: tauri::State<'_, AppState>,
) -> Result<Option<CodexAppServerLabSnapshot>, String> {
    Ok(state
        .codex_appserver_lab
        .lock()
        .unwrap()
        .as_ref()
        .map(codex_appserver_lab_snapshot))
}

#[tauri::command]
fn send_codex_appserver_lab_message(
    state: tauri::State<'_, AppState>,
    text: String,
) -> Result<CodexAppServerLabSnapshot, String> {
    let lab = state
        .codex_appserver_lab
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "codex app-server lab is not running".to_string())?;
    send_codex_appserver_lab_turn(&lab, text)?;
    Ok(codex_appserver_lab_snapshot(&lab))
}

#[tauri::command]
fn stop_codex_appserver_lab(
    state: tauri::State<'_, AppState>,
) -> Result<Option<CodexAppServerLabSnapshot>, String> {
    let lab = state.codex_appserver_lab.lock().unwrap().clone();
    if let Some(lab) = lab {
        let _ = lab.child.lock().unwrap().kill();
        lab.running.store(false, Ordering::SeqCst);
        Ok(Some(codex_appserver_lab_snapshot(&lab)))
    } else {
        Ok(None)
    }
}

fn start_codex_appserver_lab_process(cwd: PathBuf) -> Result<Arc<CodexAppServerLab>, String> {
    let mut command = codex_command(vec![
        "app-server".to_string(),
        "--listen".to_string(),
        "stdio://".to_string(),
    ]);
    command
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command
        .spawn()
        .map_err(|err| format!("failed to spawn codex app-server: {err}"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "codex app-server stdin unavailable".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "codex app-server stdout unavailable".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "codex app-server stderr unavailable".to_string())?;
    let running = Arc::new(AtomicBool::new(true));
    let lab = Arc::new(CodexAppServerLab {
        session_id: Mutex::new(None),
        thread_id: Mutex::new(None),
        cwd,
        started_at_ms: now_ms(),
        pid: child.id(),
        stdin: Mutex::new(stdin),
        child: Mutex::new(child),
        running: Arc::clone(&running),
        pending: Mutex::new(HashMap::new()),
        events: Mutex::new(VecDeque::new()),
        next_id: Mutex::new(1),
    });

    start_codex_appserver_stdout_reader(Arc::clone(&lab), stdout);
    start_codex_appserver_stderr_reader(Arc::clone(&lab), stderr);
    if let Err(err) = initialize_codex_appserver_lab(&lab) {
        let _ = lab.child.lock().unwrap().kill();
        lab.running.store(false, Ordering::SeqCst);
        return Err(err);
    }
    Ok(lab)
}

fn initialize_codex_appserver_lab(lab: &Arc<CodexAppServerLab>) -> Result<(), String> {
    codex_appserver_request(
        lab,
        "initialize",
        json!({
            "clientInfo": {
                "name": "task-board",
                "title": "Task Board Codex App Server Lab",
                "version": env!("CARGO_PKG_VERSION")
            },
            "capabilities": { "experimentalApi": true }
        }),
        Duration::from_secs(30),
    )?;
    codex_appserver_notify(lab, "initialized", Value::Null)?;
    let result = codex_appserver_request(
        lab,
        "thread/start",
        json!({
            "model": "gpt-5.5",
            "modelProvider": null,
            "profile": null,
            "cwd": lab.cwd.display().to_string(),
            "approvalPolicy": "never",
            "sandbox": "danger-full-access",
            "config": null,
            "baseInstructions": null,
            "developerInstructions": null,
            "compactPrompt": null,
            "includeApplyPatchTool": null,
            "experimentalRawEvents": false
        }),
        Duration::from_secs(30),
    )?;
    update_lab_thread_from_value(lab, &result);
    push_codex_appserver_lab_event(
        lab,
        json!({ "type": "lab_ready", "text": "codex app-server ready" }),
    );
    Ok(())
}

fn send_codex_appserver_lab_turn(lab: &Arc<CodexAppServerLab>, text: String) -> Result<(), String> {
    let thread_id = lab
        .thread_id
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "codex app-server thread is not ready".to_string())?;
    push_codex_appserver_lab_event(lab, json!({ "type": "user_message", "text": text }));
    codex_appserver_request(
        lab,
        "turn/start",
        json!({
            "threadId": thread_id,
            "input": [{ "type": "text", "text": text }],
            "cwd": lab.cwd.display().to_string(),
            "approvalPolicy": "never",
            "sandboxPolicy": { "type": "dangerFullAccess" },
            "model": "gpt-5.5",
            "effort": "medium"
        }),
        Duration::from_secs(30),
    )?;
    Ok(())
}

fn start_codex_appserver_stdout_reader(
    lab: Arc<CodexAppServerLab>,
    stdout: impl std::io::Read + Send + 'static,
) {
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(|line| line.ok()) {
            handle_codex_appserver_line(&lab, &line);
        }
        lab.running.store(false, Ordering::SeqCst);
        push_codex_appserver_lab_event(
            &lab,
            json!({ "type": "lab_exit", "text": "codex app-server stdout closed" }),
        );
    });
}

fn start_codex_appserver_stderr_reader(
    lab: Arc<CodexAppServerLab>,
    stderr: impl std::io::Read + Send + 'static,
) {
    std::thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(|line| line.ok()) {
            push_codex_appserver_lab_event(&lab, json!({ "type": "stderr", "text": line }));
        }
    });
}

fn handle_codex_appserver_line(lab: &Arc<CodexAppServerLab>, line: &str) {
    let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
        push_codex_appserver_lab_event(lab, json!({ "type": "raw", "text": line }));
        return;
    };
    if let Some(id) = value.get("id").and_then(Value::as_u64) {
        if value.get("method").is_some() {
            handle_codex_appserver_request(lab, id, &value);
            return;
        }
        let result = if let Some(error) = value.get("error") {
            Err(error.to_string())
        } else {
            Ok(value.get("result").cloned().unwrap_or(Value::Null))
        };
        if let Some(sender) = lab.pending.lock().unwrap().remove(&id) {
            let _ = sender.send(result);
        }
        return;
    }
    let method = value.get("method").and_then(Value::as_str).unwrap_or("");
    if method == "codex/event" || method.starts_with("codex/event/") {
        if let Some(msg) = value.get("params").and_then(|params| params.get("msg")) {
            update_lab_thread_from_value(lab, msg);
            push_codex_appserver_lab_event(lab, msg.clone());
            return;
        }
    }
    update_lab_thread_from_value(lab, &value);
    push_codex_appserver_lab_event(lab, value);
}

fn handle_codex_appserver_request(lab: &Arc<CodexAppServerLab>, id: u64, value: &Value) {
    let method = value.get("method").and_then(Value::as_str).unwrap_or("");
    let result =
        if method == "item/commandExecution/requestApproval" || method == "execCommandApproval" {
            json!({ "decision": "denied" })
        } else if method == "item/fileChange/requestApproval" || method == "applyPatchApproval" {
            json!({ "decision": "denied" })
        } else if method == "mcpServer/elicitation/request" {
            json!({ "action": "decline", "content": null, "_meta": null })
        } else {
            json!({})
        };
    let _ =
        codex_appserver_write_json(lab, json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    push_codex_appserver_lab_event(lab, value.clone());
}

fn codex_appserver_request(
    lab: &Arc<CodexAppServerLab>,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, String> {
    let id = {
        let mut next_id = lab.next_id.lock().unwrap();
        let id = *next_id;
        *next_id += 1;
        id
    };
    let (tx, rx) = mpsc::channel();
    lab.pending.lock().unwrap().insert(id, tx);
    if let Err(err) = codex_appserver_write_json(
        lab,
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
    ) {
        lab.pending.lock().unwrap().remove(&id);
        return Err(err);
    }
    match rx.recv_timeout(timeout) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(err),
        Err(_) => {
            lab.pending.lock().unwrap().remove(&id);
            Err(format!("{method} timed out"))
        }
    }
}

fn codex_appserver_notify(
    lab: &Arc<CodexAppServerLab>,
    method: &str,
    params: Value,
) -> Result<(), String> {
    codex_appserver_write_json(
        lab,
        json!({ "jsonrpc": "2.0", "method": method, "params": params }),
    )
}

fn codex_appserver_write_json(lab: &Arc<CodexAppServerLab>, value: Value) -> Result<(), String> {
    let mut stdin = lab.stdin.lock().unwrap();
    writeln!(
        stdin,
        "{}",
        serde_json::to_string(&value).map_err(|err| err.to_string())?
    )
    .map_err(|err| format!("failed to write codex app-server JSON: {err}"))?;
    stdin
        .flush()
        .map_err(|err| format!("failed to flush codex app-server stdin: {err}"))
}

fn push_codex_appserver_lab_event(lab: &Arc<CodexAppServerLab>, value: Value) {
    let mut events = lab.events.lock().unwrap();
    events.push_back(value);
    while events.len() > 300 {
        events.pop_front();
    }
}

fn update_lab_thread_from_value(lab: &Arc<CodexAppServerLab>, value: &Value) {
    let thread = value
        .get("thread")
        .or_else(|| value.get("params").and_then(|params| params.get("thread")));
    if let Some(thread) = thread {
        if let Some(thread_id) = thread
            .get("id")
            .or_else(|| thread.get("sessionId"))
            .and_then(Value::as_str)
        {
            *lab.thread_id.lock().unwrap() = Some(thread_id.to_string());
            *lab.session_id.lock().unwrap() = Some(thread_id.to_string());
        }
    }
}

fn codex_appserver_lab_snapshot(lab: &Arc<CodexAppServerLab>) -> CodexAppServerLabSnapshot {
    let events = lab.events.lock().unwrap();
    let skip = events.len().saturating_sub(120);
    CodexAppServerLabSnapshot {
        session_id: lab.session_id.lock().unwrap().clone(),
        cwd: lab.cwd.display().to_string(),
        pid: lab.pid,
        running: lab.running.load(Ordering::SeqCst),
        started_at_ms: lab.started_at_ms,
        event_count: events.len(),
        events: events
            .iter()
            .skip(skip)
            .map(render_codex_appserver_lab_event)
            .collect(),
    }
}

fn render_codex_appserver_lab_event(event: &Value) -> String {
    let event_type = event
        .get("type")
        .or_else(|| event.get("method"))
        .and_then(Value::as_str)
        .unwrap_or("event");
    let label = codex_lab_event_label(event_type);
    let text = event
        .get("text")
        .or_else(|| event.get("message"))
        .or_else(|| event.get("content"))
        .or_else(|| event.get("delta"))
        .or_else(|| event.get("summary"))
        .or_else(|| event.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if !text.is_empty() {
        return format!("{label}: {text}");
    }
    if let Some(status) = event
        .get("status")
        .or_else(|| event.get("params").and_then(|params| params.get("status")))
        .and_then(Value::as_str)
    {
        return format!("{label}: {status}");
    }
    if let Some(path) = event.get("path").and_then(Value::as_str) {
        return format!("{label}: {path}");
    }
    if let Some(command) = event
        .get("command")
        .or_else(|| event.get("cmd"))
        .and_then(Value::as_str)
    {
        return format!("{label}: {command}");
    }
    if let Some(thread) = event
        .get("thread")
        .or_else(|| event.get("params").and_then(|params| params.get("thread")))
        .and_then(Value::as_object)
    {
        let id = thread
            .get("id")
            .or_else(|| thread.get("sessionId"))
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let cwd = thread.get("cwd").and_then(Value::as_str).unwrap_or("");
        return if cwd.is_empty() {
            format!("{label}: {id}")
        } else {
            format!("{label}: {id} ({cwd})")
        };
    }
    if let Some(item) = event.get("item").and_then(Value::as_object) {
        if let Some(name) = item
            .get("name")
            .or_else(|| item.get("title"))
            .or_else(|| item.get("type"))
            .and_then(Value::as_str)
        {
            return format!("{label}: {name}");
        }
    }
    label.to_string()
}

fn codex_lab_event_label(event_type: &str) -> &'static str {
    match event_type {
        "lab_ready" => "System",
        "lab_exit" => "System",
        "stderr" => "Stderr",
        "raw" => "Output",
        "thread/started" | "thread_started" => "Session",
        "deprecationNotice" => "Notice",
        "remoteControl/status/changed" => "Remote control",
        "task_started" => "Status",
        "task_complete" => "Status",
        "turn_aborted" => "Status",
        "agent_reasoning" | "agent_reasoning_delta" => "Reasoning",
        "agent_reasoning_done" => "Reasoning",
        "agent_message" | "agent_message_delta" => "Assistant",
        "user_message" => "User",
        "exec_command_begin" | "exec_command_started" | "exec_command" => "Command",
        "exec_command_output" | "exec_command_output_delta" => "Command output",
        "exec_command_end" | "exec_command_completed" => "Command",
        "patch_apply_begin" | "patch_apply_started" => "Patch",
        "patch_apply_end" | "patch_apply_completed" => "Patch",
        "item/commandExecution/requestApproval" | "execCommandApproval" => "Approval",
        "item/fileChange/requestApproval" | "applyPatchApproval" => "Approval",
        "mcpServer/elicitation/request" => "Prompt",
        _ => "Event",
    }
}

#[tauri::command]
fn resume_codex_session(session_id: String) -> Result<ResumeResult, String> {
    if !valid_codex_session_id(&session_id) {
        return Err("invalid codex session id".to_string());
    }
    let ecodex = workspace_path(ECODEX_PATH);
    if !ecodex.exists() {
        return Err(format!(
            "ecodex executable does not exist: {}",
            ecodex.display()
        ));
    }
    let mut command = Command::new("powershell");
    command.arg("-NoProfile").arg("-Command").arg(format!(
        "Start-Process -FilePath '{}' -ArgumentList @('--','resume','{}','--yolo')",
        powershell_single_quote(&ecodex.display().to_string()),
        powershell_single_quote(&session_id)
    ));
    command
        .spawn()
        .map_err(|err| format!("failed to start ecodex resume: {err}"))?;

    Ok(ResumeResult {
        pane_id: session_id.clone(),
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

#[tauri::command]
fn delete_task(task_id: i64) -> Result<DeleteTaskResult, String> {
    let script_path = workspace_path(TASKTODO_PATH);
    let output = Command::new("python")
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .arg(&script_path)
        .arg("delete")
        .arg(task_id.to_string())
        .arg("--force")
        .output()
        .map_err(|err| format!("failed to run tasktodo.py delete: {err}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!(
            "tasktodo.py delete exited with {}: {}",
            output.status,
            if stderr.is_empty() {
                "no stderr"
            } else {
                &stderr
            }
        ));
    }

    Ok(DeleteTaskResult { deleted: true })
}

#[tauri::command]
fn start_worktree_launch(
    state: tauri::State<'_, AppState>,
    target: String,
    create_worktree: bool,
    start_ecodex: bool,
    app_server: bool,
) -> Result<WorktreeJobSnapshot, String> {
    validate_worktree_target(&target)?;

    let work_dir = projects_root().join(&target);
    let job_id = format!("worktree-{}", now_ms());
    let snapshot = WorktreeJobSnapshot {
        job_id: job_id.clone(),
        target: target.clone(),
        work_dir: work_dir.display().to_string(),
        create_worktree,
        start_ecodex,
        app_server,
        status: WorktreeJobStatus::Running,
        message: "准备中".to_string(),
        log: Vec::new(),
        result: None,
    };

    {
        let mut jobs = state.worktree_jobs.lock().unwrap();
        jobs.insert(
            job_id.clone(),
            WorktreeJob {
                snapshot: snapshot.clone(),
            },
        );
    }

    let jobs = Arc::clone(&state.worktree_jobs);
    std::thread::spawn(move || {
        run_worktree_job(
            jobs,
            job_id,
            target,
            create_worktree,
            start_ecodex,
            app_server,
        );
    });

    Ok(snapshot)
}

#[tauri::command]
fn get_worktree_launch_job(
    state: tauri::State<'_, AppState>,
    job_id: String,
) -> Result<WorktreeJobSnapshot, String> {
    let jobs = state.worktree_jobs.lock().unwrap();
    jobs.get(&job_id)
        .map(|job| job.snapshot.clone())
        .ok_or_else(|| format!("unknown worktree launch job: {job_id}"))
}

fn run_worktree_job(
    jobs: Arc<Mutex<HashMap<String, WorktreeJob>>>,
    job_id: String,
    target: String,
    create_worktree: bool,
    start_ecodex: bool,
    app_server: bool,
) {
    let work_dir = projects_root().join(&target);
    if create_worktree {
        set_worktree_job_message(&jobs, &job_id, "正在创建 worktree");
        let add_script = workspace_path(GIT_TOOLS_ADD_PATH);
        if !add_script.exists() {
            fail_worktree_job(
                &jobs,
                &job_id,
                format!("git_tools add.py does not exist: {}", add_script.display()),
            );
            return;
        }

        let mut child = match Command::new("python")
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .arg(&add_script)
            .arg(&target)
            .arg("-y")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(err) => {
                fail_worktree_job(
                    &jobs,
                    &job_id,
                    format!("failed to run git_tools add.py: {err}"),
                );
                return;
            }
        };

        let mut readers = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            readers.push(spawn_worktree_log_reader(
                Arc::clone(&jobs),
                job_id.clone(),
                stdout,
            ));
        }
        if let Some(stderr) = child.stderr.take() {
            readers.push(spawn_worktree_log_reader(
                Arc::clone(&jobs),
                job_id.clone(),
                stderr,
            ));
        }

        match child.wait() {
            Ok(status) if status.success() => {
                set_worktree_job_message(&jobs, &job_id, "worktree 创建完成");
            }
            Ok(status) => {
                for reader in readers {
                    let _ = reader.join();
                }
                fail_worktree_job(
                    &jobs,
                    &job_id,
                    format!("git_tools add.py exited with {status}"),
                );
                return;
            }
            Err(err) => {
                for reader in readers {
                    let _ = reader.join();
                }
                fail_worktree_job(
                    &jobs,
                    &job_id,
                    format!("failed to wait git_tools add.py: {err}"),
                );
                return;
            }
        }

        for reader in readers {
            let _ = reader.join();
        }
    } else if !work_dir.is_dir() {
        fail_worktree_job(
            &jobs,
            &job_id,
            format!("work directory does not exist: {}", work_dir.display()),
        );
        return;
    }

    if start_ecodex {
        set_worktree_job_message(&jobs, &job_id, "正在启动 ecodex");
        if let Err(err) = start_ecodex_process(&work_dir, app_server) {
            fail_worktree_job(&jobs, &job_id, err);
            return;
        }
    }

    complete_worktree_job(
        &jobs,
        &job_id,
        WorktreeLaunchResult {
            target,
            work_dir: work_dir.display().to_string(),
            created_worktree: create_worktree,
            started: start_ecodex,
            app_server,
        },
    );
}

#[tauri::command]
fn launch_worktree_ecodex(
    target: String,
    create_worktree: bool,
) -> Result<WorktreeLaunchResult, String> {
    validate_worktree_target(&target)?;
    let work_dir = projects_root().join(&target);
    if create_worktree {
        run_add_worktree_blocking(&target)?;
    } else if !work_dir.is_dir() {
        return Err(format!(
            "work directory does not exist: {}",
            work_dir.display()
        ));
    }
    start_ecodex_process(&work_dir, false)?;
    Ok(WorktreeLaunchResult {
        target,
        work_dir: work_dir.display().to_string(),
        created_worktree: create_worktree,
        started: true,
        app_server: false,
    })
}

fn validate_worktree_target(target: &str) -> Result<(), String> {
    if !ALLOWED_WORKTREES.contains(&target) {
        return Err(format!(
            "invalid worktree target {target}; allowed: {}",
            ALLOWED_WORKTREES.join(", ")
        ));
    }
    Ok(())
}

fn run_add_worktree_blocking(target: &str) -> Result<(), String> {
    let add_script = workspace_path(GIT_TOOLS_ADD_PATH);
    if !add_script.exists() {
        return Err(format!(
            "git_tools add.py does not exist: {}",
            add_script.display()
        ));
    }

    let output = Command::new("python")
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .arg(&add_script)
        .arg(target)
        .arg("-y")
        .output()
        .map_err(|err| format!("failed to run git_tools add.py: {err}"))?;

    if !output.status.success() {
        return Err(format!(
            "git_tools add.py exited with {}: {}",
            output.status,
            command_output_summary(&output.stdout, &output.stderr)
        ));
    }
    Ok(())
}

fn start_ecodex_process(work_dir: &Path, app_server: bool) -> Result<(), String> {
    let ecodex = workspace_path(ECODEX_PATH);
    if !ecodex.exists() {
        return Err(format!(
            "ecodex executable does not exist: {}",
            ecodex.display()
        ));
    }

    let script = if app_server {
        format!(
            "Start-Process -FilePath '{}' -ArgumentList @('app-server','--cwd','{}') -WorkingDirectory '{}' -WindowStyle Hidden",
            powershell_single_quote(&ecodex.display().to_string()),
            powershell_single_quote(&work_dir.display().to_string()),
            powershell_single_quote(&work_dir.display().to_string())
        )
    } else {
        format!(
            "Start-Process -FilePath '{}' -ArgumentList @('--yolo') -WorkingDirectory '{}'",
            powershell_single_quote(&ecodex.display().to_string()),
            powershell_single_quote(&work_dir.display().to_string())
        )
    };
    let mut command = Command::new("powershell");
    command.arg("-NoProfile").arg("-Command").arg(script);
    command
        .spawn()
        .map_err(|err| format!("failed to start ecodex: {err}"))?;
    Ok(())
}

fn spawn_worktree_log_reader<R>(
    jobs: Arc<Mutex<HashMap<String, WorktreeJob>>>,
    job_id: String,
    reader: R,
) -> std::thread::JoinHandle<()>
where
    R: std::io::Read + Send + 'static,
{
    std::thread::spawn(move || {
        let reader = BufReader::new(reader);
        for line in reader.lines().map_while(|line| line.ok()) {
            push_worktree_job_log(&jobs, &job_id, line);
        }
    })
}

fn set_worktree_job_message(
    jobs: &Arc<Mutex<HashMap<String, WorktreeJob>>>,
    job_id: &str,
    message: impl Into<String>,
) {
    if let Some(job) = jobs.lock().unwrap().get_mut(job_id) {
        job.snapshot.message = message.into();
    }
}

fn push_worktree_job_log(
    jobs: &Arc<Mutex<HashMap<String, WorktreeJob>>>,
    job_id: &str,
    line: String,
) {
    if let Some(job) = jobs.lock().unwrap().get_mut(job_id) {
        job.snapshot.message = line.clone();
        job.snapshot.log.push(line);
        if job.snapshot.log.len() > 200 {
            job.snapshot.log.remove(0);
        }
    }
}

fn fail_worktree_job(
    jobs: &Arc<Mutex<HashMap<String, WorktreeJob>>>,
    job_id: &str,
    message: impl Into<String>,
) {
    if let Some(job) = jobs.lock().unwrap().get_mut(job_id) {
        job.snapshot.status = WorktreeJobStatus::Failed;
        job.snapshot.message = message.into();
    }
}

fn complete_worktree_job(
    jobs: &Arc<Mutex<HashMap<String, WorktreeJob>>>,
    job_id: &str,
    result: WorktreeLaunchResult,
) {
    if let Some(job) = jobs.lock().unwrap().get_mut(job_id) {
        job.snapshot.status = WorktreeJobStatus::Succeeded;
        job.snapshot.message = if result.started {
            "ecodex 已启动".to_string()
        } else {
            "完成，未启动 ecodex".to_string()
        };
        job.snapshot.result = Some(result);
    }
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
            if stderr.is_empty() {
                "no stderr"
            } else {
                &stderr
            }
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
    let request = json!({ "type": "list" });
    let mut sessions: Vec<EcodexSession> = load_direct_ecodex_sessions();
    match ecodex_request::<Vec<EcodexSession>>(&request) {
        Ok(mut pty_sessions) => sessions.append(&mut pty_sessions),
        Err(err) if sessions.is_empty() => {
            return Err(format!("failed to query ecodex sessions: {err}"));
        }
        Err(_) => {}
    }
    dedupe_ecodex_sessions(&mut sessions);

    let mut agents = Vec::with_capacity(sessions.len());
    for session in sessions {
        let mode = session.mode.unwrap_or(EcodexMode::Pty);
        let can_tail = mode == EcodexMode::Pty || mode == EcodexMode::AppServer;
        let app_events = if mode == EcodexMode::AppServer {
            load_ecodex_events(&session, 80).ok()
        } else {
            None
        };
        let raw_text = if mode == EcodexMode::Pty {
            load_ecodex_tail(&session.session_id, 8000).ok()
        } else if let Some(events) = app_events.as_ref() {
            Some(render_app_server_events(&events.events))
        } else {
            None
        };
        let snapshot_text = raw_text.as_deref().map(strip_ansi);
        let (status, source) = if mode == EcodexMode::AppServer {
            classify_app_server_agent(&session, app_events.as_ref())
        } else {
            classify_ecodex_agent(&session, snapshot_text.as_deref())
        };
        let label = match mode {
            EcodexMode::Direct => "direct",
            EcodexMode::Pty => "pty",
            EcodexMode::AppServer => "app-server",
        };

        agents.push(AgentPane {
            pane_id: session.session_id.clone(),
            window_id: i64::from(session.pid.unwrap_or_default()),
            tab_id: 0,
            title: format!("ecodex {label} {}", session.session_id),
            display_title: Some(format!("ecodex {label} {}", short_id(&session.session_id))),
            codex_session_id: Some(session.session_id),
            aliases: session.aliases,
            cwd: session.cwd,
            is_active: session.running,
            is_working: status == AgentStatus::Working,
            is_confirm: status == AgentStatus::Approval,
            status,
            status_source: source,
            last_text: snapshot_text,
            can_tail,
            can_send: mode == EcodexMode::Pty || mode == EcodexMode::AppServer,
        });
    }

    Ok(agents)
}

fn load_direct_ecodex_sessions() -> Vec<EcodexSession> {
    let path = ecodex_registry_path();
    let Ok(text) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    serde_json::from_str::<EcodexDirectRegistry>(&text)
        .map(|registry| registry.sessions)
        .unwrap_or_default()
}

fn ecodex_registry_path() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".ecodex")
        .join("sessions.json")
}

fn dedupe_ecodex_sessions(sessions: &mut Vec<EcodexSession>) {
    let mut seen = std::collections::HashSet::new();
    sessions.retain(|session| {
        let key = session
            .pid
            .map(|pid| format!("pid:{pid}"))
            .unwrap_or_else(|| format!("id:{}", session.session_id));
        seen.insert(key)
    });
}

fn is_ecodex_unavailable_error(value: &str) -> bool {
    value.contains("failed to connect ecodex")
        || value.contains("os error 10061")
        || value.contains("actively refused")
        || value.contains("积极拒绝")
}

fn load_ecodex_tail(session_id: &str, bytes: usize) -> Result<String, String> {
    let request = json!({
        "type": "tail",
        "sessionId": session_id,
        "bytes": bytes,
    });
    let tail: EcodexTail = ecodex_request(&request)?;
    Ok(tail.text)
}

fn load_ecodex_snapshot(
    session_id: &str,
    bytes: usize,
    event_limit: usize,
) -> Result<String, String> {
    if let Some(session) = find_registry_session(session_id) {
        if session.mode == Some(EcodexMode::AppServer) {
            return load_ecodex_events_text(&session, event_limit.max(20));
        }
    }
    load_ecodex_tail(session_id, bytes)
}

fn load_ecodex_events_text(session: &EcodexSession, limit: usize) -> Result<String, String> {
    let events = load_ecodex_events(session, limit)?;
    Ok(render_app_server_events(&events.events))
}

fn load_ecodex_events(session: &EcodexSession, limit: usize) -> Result<EcodexEvents, String> {
    let request = json!({
        "type": "events",
        "sessionId": session.session_id,
        "limit": limit,
    });
    if let Some(addr) = session.control_addr.as_deref() {
        ecodex_request_to_addr(addr, &request)
    } else {
        ecodex_request(&request)
    }
}

fn find_registry_session(session_id: &str) -> Option<EcodexSession> {
    load_direct_ecodex_sessions().into_iter().find(|session| {
        session.session_id == session_id || session.aliases.iter().any(|alias| alias == session_id)
    })
}

fn render_app_server_events(events: &[Value]) -> String {
    events
        .iter()
        .map(render_app_server_event)
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_app_server_event(event: &Value) -> String {
    let event_type = event
        .get("type")
        .or_else(|| event.get("method"))
        .and_then(Value::as_str)
        .unwrap_or("event");
    let text = event
        .get("text")
        .or_else(|| event.get("message"))
        .or_else(|| event.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if text.is_empty() {
        format!(
            "[{event_type}] {}",
            serde_json::to_string(event).unwrap_or_else(|_| "{}".to_string())
        )
    } else {
        format!("[{event_type}] {text}")
    }
}

fn ecodex_request<T>(request_body: &Value) -> Result<T, String>
where
    T: for<'de> Deserialize<'de>,
{
    ecodex_request_to_addr(&format!("{ECODEX_HOST}:{ECODEX_PORT}"), request_body)
}

fn ecodex_request_to_addr<T>(addr: &str, request_body: &Value) -> Result<T, String>
where
    T: for<'de> Deserialize<'de>,
{
    let mut stream = TcpStream::connect(addr)
        .map_err(|err| format!("failed to connect ecodex at {addr}: {err}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(4)))
        .map_err(|err| format!("failed to set read timeout: {err}"))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(4)))
        .map_err(|err| format!("failed to set write timeout: {err}"))?;

    let request = format!("{}\n", request_body);
    stream
        .write_all(request.as_bytes())
        .map_err(|err| format!("failed to write ecodex request: {err}"))?;

    let mut response = String::new();
    BufReader::new(stream)
        .read_line(&mut response)
        .map_err(|err| format!("failed to read ecodex response: {err}"))?;
    let envelope: EcodexEnvelope<T> = serde_json::from_str(response.trim())
        .map_err(|err| format!("failed to parse ecodex JSON: {err}"))?;
    if !envelope.ok {
        return Err(format!(
            "ecodex returned ok=false: {}",
            envelope
                .error
                .map(|value| value.to_string())
                .unwrap_or_else(|| "unknown error".to_string())
        ));
    }
    envelope
        .data
        .ok_or_else(|| "ecodex response did not include data".to_string())
}

fn merge_tasks(tasks: Vec<TaskTodoItem>, agents: &[AgentPane]) -> Vec<DashboardTask> {
    let mut by_session: HashMap<String, &AgentPane> = HashMap::new();
    for pane in agents {
        if let Some(id) = pane.codex_session_id.as_ref() {
            by_session.insert(id.clone(), pane);
        }
        for alias in &pane.aliases {
            by_session.insert(alias.clone(), pane);
        }
    }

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
                can_tail: matched.is_some_and(|pane| pane.can_tail),
                can_send: matched.is_some_and(|pane| pane.can_send),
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

fn classify_ecodex_agent(session: &EcodexSession, text: Option<&str>) -> (AgentStatus, String) {
    if !session.running {
        return (AgentStatus::IdleOrDone, "ecodex process exited".to_string());
    }
    if session.mode == Some(EcodexMode::Direct) {
        return (
            AgentStatus::Unknown,
            "ecodex direct running; status from history only".to_string(),
        );
    }

    let haystack = text.unwrap_or("");
    let lower = haystack.to_lowercase();
    if [
        "do you trust",
        "press enter to continue",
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
        return (AgentStatus::Approval, "ecodex terminal text".to_string());
    }

    if ["working", "thinking", "running", "executing", "tool"]
        .iter()
        .any(|marker| lower.contains(marker))
        || [
            "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏", "◐", "◓", "◑", "◒",
        ]
        .iter()
        .any(|frame| haystack.contains(frame))
    {
        return (AgentStatus::Working, "ecodex terminal text".to_string());
    }

    (AgentStatus::IdleOrDone, "ecodex running idle".to_string())
}

fn classify_app_server_agent(
    session: &EcodexSession,
    events: Option<&EcodexEvents>,
) -> (AgentStatus, String) {
    if !session.running {
        return (
            AgentStatus::IdleOrDone,
            "ecodex app-server exited".to_string(),
        );
    }
    let Some(events) = events else {
        return (
            AgentStatus::Unknown,
            "ecodex app-server events unavailable".to_string(),
        );
    };
    for event in events.events.iter().rev() {
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
        if matches!(
            event_type,
            "turn_aborted" | "task_complete" | "agent_reasoning_done" | "agent_message"
        ) {
            return (
                AgentStatus::IdleOrDone,
                "ecodex app-server event".to_string(),
            );
        }
        if matches!(
            event_type,
            "task_started" | "agent_reasoning" | "agent_reasoning_delta" | "agent_message_delta"
        ) {
            return (AgentStatus::Working, "ecodex app-server event".to_string());
        }
        let text = event
            .get("text")
            .or_else(|| event.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if text.contains("approval") || text.contains("confirm") {
            return (AgentStatus::Approval, "ecodex app-server event".to_string());
        }
    }
    (
        AgentStatus::IdleOrDone,
        "ecodex app-server idle".to_string(),
    )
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
        return Err(format!(
            "Codex sessions root does not exist: {}",
            root.display()
        ));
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

fn collect_session_matches(
    root: &Path,
    session_id: &str,
    matches: &mut Vec<PathBuf>,
) -> Result<(), String> {
    for entry in
        fs::read_dir(root).map_err(|err| format!("failed to read {}: {err}", root.display()))?
    {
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
    let file = fs::File::open(path).map_err(|err| {
        format!(
            "failed to open Codex session file {}: {err}",
            path.display()
        )
    })?;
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

fn strip_ansi(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = String::with_capacity(value.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == 0x1b {
            index += 1;
            if index >= bytes.len() {
                break;
            }
            match bytes[index] {
                b'[' => {
                    index += 1;
                    while index < bytes.len() {
                        let byte = bytes[index];
                        index += 1;
                        if (0x40..=0x7e).contains(&byte) {
                            break;
                        }
                    }
                }
                b']' => {
                    index += 1;
                    while index < bytes.len() {
                        if bytes[index] == 0x07 {
                            index += 1;
                            break;
                        }
                        if bytes[index] == 0x1b && bytes.get(index + 1) == Some(&b'\\') {
                            index += 2;
                            break;
                        }
                        index += 1;
                    }
                }
                _ => index += 1,
            }
            continue;
        }

        if let Some(ch) = value[index..].chars().next() {
            if ch != '\u{0}' {
                output.push(ch);
            }
            index += ch.len_utf8();
        } else {
            break;
        }
    }
    output
}

fn short_id(value: &str) -> String {
    if value.len() <= 8 {
        value.to_string()
    } else {
        value[value.len() - 8..].to_string()
    }
}

fn powershell_single_quote(value: &str) -> String {
    value.replace('\'', "''")
}

fn workspace_path(relative: &str) -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir.join("..").join(relative)
}

fn codex_command(args: Vec<String>) -> Command {
    #[cfg(windows)]
    {
        let codex_cmd = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|path| path.join("npm").join("codex.cmd"))
            .filter(|path| path.exists());
        if let Some(codex_cmd) = codex_cmd {
            let mut command = Command::new("cmd.exe");
            command.arg("/d").arg("/c").arg(codex_cmd);
            for arg in args {
                command.arg(arg);
            }
            return command;
        }
    }

    let mut command = Command::new("codex");
    for arg in args {
        command.arg(arg);
    }
    command
}

fn projects_root() -> PathBuf {
    PathBuf::from(r"C:\projects")
}

fn command_output_summary(stdout: &[u8], stderr: &[u8]) -> String {
    let mut parts = Vec::new();
    let out = decode_tasktodo_stdout(stdout).trim().to_string();
    let err = decode_tasktodo_stdout(stderr).trim().to_string();
    if !out.is_empty() {
        parts.push(format!("stdout: {out}"));
    }
    if !err.is_empty() {
        parts.push(format!("stderr: {err}"));
    }
    if parts.is_empty() {
        "no output".to_string()
    } else {
        parts.join(" | ")
    }
}

fn now_rfc3339ish() -> String {
    let output = Command::new("powershell")
        .arg("-NoProfile")
        .arg("-Command")
        .arg("(Get-Date).ToString('o')")
        .output();
    match output {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }
        _ => "unknown".to_string(),
    }
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default()
}

#[cfg(not(mobile))]
struct BackendProcess {
    child: Mutex<Option<Child>>,
}

#[cfg(not(mobile))]
impl Drop for BackendProcess {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            if let Some(mut child) = child.take() {
                let _ = child.kill();
            }
        }
    }
}

#[cfg(not(mobile))]
fn backend_is_ready(addr: &str) -> bool {
    let Ok(addr) = addr.parse::<SocketAddr>() else {
        return false;
    };
    let connect_addr = if addr.ip().is_unspecified() {
        SocketAddr::from(([127, 0, 0, 1], addr.port()))
    } else {
        addr
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&connect_addr, Duration::from_millis(250)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    if stream
        .write_all(b"GET /api/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut response = String::new();
    BufReader::new(stream).read_line(&mut response).is_ok()
        && response.starts_with("HTTP/1.1 200")
}

#[cfg(not(mobile))]
fn start_task_board_backend() -> Option<BackendProcess> {
    if TASK_BOARD_BACKEND_ADDRS
        .iter()
        .any(|addr| backend_is_ready(addr))
    {
        return None;
    }
    let addr = TASK_BOARD_BACKEND_ADDRS
        .iter()
        .find(|addr| {
            let Some(socket) = addr.parse::<SocketAddr>().ok() else {
                return false;
            };
            let connect_addr = if socket.ip().is_unspecified() {
                SocketAddr::from(([127, 0, 0, 1], socket.port()))
            } else {
                socket
            };
            TcpStream::connect_timeout(&connect_addr, Duration::from_millis(100)).is_err()
        })
        .copied()
        .unwrap_or(TASK_BOARD_BACKEND_ADDRS[0]);

    let tauri_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let Some(repo_dir) = tauri_dir.parent() else {
        eprintln!("failed to resolve task_board repo dir");
        return None;
    };
    let backend_dir = repo_dir.join("backend");
    let backend_exe = backend_dir
        .join("target")
        .join("debug")
        .join("task-board-backend.exe");
    let mut command = if backend_exe.exists() {
        Command::new(backend_exe)
    } else {
        let mut command = Command::new("cargo");
        command
            .arg("run")
            .arg("--manifest-path")
            .arg(backend_dir.join("Cargo.toml"));
        command
    };
    command
        .current_dir(&backend_dir)
        .env("TASK_BOARD_ADDR", addr)
        .env("TASK_BOARD_DATA_DIR", backend_dir.join("data"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }

    match command.spawn() {
        Ok(child) => Some(BackendProcess {
            child: Mutex::new(Some(child)),
        }),
        Err(err) => {
            eprintln!("failed to start task-board-backend: {err}");
            None
        }
    }
}

#[tauri::command]
fn open_codex_resume_cmd(work_dir: String, session_id: String) -> Result<(), String> {
    let work_dir = PathBuf::from(work_dir);
    if !work_dir.is_dir() {
        return Err(format!("workDir does not exist: {}", work_dir.display()));
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x00000010;

        Command::new("cmd.exe")
            .arg("/d")
            .arg("/k")
            .arg("codex")
            .arg("--yolo")
            .arg("resume")
            .arg(&session_id)
            .current_dir(&work_dir)
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
            .map_err(|err| {
                format!(
                    "failed to open cmd for codex session {session_id} in {}: {err}",
                    work_dir.display()
                )
            })?;
    }

    #[cfg(not(windows))]
    {
        Command::new("sh")
            .arg("-lc")
            .arg(format!("codex --yolo resume '{}'", session_id.replace('\'', "'\\''")))
            .current_dir(&work_dir)
            .spawn()
            .map_err(|err| {
                format!(
                    "failed to open shell for codex session {session_id} in {}: {err}",
                    work_dir.display()
                )
            })?;
    }

    Ok(())
}

#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("only http and https URLs can be opened".to_string());
    }

    #[cfg(windows)]
    {
        Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("Start-Process {}", powershell_single_quote(trimmed)),
            ])
            .spawn()
            .map_err(|err| format!("failed to open external URL: {err}"))?;
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(trimmed)
            .spawn()
            .map_err(|err| format!("failed to open external URL: {err}"))?;
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(trimmed)
            .spawn()
            .map_err(|err| format!("failed to open external URL: {err}"))?;
    }

    Ok(())
}

#[tauri::command]
fn open_work_dir(work_dir: String) -> Result<(), String> {
    let work_dir = PathBuf::from(work_dir);
    if !work_dir.is_dir() {
        return Err(format!("workDir does not exist: {}", work_dir.display()));
    }

    #[cfg(windows)]
    {
        Command::new("explorer.exe")
            .arg(&work_dir)
            .spawn()
            .map_err(|err| format!("failed to open workDir {}: {err}", work_dir.display()))?;
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(&work_dir)
            .spawn()
            .map_err(|err| format!("failed to open workDir {}: {err}", work_dir.display()))?;
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(&work_dir)
            .spawn()
            .map_err(|err| format!("failed to open workDir {}: {err}", work_dir.display()))?;
    }

    Ok(())
}

#[tauri::command]
fn save_temp_attachment(file_name: String, bytes: Vec<u8>) -> Result<String, String> {
    const MAX_ATTACHMENT_BYTES: usize = 50 * 1024 * 1024;
    if bytes.is_empty() {
        return Err("attachment is empty".to_string());
    }
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(format!(
            "attachment is too large: {} bytes, max {MAX_ATTACHMENT_BYTES}",
            bytes.len()
        ));
    }

    let dir = std::env::temp_dir().join("task-board-attachments");
    fs::create_dir_all(&dir)
        .map_err(|err| format!("failed to create attachment temp dir {}: {err}", dir.display()))?;
    let safe_name = sanitize_attachment_file_name(&file_name);
    let path = dir.join(format!("{}-{safe_name}", now_ms()));
    fs::write(&path, bytes)
        .map_err(|err| format!("failed to write temp attachment {}: {err}", path.display()))?;
    Ok(path.display().to_string())
}

fn sanitize_attachment_file_name(value: &str) -> String {
    let name = Path::new(value)
        .file_name()
        .and_then(|item| item.to_str())
        .unwrap_or("attachment.bin");
    let sanitized = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    let trimmed = sanitized.trim_matches('.').trim_matches('_');
    if trimmed.is_empty() {
        "attachment.bin".to_string()
    } else {
        trimmed.chars().take(120).collect()
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::default())
        .setup(|_app| {
            #[cfg(not(mobile))]
            if let Some(backend) = start_task_board_backend() {
                _app.manage(backend);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            load_dashboard,
            get_pane_snapshot,
            send_pane_text,
            get_codex_session_history,
            resume_codex_session,
            delete_task,
            start_codex_appserver_lab,
            get_codex_appserver_lab,
            send_codex_appserver_lab_message,
            stop_codex_appserver_lab,
            open_codex_resume_cmd,
            open_external_url,
            open_work_dir,
            save_temp_attachment,
            launch_worktree_ecodex,
            start_worktree_launch,
            get_worktree_launch_job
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
        assert_eq!(
            task.session_id.as_deref(),
            Some("019e5f1f-ddd7-7481-b6f8-ffe56e338cfa")
        );
        assert_eq!(task.work_dir.as_deref(), Some("C:/projects/mgame"));

        let serialized = serde_json::to_value(task).expect("task should serialize");
        assert!(serialized.get("sessionId").is_some());
        assert!(serialized.get("session_id").is_none());
    }

    #[test]
    fn decodes_tasktodo_gbk_stdout() {
        let (bytes, _, _) = encoding_rs::GBK.encode(r#"[{"id":29,"brief":"待合并任务","status":"待合并","detail_link":null,"assignee":"codex","session_id":null,"work_dir":"C:/projects/mgame3","git_branch":null,"start_time":null,"end_time":null,"updated_at":"2026-05-28T03:00:18+00:00"}]"#);
        let decoded = decode_tasktodo_stdout(&bytes);
        let tasks: Vec<TaskTodoItem> =
            serde_json::from_str(&decoded).expect("gbk tasktodo JSON should parse");
        assert_eq!(tasks[0].status, "待合并");
    }
}
