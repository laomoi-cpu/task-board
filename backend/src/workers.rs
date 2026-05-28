use crate::{
    codex::CodexAppServer,
    sessions,
    task_store::{TaskCreate, TaskPatch, TaskStatus, TaskStore},
    worker_store::{PersistedWorker, WorkerStore},
};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};
use tokio::sync::RwLock;
use uuid::Uuid;

#[derive(Clone)]
pub struct WorkerManager {
    workers: Arc<RwLock<HashMap<String, Arc<Worker>>>>,
    store: Arc<WorkerStore>,
    tasks: Arc<TaskStore>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateWorkerRequest {
    pub name: Option<String>,
    pub work_dir: String,
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendWorkerMessage {
    pub text: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssignTaskRequest {
    pub task_id: Option<i64>,
    pub brief: String,
    pub detail: Option<String>,
    pub create_worktree: bool,
    #[serde(default)]
    pub clear_context: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssignTaskResult {
    pub task_id: i64,
    pub worker_id: String,
    pub sent: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenCmdResult {
    pub session_id: String,
    pub work_dir: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerSnapshot {
    pub id: String,
    pub name: String,
    pub work_dir: String,
    pub session_id: Option<String>,
    pub pid: u32,
    pub running: bool,
    pub status: WorkerStatus,
    pub assigned_task_ids: Vec<i64>,
    pub recent_events: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerStatus {
    Working,
    Attention,
    Idle,
    Offline,
}

pub struct Worker {
    id: String,
    name: String,
    assigned_task_ids: RwLock<Vec<i64>>,
    codex: Arc<CodexAppServer>,
}

impl WorkerManager {
    pub async fn open(store_path: PathBuf, tasks: Arc<TaskStore>) -> Result<Self> {
        let manager = Self {
            workers: Arc::new(RwLock::new(HashMap::new())),
            store: Arc::new(WorkerStore::open(store_path)?),
            tasks,
        };
        manager.restore().await?;
        Ok(manager)
    }

    pub async fn list(&self) -> Vec<WorkerSnapshot> {
        let workers = self.workers.read().await;
        workers.values().map(|worker| worker.snapshot()).collect()
    }

    pub async fn get(&self, id: &str) -> Option<WorkerSnapshot> {
        self.workers
            .read()
            .await
            .get(id)
            .map(|worker| worker.snapshot())
    }

    pub async fn create(&self, input: CreateWorkerRequest) -> Result<WorkerSnapshot> {
        let work_dir = PathBuf::from(&input.work_dir);
        if !work_dir.is_dir() {
            return Err(anyhow!("workDir does not exist: {}", work_dir.display()));
        }
        let id = Uuid::new_v4().to_string();
        let name = input
            .name
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| short_id(&id));
        let codex = CodexAppServer::start(work_dir, input.session_id).await?;
        let worker = Arc::new(Worker {
            id: id.clone(),
            name,
            assigned_task_ids: RwLock::new(Vec::new()),
            codex,
        });
        let snapshot = worker.snapshot();
        self.store.upsert(&PersistedWorker {
            id: snapshot.id.clone(),
            name: snapshot.name.clone(),
            work_dir: snapshot.work_dir.clone(),
            session_id: snapshot.session_id.clone(),
        })?;
        if let Some(session_id) = snapshot.session_id.as_deref() {
            self.attach_existing_tasks_by_session(&id, session_id)?;
        }
        *worker.assigned_task_ids.write().await = self.tasks.active_task_ids_for_worker(&id)?;
        self.workers.write().await.insert(id, worker);
        Ok(snapshot)
    }

    pub async fn stop(&self, id: &str) -> Result<bool> {
        let worker = self.workers.write().await.remove(id);
        if let Some(worker) = worker {
            worker.codex.stop();
            self.store.delete(id)?;
            Ok(true)
        } else {
            self.store.delete(id)
        }
    }

    pub async fn events(&self, id: &str) -> Option<Vec<String>> {
        self.workers
            .read()
            .await
            .get(id)
            .map(|worker| worker.events(300))
    }

    pub async fn send(&self, id: &str, text: String) -> Result<()> {
        let worker = self
            .workers
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("worker {id} not found"))?;
        worker.codex.send_user_message(text)
    }

    pub async fn open_cmd(&self, id: &str) -> Result<OpenCmdResult> {
        let worker = self
            .workers
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("worker {id} not found"))?;
        let session_id = worker
            .codex
            .session_id()
            .ok_or_else(|| anyhow!("worker {id} does not have a Codex session id yet"))?;
        let work_dir = PathBuf::from(worker.codex.cwd());
        open_codex_resume_cmd(&work_dir, &session_id)?;
        Ok(OpenCmdResult {
            session_id,
            work_dir: work_dir.display().to_string(),
        })
    }

    pub async fn assign_task(
        &self,
        worker_id: &str,
        input: AssignTaskRequest,
    ) -> Result<AssignTaskResult> {
        let worker = self
            .workers
            .read()
            .await
            .get(worker_id)
            .cloned()
            .ok_or_else(|| anyhow!("worker {worker_id} not found"))?;
        if input.clear_context {
            return Err(anyhow!(
                "clearContext is reserved for a future new-thread implementation"
            ));
        }
        if input.create_worktree {
            return Err(anyhow!(
                "createWorktree is reserved for a future built-in worktree implementation"
            ));
        }

        let task = if let Some(task_id) = input.task_id {
            self.tasks
                .update(
                    task_id,
                    TaskPatch {
                        brief: Some(input.brief.clone()),
                        status: Some(TaskStatus::InProgress),
                        detail: Some(input.detail.clone()),
                        assignee: Some(Some("codex".to_string())),
                        worker_id: Some(Some(worker_id.to_string())),
                        session_id: Some(worker.codex.session_id()),
                        work_dir: Some(Some(worker.codex.cwd())),
                        git_branch: Some(None),
                        ..TaskPatch::default()
                    },
                )?
                .ok_or_else(|| anyhow!("task {task_id} not found"))?
        } else {
            self.tasks.create(TaskCreate {
                brief: input.brief.clone(),
                status: Some(TaskStatus::InProgress),
                detail: input.detail.clone(),
                assignee: Some("codex".to_string()),
                worker_id: Some(worker_id.to_string()),
                session_id: worker.codex.session_id(),
                work_dir: Some(worker.codex.cwd()),
                git_branch: None,
            })?
        };
        let mut assigned_task_ids = worker.assigned_task_ids.write().await;
        if !assigned_task_ids.contains(&task.id) {
            assigned_task_ids.push(task.id);
        }
        drop(assigned_task_ids);
        let prompt = build_assignment_prompt(&task.brief, input.detail.as_deref(), task.id);
        worker.codex.send_user_message(prompt)?;
        Ok(AssignTaskResult {
            task_id: task.id,
            worker_id: worker_id.to_string(),
            sent: true,
        })
    }

    async fn restore(&self) -> Result<()> {
        let persisted_workers = self.store.list()?;
        for persisted in persisted_workers {
            let work_dir = PathBuf::from(&persisted.work_dir);
            if !work_dir.is_dir() {
                eprintln!(
                    "skipping persisted worker {}: workDir does not exist: {}",
                    persisted.id,
                    work_dir.display()
                );
                continue;
            }
            match CodexAppServer::start(work_dir, persisted.session_id.clone()).await {
                Ok(codex) => {
                    let worker = Arc::new(Worker {
                        id: persisted.id.clone(),
                        name: persisted.name.clone(),
                        assigned_task_ids: RwLock::new(
                            self.tasks.active_task_ids_for_worker(&persisted.id)?,
                        ),
                        codex,
                    });
                    let snapshot = worker.snapshot();
                    self.store.upsert(&PersistedWorker {
                        id: snapshot.id.clone(),
                        name: snapshot.name.clone(),
                        work_dir: snapshot.work_dir.clone(),
                        session_id: snapshot.session_id.clone(),
                    })?;
                    if let Some(session_id) = snapshot.session_id.as_deref() {
                        self.attach_existing_tasks_by_session(&persisted.id, session_id)?;
                    }
                    *worker.assigned_task_ids.write().await =
                        self.tasks.active_task_ids_for_worker(&persisted.id)?;
                    self.workers.write().await.insert(persisted.id, worker);
                }
                Err(err) => {
                    eprintln!("failed to restore worker {}: {err}", persisted.id);
                }
            }
        }
        Ok(())
    }

    pub fn worker_for_session(&self, session_id: &str) -> Result<Option<String>> {
        self.store.worker_for_session(session_id)
    }

    fn attach_existing_tasks_by_session(&self, worker_id: &str, session_id: &str) -> Result<()> {
        if let Some(owner) = self.store.worker_for_session(session_id)? {
            if owner != worker_id {
                return Ok(());
            }
        }
        self.tasks.attach_worker_by_session(session_id, worker_id)?;
        Ok(())
    }
}

impl Worker {
    fn snapshot(&self) -> WorkerSnapshot {
        let recent_events = self.events(20);
        let status = classify_worker_status(self.codex.is_running(), &recent_events);
        let assigned_task_ids = self
            .assigned_task_ids
            .try_read()
            .map(|items| items.clone())
            .unwrap_or_default();
        WorkerSnapshot {
            id: self.id.clone(),
            name: self.name.clone(),
            work_dir: self.codex.cwd(),
            session_id: self.codex.session_id(),
            pid: self.codex.pid(),
            running: self.codex.is_running(),
            status,
            assigned_task_ids,
            recent_events,
        }
    }

    fn events(&self, limit: usize) -> Vec<String> {
        let mut events = self.codex.events(limit);
        if let Some(session_id) = self.codex.session_id() {
            if let Ok(session_events) = sessions::read_session_events(&session_id, limit) {
                if !session_events.is_empty() {
                    events.retain(|event| {
                        !event.starts_with("User: ")
                            && !event.starts_with("Assistant: ")
                            && !event.starts_with("Status: ")
                    });
                }
                events.extend(session_events);
            }
        }
        dedupe_events(events, limit)
    }
}

fn dedupe_events(events: Vec<String>, limit: usize) -> Vec<String> {
    let mut deduped = Vec::new();
    for event in events {
        if deduped.last() != Some(&event) {
            deduped.push(event);
        }
    }
    let skip = deduped.len().saturating_sub(limit);
    deduped.into_iter().skip(skip).collect()
}

fn build_assignment_prompt(brief: &str, detail: Option<&str>, task_id: i64) -> String {
    let api_base = task_api_base_url();
    format!(
        r#"你现在接到一个新任务。

任务 ID: {task_id}
任务摘要:
{brief}

详细需求:
{detail}

要求:
1. 这个任务已经由 Task Board backend 注册为 进行中，不要调用外部 tasktodo。
2. 可以使用 Task Board HTTP API 更新任务状态和详情。
   - 查询接口说明: GET {api_base}/api/task-api
   - 查看任务: GET {api_base}/api/tasks/{task_id}
   - 更新任务: PATCH {api_base}/api/tasks/{task_id}
   - 示例: Invoke-RestMethod -Method Patch -Uri "{api_base}/api/tasks/{task_id}" -ContentType "application/json" -Body '{{"status":"待合并"}}'
   - 示例: Invoke-RestMethod -Method Patch -Uri "{api_base}/api/tasks/{task_id}" -ContentType "application/json" -Body '{{"status":"计划待确认","detail":"这里写计划"}}'
3. 如果需要计划，请先把任务状态更新为 计划待确认，并在回复里说明等待用户确认。
4. 不要自行把任务设为 已完成，只有用户明确要求时才允许。
5. 完成开发和自测后，把任务状态更新为 待合并，并在回复里说明验证结果。
6. 所有改动保持在当前工作目录内。
"#,
        detail = detail.unwrap_or("-")
    )
}

fn task_api_base_url() -> String {
    let addr = std::env::var("TASK_BOARD_ADDR").unwrap_or_else(|_| "127.0.0.1:8788".to_string());
    format!("http://{addr}")
}

fn classify_worker_status(running: bool, events: &[String]) -> WorkerStatus {
    if !running {
        return WorkerStatus::Offline;
    }

    let mut turn_running = false;
    let mut needs_attention = false;
    for event in events {
        if event == "Status: started" {
            turn_running = true;
            needs_attention = false;
        } else if event == "Status: completed" {
            turn_running = false;
            needs_attention = false;
        } else if event == "Status: aborted" || event.starts_with("Approval:") {
            turn_running = false;
            needs_attention = true;
        }
    }

    if needs_attention {
        WorkerStatus::Attention
    } else if turn_running {
        WorkerStatus::Working
    } else {
        WorkerStatus::Idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_status_tracks_structured_turn_events() {
        let events = vec![
            "System: worker ready".to_string(),
            "Status: started".to_string(),
        ];
        assert!(matches!(
            classify_worker_status(true, &events),
            WorkerStatus::Working
        ));

        let events = vec![
            "Status: started".to_string(),
            "Assistant: done".to_string(),
            "Status: completed".to_string(),
        ];
        assert!(matches!(
            classify_worker_status(true, &events),
            WorkerStatus::Idle
        ));
    }

    #[test]
    fn worker_status_marks_aborted_or_approval_as_attention() {
        assert!(matches!(
            classify_worker_status(true, &["Status: aborted".to_string()]),
            WorkerStatus::Attention
        ));
        assert!(matches!(
            classify_worker_status(true, &["Approval: command".to_string()]),
            WorkerStatus::Attention
        ));
    }
}

fn short_id(value: &str) -> String {
    if value.len() <= 8 {
        value.to_string()
    } else {
        value[value.len() - 8..].to_string()
    }
}

fn open_codex_resume_cmd(work_dir: &Path, session_id: &str) -> Result<()> {
    if !work_dir.is_dir() {
        return Err(anyhow!("workDir does not exist: {}", work_dir.display()));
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
            .arg(session_id)
            .current_dir(work_dir)
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
            .with_context(|| {
                format!(
                    "failed to open cmd for codex session {session_id} in {}",
                    work_dir.display()
                )
            })?;
    }

    #[cfg(not(windows))]
    {
        Command::new("sh")
            .arg("-lc")
            .arg(format!("codex --yolo resume {}", shell_escape(session_id)))
            .current_dir(work_dir)
            .spawn()
            .with_context(|| {
                format!(
                    "failed to open shell for codex session {session_id} in {}",
                    work_dir.display()
                )
            })?;
    }

    Ok(())
}

#[cfg(not(windows))]
fn shell_escape(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}
