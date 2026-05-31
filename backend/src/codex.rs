use crate::sessions;
use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    io::BufRead,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::broadcast;

pub struct CodexAppServer {
    session_id: Mutex<Option<String>>,
    active_session_id: Mutex<Option<String>>,
    thread_id: Mutex<Option<String>>,
    active_turn_id: Mutex<Option<String>>,
    active_turn_started_at: Mutex<Option<std::time::Instant>>,
    cwd: PathBuf,
    pid: u32,
    stdin: Mutex<ChildStdin>,
    child: Mutex<Child>,
    running: Arc<AtomicBool>,
    pending: Mutex<HashMap<u64, mpsc::Sender<Result<Value, String>>>>,
    events: Mutex<VecDeque<Value>>,
    event_tx: broadcast::Sender<()>,
    next_id: Mutex<u64>,
    resume_session_id: Option<String>,
    resume_session_path: Option<PathBuf>,
    model: Mutex<String>,
    effort: Mutex<String>,
}

impl CodexAppServer {
    pub async fn start(
        cwd: PathBuf,
        resume_session_id: Option<String>,
        resume_session_path: Option<PathBuf>,
        model: String,
        effort: String,
    ) -> Result<Arc<Self>> {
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
            .context("failed to spawn codex app-server")?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("codex app-server stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("codex app-server stdout unavailable"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow!("codex app-server stderr unavailable"))?;
        let (event_tx, _) = broadcast::channel(64);

        let server = Arc::new(Self {
            session_id: Mutex::new(resume_session_id.clone()),
            active_session_id: Mutex::new(None),
            thread_id: Mutex::new(None),
            active_turn_id: Mutex::new(None),
            active_turn_started_at: Mutex::new(None),
            cwd,
            pid: child.id(),
            stdin: Mutex::new(stdin),
            child: Mutex::new(child),
            running: Arc::new(AtomicBool::new(true)),
            pending: Mutex::new(HashMap::new()),
            events: Mutex::new(VecDeque::new()),
            event_tx,
            next_id: Mutex::new(1),
            resume_session_id,
            resume_session_path,
            model: Mutex::new(normalize_model(model)),
            effort: Mutex::new(normalize_effort(effort)),
        });

        start_stdout_reader(Arc::clone(&server), stdout);
        start_stderr_reader(Arc::clone(&server), stderr);
        server.initialize()?;
        Ok(server)
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn cwd(&self) -> String {
        self.cwd.display().to_string()
    }

    pub fn session_id(&self) -> Option<String> {
        self.session_id.lock().unwrap().clone()
    }

    pub fn active_session_id(&self) -> Option<String> {
        self.active_session_id.lock().unwrap().clone()
    }

    pub fn model(&self) -> String {
        self.model.lock().unwrap().clone()
    }

    pub fn set_model(&self, model: String) {
        *self.model.lock().unwrap() = normalize_model(model);
    }

    pub fn effort(&self) -> String {
        self.effort.lock().unwrap().clone()
    }

    pub fn set_effort(&self, effort: String) {
        *self.effort.lock().unwrap() = normalize_effort(effort);
    }

    pub fn working_since_ms(&self) -> Option<u128> {
        self.active_turn_started_at
            .lock()
            .unwrap()
            .map(|started_at| started_at.elapsed().as_millis())
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn events(&self, limit: usize) -> Vec<String> {
        let events = self.events.lock().unwrap();
        let skip = events.len().saturating_sub(limit);
        events
            .iter()
            .skip(skip)
            .filter_map(render_event)
            .collect::<Vec<_>>()
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<()> {
        self.event_tx.subscribe()
    }

    pub fn stop(&self) {
        let _ = self.child.lock().unwrap().kill();
        self.running.store(false, Ordering::SeqCst);
    }

    pub fn send_user_message(&self, text: String) -> Result<()> {
        let thread_id = self
            .thread_id
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| anyhow!("codex app-server thread is not ready"))?;
        self.push_event(json!({ "type": "user_message", "text": text }));
        let model = self.model();
        let effort = self.effort();
        let result = self.request(
            "turn/start",
            json!({
                "threadId": thread_id,
                "input": [{ "type": "text", "text": text }],
                "cwd": self.cwd.display().to_string(),
                "approvalPolicy": "never",
                "sandboxPolicy": { "type": "dangerFullAccess" },
                "model": model,
                "effort": effort
            }),
            Duration::from_secs(30),
        )?;
        self.update_turn_from_value(&result);
        Ok(())
    }

    pub fn interrupt_turn(&self) -> Result<()> {
        let thread_id = self
            .thread_id
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| anyhow!("codex app-server thread is not ready"))?;
        let turn_id = self
            .active_turn_id
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| anyhow!("codex app-server is not working"))?;
        self.request(
            "turn/interrupt",
            json!({
                "threadId": thread_id,
                "turnId": turn_id,
            }),
            Duration::from_secs(10),
        )?;
        self.push_event(json!({ "type": "turn_aborted", "text": "interrupted by user" }));
        self.clear_active_turn();
        Ok(())
    }

    fn initialize(&self) -> Result<()> {
        self.request(
            "initialize",
            json!({
                "clientInfo": {
                    "name": "task-board-backend",
                    "title": "Task Board Backend",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "capabilities": { "experimentalApi": true }
            }),
            Duration::from_secs(30),
        )?;
        self.notify("initialized", Value::Null)?;
        let resume_file = self.resolve_resume_file()?;
        if resume_file.is_none() {
            *self.session_id.lock().unwrap() = None;
        }
        let result = self.request(
            "thread/start",
            build_thread_start_params(&self.cwd, &self.model(), resume_file.as_deref()),
            Duration::from_secs(30),
        )?;
        self.update_thread_from_value(&result);
        self.push_event(json!({ "type": "backend_ready", "text": "worker ready" }));
        Ok(())
    }

    fn resolve_resume_file(&self) -> Result<Option<PathBuf>> {
        if let Some(path) = self.resume_session_path.as_ref() {
            if path.is_file() {
                return Ok(Some(path.clone()));
            }
            self.push_event(json!({
                "type": "backend_ready",
                "text": format!("resume file path not found: {}", path.display())
            }));
        }
        let Some(session_id) = self.resume_session_id.as_deref() else {
            return Ok(None);
        };
        let path = sessions::find_session_file(session_id)?;
        if path.is_none() {
            self.push_event(json!({
                "type": "backend_ready",
                "text": format!("resume file not found for {session_id}; starting a new Codex thread")
            }));
        }
        Ok(path)
    }

    fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = {
            let mut next_id = self.next_id.lock().unwrap();
            let id = *next_id;
            *next_id += 1;
            id
        };
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(id, tx);
        if let Err(err) = self.write_json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        })) {
            self.pending.lock().unwrap().remove(&id);
            return Err(err);
        }
        match rx.recv_timeout(timeout) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(err)) => Err(anyhow!(err)),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(anyhow!("{method} timed out"))
            }
        }
    }

    fn notify(&self, method: &str, params: Value) -> Result<()> {
        self.write_json(json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        }))
    }

    fn write_json(&self, value: Value) -> Result<()> {
        let mut stdin = self.stdin.lock().unwrap();
        use std::io::Write;
        writeln!(stdin, "{}", serde_json::to_string(&value)?)?;
        stdin.flush()?;
        Ok(())
    }

    fn handle_line(&self, line: &str) {
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            self.push_event(json!({ "type": "raw", "text": line }));
            return;
        };
        if let Some(id) = value.get("id").and_then(Value::as_u64) {
            if value.get("method").is_some() {
                self.handle_request(id, &value);
                return;
            }
            let result = if let Some(error) = value.get("error") {
                Err(error.to_string())
            } else {
                Ok(value.get("result").cloned().unwrap_or(Value::Null))
            };
            if let Some(sender) = self.pending.lock().unwrap().remove(&id) {
                let _ = sender.send(result);
            }
            return;
        }
        let method = value.get("method").and_then(Value::as_str).unwrap_or("");
        if method == "codex/event" || method.starts_with("codex/event/") {
            if let Some(msg) = value.get("params").and_then(|params| params.get("msg")) {
                self.update_thread_from_value(msg);
                self.update_turn_from_value(msg);
                self.push_event(msg.clone());
                return;
            }
        }
        self.update_thread_from_value(&value);
        self.update_turn_from_value(&value);
        self.push_event(value);
    }

    fn handle_request(&self, id: u64, value: &Value) {
        let method = value.get("method").and_then(Value::as_str).unwrap_or("");
        let result = if method == "item/commandExecution/requestApproval"
            || method == "execCommandApproval"
        {
            json!({ "decision": "denied" })
        } else if method == "item/fileChange/requestApproval" || method == "applyPatchApproval" {
            json!({ "decision": "denied" })
        } else if method == "mcpServer/elicitation/request" {
            json!({ "action": "decline", "content": null, "_meta": null })
        } else {
            json!({})
        };
        let _ = self.write_json(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
        self.push_event(value.clone());
    }

    fn update_thread_from_value(&self, value: &Value) {
        let thread = value
            .get("thread")
            .or_else(|| value.get("params").and_then(|params| params.get("thread")));
        if let Some(thread) = thread {
            if let Some(id) = thread
                .get("id")
                .or_else(|| thread.get("sessionId"))
                .and_then(Value::as_str)
            {
                *self.thread_id.lock().unwrap() = Some(id.to_string());
                *self.active_session_id.lock().unwrap() = Some(id.to_string());
                let mut session_id = self.session_id.lock().unwrap();
                if session_id.is_none() {
                    *session_id = Some(id.to_string());
                }
            }
        }
    }

    fn update_turn_from_value(&self, value: &Value) {
        let turn = value
            .get("turn")
            .or_else(|| value.get("params").and_then(|params| params.get("turn")));
        if let Some(turn) = turn {
            let status = turn.get("status").and_then(Value::as_str);
            if let Some(id) = turn.get("id").and_then(Value::as_str) {
                match status {
                    Some("running") | Some("inProgress") | Some("pending") | None => {
                        *self.active_turn_id.lock().unwrap() = Some(id.to_string());
                        let mut started_at = self.active_turn_started_at.lock().unwrap();
                        if started_at.is_none() {
                            *started_at = Some(std::time::Instant::now());
                        }
                    }
                    Some("completed") | Some("failed") | Some("cancelled") | Some("canceled")
                    | Some("interrupted") => self.clear_active_turn(),
                    _ => {}
                }
            }
        }

        match value.get("type").and_then(Value::as_str) {
            Some("task_started") => {
                let mut started_at = self.active_turn_started_at.lock().unwrap();
                if started_at.is_none() {
                    *started_at = Some(std::time::Instant::now());
                }
            }
            Some("task_complete") | Some("turn_aborted") => self.clear_active_turn(),
            _ => {}
        }
    }

    fn clear_active_turn(&self) {
        *self.active_turn_id.lock().unwrap() = None;
        *self.active_turn_started_at.lock().unwrap() = None;
    }

    fn push_event(&self, value: Value) {
        let mut events = self.events.lock().unwrap();
        events.push_back(value);
        while events.len() > 500 {
            events.pop_front();
        }
        let _ = self.event_tx.send(());
    }
}

fn start_stdout_reader(server: Arc<CodexAppServer>, stdout: impl std::io::Read + Send + 'static) {
    std::thread::spawn(move || {
        let reader = std::io::BufReader::new(stdout);
        for line in reader.lines().map_while(|line| line.ok()) {
            server.handle_line(&line);
        }
        server.running.store(false, Ordering::SeqCst);
        server.push_event(json!({ "type": "backend_exit", "text": "codex stdout closed" }));
    });
}

fn start_stderr_reader(server: Arc<CodexAppServer>, stderr: impl std::io::Read + Send + 'static) {
    std::thread::spawn(move || {
        let reader = std::io::BufReader::new(stderr);
        for line in reader.lines().map_while(|line| line.ok()) {
            server.push_event(json!({ "type": "stderr", "text": line }));
        }
    });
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

fn build_thread_start_params(cwd: &Path, model: &str, resume_file: Option<&Path>) -> Value {
    let mut config = serde_json::Map::new();
    if let Some(resume_file) = resume_file {
        config.insert(
            "experimental_resume".to_string(),
            Value::String(resume_file.display().to_string()),
        );
    }

    json!({
        "model": model,
        "modelProvider": null,
        "profile": null,
        "cwd": cwd.display().to_string(),
        "approvalPolicy": "never",
        "sandbox": "danger-full-access",
        "config": if config.is_empty() { Value::Null } else { Value::Object(config) },
        "baseInstructions": null,
        "developerInstructions": null,
        "compactPrompt": null,
        "includeApplyPatchTool": null,
        "experimentalRawEvents": false
    })
}

fn normalize_model(model: String) -> String {
    let model = model.trim();
    if model.is_empty() {
        "gpt-5.5".to_string()
    } else {
        model.to_string()
    }
}

fn normalize_effort(effort: String) -> String {
    match effort.trim() {
        "medium" | "high" | "xhigh" => effort.trim().to_string(),
        _ => "high".to_string(),
    }
}

pub fn render_event(event: &Value) -> Option<String> {
    let event_type = event
        .get("type")
        .or_else(|| event.get("method"))
        .and_then(Value::as_str)
        .unwrap_or("event");
    let label = match event_type {
        "backend_ready" | "backend_exit" | "stderr" => Some("System"),
        "thread/started" | "thread_started" => Some("Session"),
        "task_started" | "task_complete" | "turn_aborted" => Some("Status"),
        "agent_reasoning" => Some("Reasoning"),
        "agent_message" => Some("Assistant"),
        "user_message" => Some("User"),
        "exec_command_begin" | "exec_command_started" | "exec_command" => Some("Command"),
        "exec_command_output" | "exec_command_output_delta" => Some("Command output"),
        "exec_command_end" | "exec_command_completed" => Some("Command"),
        "exec_approval_request"
        | "apply_patch_approval_request"
        | "item/commandExecution/requestApproval"
        | "item/fileChange/requestApproval" => Some("Approval"),
        "agent_message_delta" | "agent_reasoning_delta" | "agent_reasoning_section_break" => None,
        "token_count" | "turn_diff" | "patch_apply_begin" | "patch_apply_end" => None,
        _ => None,
    };

    let text = event_text(event);
    match (label, text.as_deref()) {
        (Some("Session"), None) => Some("Session: started".to_string()),
        (Some("Status"), None) => Some(format!("Status: {}", status_text(event_type))),
        (Some(label), Some(text)) => Some(format!("{label}: {text}")),
        (Some(label), None) => Some(label.to_string()),
        (None, Some(text)) => Some(text.to_string()),
        (None, None) => None,
    }
}

fn event_text(event: &Value) -> Option<String> {
    [
        "text", "message", "content", "delta", "summary", "command", "output", "error",
    ]
    .iter()
    .find_map(|field| event.get(*field).and_then(Value::as_str))
    .map(str::trim)
    .filter(|text| !text.is_empty())
    .map(ToString::to_string)
    .or_else(|| {
        event
            .get("message")
            .and_then(|value| value.get("content"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(ToString::to_string)
    })
}

fn status_text(event_type: &str) -> &'static str {
    match event_type {
        "task_started" => "started",
        "task_complete" => "completed",
        "turn_aborted" => "aborted",
        _ => "updated",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hides_internal_events_without_text() {
        assert_eq!(render_event(&json!({ "type": "token_count" })), None);
        assert_eq!(
            render_event(&json!({ "method": "window/logMessage" })),
            None
        );
    }

    #[test]
    fn renders_user_and_assistant_messages() {
        assert_eq!(
            render_event(&json!({ "type": "user_message", "text": "hi" })),
            Some("User: hi".to_string())
        );
        assert_eq!(
            render_event(&json!({ "type": "agent_message", "message": "hello" })),
            Some("Assistant: hello".to_string())
        );
    }

    #[test]
    fn thread_start_params_include_resume_file() {
        let params = build_thread_start_params(
            Path::new("C:\\projects\\mgame"),
            "gpt-5.5",
            Some(Path::new(
                "C:\\Users\\admin\\.codex\\sessions\\session.jsonl",
            )),
        );
        assert_eq!(
            params
                .get("config")
                .and_then(|config| config.get("experimental_resume"))
                .and_then(Value::as_str),
            Some("C:\\Users\\admin\\.codex\\sessions\\session.jsonl")
        );
    }
}
