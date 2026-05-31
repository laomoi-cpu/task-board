use crate::{
    codex::CodexAppServer,
    sessions,
    task_store::{Task, TaskCreate, TaskPatch, TaskStatus, TaskStore},
    worker_store::{PersistedWorker, WorkerStore},
};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex as StdMutex, RwLock as StdRwLock,
    },
};
use tokio::sync::RwLock;
use tokio::sync::broadcast;
use uuid::Uuid;

const TASKTODO_SKILL_BOOTSTRAP_PROMPT: &str =
    "请使用 skill tasktodo 处理后续任务状态更新和任务记录。";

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
    pub session_path: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendWorkerMessage {
    pub text: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetWorkerModelRequest {
    pub model: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetWorkerEffortRequest {
    pub effort: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetWorkerNameRequest {
    pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeWorkerSessionRequest {
    pub session_id: String,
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

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferTaskRequest {
    pub worker_id: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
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
pub struct WorkerTaskHistoryItem {
    pub id: i64,
    pub brief: String,
    pub status: TaskStatus,
    pub detail: Option<String>,
    pub worker_id: Option<String>,
    pub session_id: Option<String>,
    pub work_dir: Option<String>,
    pub updated_at: String,
    pub linked_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerSnapshot {
    pub id: String,
    pub name: String,
    pub work_dir: String,
    pub session_id: Option<String>,
    pub active_session_id: Option<String>,
    pub session_path: Option<String>,
    pub model: String,
    pub effort: String,
    pub pid: u32,
    pub running: bool,
    pub working_since_ms: Option<u128>,
    pub status: WorkerStatus,
    pub assigned_task_ids: Vec<i64>,
    pub recent_events: Vec<String>,
    pub queued_messages: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerStatus {
    Working,
    Attention,
    Idle,
    Offline,
}

pub struct Worker {
    id: String,
    name: StdRwLock<String>,
    assigned_task_ids: RwLock<Vec<i64>>,
    session_path: StdRwLock<Option<String>>,
    codex: StdRwLock<Arc<CodexAppServer>>,
    queued_messages: StdMutex<VecDeque<String>>,
    queue_flushing: AtomicBool,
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

    pub async fn ensure_snapshot(&self, id: &str) -> Result<WorkerSnapshot> {
        Ok(self.ensure_worker_running(id).await?.snapshot())
    }

    async fn ensure_worker_running(&self, id: &str) -> Result<Arc<Worker>> {
        if let Some(worker) = self.workers.read().await.get(id).cloned() {
            if worker.codex().is_running() {
                return Ok(worker);
            }
            self.resume_existing_worker(&worker).await?;
            return Ok(worker);
        }

        let persisted = self
            .store
            .get(id)?
            .ok_or_else(|| anyhow!("worker {id} not found"))?;
        let worker = self.start_persisted_worker(persisted).await?;
        self.workers
            .write()
            .await
            .insert(worker.id.clone(), Arc::clone(&worker));
        Ok(worker)
    }

    async fn resume_existing_worker(&self, worker: &Arc<Worker>) -> Result<()> {
        let persisted = self.store.get(&worker.id)?;
        let current = worker.codex();
        let work_dir = persisted
            .as_ref()
            .map(|item| PathBuf::from(&item.work_dir))
            .unwrap_or_else(|| PathBuf::from(current.cwd()));
        let session_id = persisted
            .as_ref()
            .and_then(|item| item.session_id.clone())
            .or_else(|| current.session_id());
        let session_path = persisted
            .as_ref()
            .and_then(|item| item.session_path.clone())
            .or_else(|| worker.session_path.read().unwrap().clone());
        let model = persisted
            .as_ref()
            .map(|item| item.model.clone())
            .unwrap_or_else(|| current.model());
        let effort = persisted
            .as_ref()
            .map(|item| item.effort.clone())
            .unwrap_or_else(|| current.effort());
        current.stop();
        drop(current);

        let codex = CodexAppServer::start(
            work_dir,
            session_id,
            session_path.as_ref().map(PathBuf::from),
            model,
            effort,
        )
        .await?;
        {
            let mut handle = worker.codex.write().unwrap();
            *handle = codex;
        }
        *worker.session_path.write().unwrap() = session_path;
        let snapshot = worker.snapshot();
        self.persist_snapshot(&snapshot)?;
        if let Some(session_id) = snapshot.session_id.as_deref() {
            self.attach_existing_tasks_by_session(&worker.id, session_id)?;
        }
        *worker.assigned_task_ids.write().await =
            self.tasks.active_task_ids_for_worker(&worker.id)?;
        Ok(())
    }

    async fn start_persisted_worker(&self, persisted: PersistedWorker) -> Result<Arc<Worker>> {
        let work_dir = PathBuf::from(&persisted.work_dir);
        if !work_dir.is_dir() {
            return Err(anyhow!(
                "worker {} workDir does not exist: {}",
                persisted.id,
                work_dir.display()
            ));
        }
        let codex = CodexAppServer::start(
            work_dir,
            persisted.session_id.clone(),
            persisted.session_path.as_ref().map(PathBuf::from),
            persisted.model.clone(),
            persisted.effort.clone(),
        )
        .await?;
        let worker = Arc::new(Worker {
            id: persisted.id,
            name: StdRwLock::new(persisted.name),
            assigned_task_ids: RwLock::new(Vec::new()),
            session_path: StdRwLock::new(persisted.session_path),
            codex: StdRwLock::new(codex),
            queued_messages: StdMutex::new(VecDeque::new()),
            queue_flushing: AtomicBool::new(false),
        });
        let snapshot = worker.snapshot();
        self.persist_snapshot(&snapshot)?;
        if let Some(session_id) = snapshot.session_id.as_deref() {
            self.attach_existing_tasks_by_session(&worker.id, session_id)?;
        }
        *worker.assigned_task_ids.write().await =
            self.tasks.active_task_ids_for_worker(&worker.id)?;
        Ok(worker)
    }

    fn persist_snapshot(&self, snapshot: &WorkerSnapshot) -> Result<()> {
        self.store.upsert(&PersistedWorker {
            id: snapshot.id.clone(),
            name: snapshot.name.clone(),
            work_dir: snapshot.work_dir.clone(),
            session_id: snapshot.session_id.clone(),
            session_path: snapshot.session_path.clone(),
            model: snapshot.model.clone(),
            effort: snapshot.effort.clone(),
        })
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
        let model = normalize_model(input.model);
        let effort = normalize_effort(input.effort);
        let session_path = input.session_path.filter(|value| !value.trim().is_empty());
        let codex = CodexAppServer::start(
            work_dir,
            input.session_id,
            session_path.as_ref().map(PathBuf::from),
            model.clone(),
            effort.clone(),
        )
        .await?;
        let worker = Arc::new(Worker {
            id: id.clone(),
            name: StdRwLock::new(name),
            assigned_task_ids: RwLock::new(Vec::new()),
            session_path: StdRwLock::new(session_path),
            codex: StdRwLock::new(codex),
            queued_messages: StdMutex::new(VecDeque::new()),
            queue_flushing: AtomicBool::new(false),
        });
        let snapshot = worker.snapshot();
        self.store.upsert(&PersistedWorker {
            id: snapshot.id.clone(),
            name: snapshot.name.clone(),
            work_dir: snapshot.work_dir.clone(),
            session_id: snapshot.session_id.clone(),
            session_path: snapshot.session_path.clone(),
            model: snapshot.model.clone(),
            effort: snapshot.effort.clone(),
        })?;
        if let Some(session_id) = snapshot.session_id.as_deref() {
            self.attach_existing_tasks_by_session(&id, session_id)?;
        }
        *worker.assigned_task_ids.write().await = self.tasks.active_task_ids_for_worker(&id)?;
        worker
            .codex()
            .send_user_message(TASKTODO_SKILL_BOOTSTRAP_PROMPT.to_string())?;
        self.workers.write().await.insert(id, worker);
        Ok(snapshot)
    }

    pub async fn stop(&self, id: &str) -> Result<bool> {
        let worker = self.workers.write().await.remove(id);
        if let Some(worker) = worker {
            worker.codex().stop();
            self.store.delete(id)?;
            Ok(true)
        } else {
            self.store.delete(id)
        }
    }

    pub async fn events(&self, id: &str, limit: usize) -> Option<Vec<String>> {
        self.workers
            .read()
            .await
            .get(id)
            .map(|worker| worker.events(limit))
    }

    pub async fn subscribe_events(&self, id: &str) -> Result<broadcast::Receiver<()>> {
        let worker = self.ensure_worker_running(id).await?;
        Ok(worker.codex().subscribe_events())
    }

    pub async fn send(&self, id: &str, text: String) -> Result<()> {
        let worker = self.ensure_worker_running(id).await?;
        worker.queue_user_message(text).await
    }

    pub async fn interrupt(&self, id: &str) -> Result<WorkerSnapshot> {
        let worker = self
            .workers
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("worker {id} not found"))?;
        worker.codex().interrupt_turn()?;
        Ok(worker.snapshot())
    }

    pub async fn set_model(&self, id: &str, model: String) -> Result<WorkerSnapshot> {
        let worker = self
            .workers
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("worker {id} not found"))?;
        worker.codex().set_model(model);
        let snapshot = worker.snapshot();
        self.store.upsert(&PersistedWorker {
            id: snapshot.id.clone(),
            name: snapshot.name.clone(),
            work_dir: snapshot.work_dir.clone(),
            session_id: snapshot.session_id.clone(),
            session_path: snapshot.session_path.clone(),
            model: snapshot.model.clone(),
            effort: snapshot.effort.clone(),
        })?;
        Ok(snapshot)
    }

    pub async fn set_name(&self, id: &str, name: String) -> Result<WorkerSnapshot> {
        let name = name.trim();
        if name.is_empty() {
            return Err(anyhow!("worker name is required"));
        }
        let worker = self
            .workers
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("worker {id} not found"))?;
        *worker.name.write().unwrap() = name.to_string();
        let snapshot = worker.snapshot();
        self.persist_snapshot(&snapshot)?;
        Ok(snapshot)
    }

    pub async fn set_effort(&self, id: &str, effort: String) -> Result<WorkerSnapshot> {
        let worker = self
            .workers
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("worker {id} not found"))?;
        worker.codex().set_effort(effort);
        let snapshot = worker.snapshot();
        self.store.upsert(&PersistedWorker {
            id: snapshot.id.clone(),
            name: snapshot.name.clone(),
            work_dir: snapshot.work_dir.clone(),
            session_id: snapshot.session_id.clone(),
            session_path: snapshot.session_path.clone(),
            model: snapshot.model.clone(),
            effort: snapshot.effort.clone(),
        })?;
        Ok(snapshot)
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
            .codex()
            .session_id()
            .ok_or_else(|| anyhow!("worker {id} does not have a Codex session id yet"))?;
        let work_dir = PathBuf::from(worker.codex().cwd());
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
        if input.create_worktree {
            return Err(anyhow!(
                "createWorktree must be handled by the async assignment job"
            ));
        }
        if input.clear_context {
            self.ensure_worker_running(worker_id).await?;
            self.restart_worker_new_session(worker_id).await?;
        }
        let worker = self.ensure_worker_running(worker_id).await?;

        let old_task = if let Some(task_id) = input.task_id {
            self.tasks.get(task_id)?
        } else {
            None
        };
        let codex = worker.codex();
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
                        session_id: Some(codex.session_id()),
                        work_dir: Some(Some(codex.cwd())),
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
                session_id: codex.session_id(),
                work_dir: Some(codex.cwd()),
                git_branch: None,
            })?
        };
        self.store
            .record_worker_task(worker_id, task.id, task.session_id.as_deref())?;
        if old_task
            .as_ref()
            .is_some_and(|old| worker_link_changed(old, &task))
        {
            self.tasks.record_worker_event(
                "assign",
                old_task.as_ref(),
                &task,
                input.detail.as_deref(),
            )?;
        }
        let mut assigned_task_ids = worker.assigned_task_ids.write().await;
        if !assigned_task_ids.contains(&task.id) {
            assigned_task_ids.push(task.id);
        }
        drop(assigned_task_ids);
        self.refresh_task_membership(task.id).await?;
        let prompt = build_assignment_prompt(&task.brief, input.detail.as_deref(), task.id);
        codex.send_user_message(prompt)?;
        Ok(AssignTaskResult {
            task_id: task.id,
            worker_id: worker_id.to_string(),
            sent: true,
        })
    }

    pub async fn transfer_task(
        &self,
        task_id: i64,
        input: TransferTaskRequest,
    ) -> Result<AssignTaskResult> {
        let description = input.description.trim();
        if description.is_empty() {
            return Err(anyhow!("transfer description is required"));
        }
        let worker = self.ensure_worker_running(&input.worker_id).await?;
        let old_task = self
            .tasks
            .get(task_id)?
            .ok_or_else(|| anyhow!("task {task_id} not found"))?;
        let codex = worker.codex();
        if classify_worker_status(
            codex.is_running(),
            codex.working_since_ms(),
            &worker.events(20),
        ) != WorkerStatus::Idle
        {
            return Err(anyhow!(
                "worker {} is not idle and cannot receive a transferred task",
                input.worker_id
            ));
        }
        let task = self
            .tasks
            .update(
                task_id,
                TaskPatch {
                    status: Some(TaskStatus::InProgress),
                    assignee: Some(Some("codex".to_string())),
                    worker_id: Some(Some(input.worker_id.clone())),
                    session_id: Some(codex.session_id()),
                    work_dir: Some(Some(codex.cwd())),
                    git_branch: Some(None),
                    ..TaskPatch::default()
                },
            )?
            .ok_or_else(|| anyhow!("task {task_id} not found"))?;
        self.tasks
            .record_worker_event("transfer", Some(&old_task), &task, Some(description))?;
        self.store
            .record_worker_task(&input.worker_id, task.id, task.session_id.as_deref())?;
        self.refresh_task_membership(task.id).await?;
        let prompt = build_transfer_prompt(&task, &old_task, description);
        codex.send_user_message(prompt)?;
        Ok(AssignTaskResult {
            task_id: task.id,
            worker_id: input.worker_id,
            sent: true,
        })
    }

    pub async fn stop_worker_process(&self, id: &str) -> Result<()> {
        let worker = self
            .workers
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("worker {id} not found"))?;
        worker.codex().stop();
        Ok(())
    }

    pub async fn restart_worker_keep_session(&self, id: &str) -> Result<WorkerSnapshot> {
        let worker = if let Some(worker) = self.workers.read().await.get(id).cloned() {
            worker
        } else {
            let persisted = self
                .store
                .get(id)?
                .ok_or_else(|| anyhow!("worker {id} not found"))?;
            let worker = self.start_persisted_worker(persisted).await?;
            self.workers
                .write()
                .await
                .insert(worker.id.clone(), Arc::clone(&worker));
            worker
        };
        self.resume_existing_worker(&worker).await?;
        Ok(worker.snapshot())
    }

    pub async fn restart_worker_new_session(&self, id: &str) -> Result<WorkerSnapshot> {
        let worker = self
            .workers
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("worker {id} not found"))?;
        let current = worker.codex();
        let work_dir = PathBuf::from(current.cwd());
        let model = current.model();
        let effort = current.effort();
        current.stop();
        drop(current);

        let codex = CodexAppServer::start(work_dir, None, None, model, effort).await?;
        {
            let mut handle = worker.codex.write().unwrap();
            *handle = codex;
        }
        *worker.session_path.write().unwrap() = None;
        let snapshot = worker.snapshot();
        self.store.upsert(&PersistedWorker {
            id: snapshot.id.clone(),
            name: snapshot.name.clone(),
            work_dir: snapshot.work_dir.clone(),
            session_id: snapshot.session_id.clone(),
            session_path: snapshot.session_path.clone(),
            model: snapshot.model.clone(),
            effort: snapshot.effort.clone(),
        })?;
        Ok(snapshot)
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
            match CodexAppServer::start(
                work_dir,
                persisted.session_id.clone(),
                persisted.session_path.as_ref().map(PathBuf::from),
                persisted.model.clone(),
                persisted.effort.clone(),
            )
            .await
            {
                Ok(codex) => {
                    let worker = Arc::new(Worker {
                        id: persisted.id.clone(),
                        name: StdRwLock::new(persisted.name.clone()),
                        assigned_task_ids: RwLock::new(
                            self.tasks.active_task_ids_for_worker(&persisted.id)?,
                        ),
                        session_path: StdRwLock::new(persisted.session_path.clone()),
                        codex: StdRwLock::new(codex),
                        queued_messages: StdMutex::new(VecDeque::new()),
                        queue_flushing: AtomicBool::new(false),
                    });
                    let snapshot = worker.snapshot();
                    self.store.upsert(&PersistedWorker {
                        id: snapshot.id.clone(),
                        name: snapshot.name.clone(),
                        work_dir: snapshot.work_dir.clone(),
                        session_id: snapshot.session_id.clone(),
                        session_path: snapshot.session_path.clone(),
                        model: snapshot.model.clone(),
                        effort: snapshot.effort.clone(),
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

    pub async fn task_history(&self, id: &str) -> Result<Vec<WorkerTaskHistoryItem>> {
        if !self.workers.read().await.contains_key(id) {
            return Err(anyhow!("worker {id} not found"));
        }
        self.backfill_worker_task_history(id)?;
        let links = self.store.list_worker_tasks(id)?;
        let current_tasks = self.tasks.tasks_for_worker(id)?;
        let mut items = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for link in links {
            if let Some(task) = self.tasks.get(link.task_id)? {
                seen.insert(task.id);
                items.push(WorkerTaskHistoryItem::from_task(
                    task,
                    link.session_id,
                    Some(link.created_at),
                ));
            }
        }

        for task in current_tasks {
            if seen.insert(task.id) {
                items.push(WorkerTaskHistoryItem::from_task(task, None, None));
            }
        }

        items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(b.id.cmp(&a.id)));
        Ok(items)
    }

    pub async fn resume_session(&self, id: &str, session_id: String) -> Result<WorkerSnapshot> {
        let worker = self
            .workers
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("worker {id} not found"))?;
        let current = worker.codex();
        let work_dir = PathBuf::from(current.cwd());
        let model = current.model();
        let effort = current.effort();
        current.stop();
        drop(current);

        let session_path =
            sessions::find_session_file(&session_id)?.map(|path| path.display().to_string());
        let codex = CodexAppServer::start(
            work_dir,
            Some(session_id),
            session_path.as_ref().map(PathBuf::from),
            model,
            effort,
        )
        .await?;
        {
            let mut handle = worker.codex.write().unwrap();
            *handle = codex;
        }
        *worker.session_path.write().unwrap() = session_path;
        let snapshot = worker.snapshot();
        self.store.upsert(&PersistedWorker {
            id: snapshot.id.clone(),
            name: snapshot.name.clone(),
            work_dir: snapshot.work_dir.clone(),
            session_id: snapshot.session_id.clone(),
            session_path: snapshot.session_path.clone(),
            model: snapshot.model.clone(),
            effort: snapshot.effort.clone(),
        })?;
        if let Some(session_id) = snapshot.session_id.as_deref() {
            self.attach_existing_tasks_by_session(id, session_id)?;
        }
        Ok(snapshot)
    }

    fn attach_existing_tasks_by_session(&self, worker_id: &str, session_id: &str) -> Result<()> {
        if let Some(owner) = self.store.worker_for_session(session_id)? {
            if owner != worker_id {
                return Ok(());
            }
        }
        self.tasks.attach_worker_by_session(session_id, worker_id)?;
        self.backfill_worker_task_history(worker_id)?;
        Ok(())
    }

    fn backfill_worker_task_history(&self, worker_id: &str) -> Result<()> {
        for task in self.tasks.tasks_for_worker(worker_id)? {
            self.store
                .record_worker_task(worker_id, task.id, task.session_id.as_deref())?;
        }
        Ok(())
    }

    pub async fn refresh_task_membership(&self, task_id: i64) -> Result<()> {
        let workers = self.workers.read().await;
        for worker in workers.values() {
            let mut task_ids = worker.assigned_task_ids.write().await;
            let should_have = self
                .tasks
                .active_task_ids_for_worker(&worker.id)?
                .contains(&task_id);
            if should_have {
                if !task_ids.contains(&task_id) {
                    task_ids.push(task_id);
                }
            } else {
                task_ids.retain(|id| *id != task_id);
            }
        }
        Ok(())
    }
}

impl Worker {
    fn codex(&self) -> Arc<CodexAppServer> {
        Arc::clone(&self.codex.read().unwrap())
    }

    fn snapshot(&self) -> WorkerSnapshot {
        let codex = self.codex();
        let session_path = self.session_path.read().unwrap().clone();
        let recent_events = self.events(20);
        let working_since_ms = codex.working_since_ms();
        let status = classify_worker_status(codex.is_running(), working_since_ms, &recent_events);
        let assigned_task_ids = self
            .assigned_task_ids
            .try_read()
            .map(|items| items.clone())
            .unwrap_or_default();
        let queued_messages = self
            .queued_messages
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .collect();
        WorkerSnapshot {
            id: self.id.clone(),
            name: self.name.read().unwrap().clone(),
            work_dir: codex.cwd(),
            session_id: codex.session_id(),
            active_session_id: codex.active_session_id(),
            session_path,
            model: codex.model(),
            effort: codex.effort(),
            pid: codex.pid(),
            running: codex.is_running(),
            working_since_ms,
            status,
            assigned_task_ids,
            recent_events,
            queued_messages,
        }
    }

    async fn queue_user_message(self: &Arc<Self>, text: String) -> Result<()> {
        if text.trim().is_empty() {
            return Ok(());
        }
        self.queued_messages.lock().unwrap().push_back(text);
        self.start_queue_flush();
        Ok(())
    }

    fn start_queue_flush(self: &Arc<Self>) {
        if self.queue_flushing.swap(true, Ordering::SeqCst) {
            return;
        }
        let worker = Arc::clone(self);
        tokio::spawn(async move {
            Arc::clone(&worker).flush_queued_messages().await;
            worker.queue_flushing.store(false, Ordering::SeqCst);
            let should_restart = {
                let queue = worker.queued_messages.lock().unwrap();
                !queue.is_empty() && worker.codex().is_running()
            };
            if should_restart {
                worker.start_queue_flush();
            }
        });
    }

    async fn flush_queued_messages(self: Arc<Self>) {
        loop {
            let codex = self.codex();
            if !codex.is_running() {
                break;
            }
            if codex.working_since_ms().is_some() {
                tokio::time::sleep(std::time::Duration::from_millis(700)).await;
                continue;
            }

            let Some(text) = self.queued_messages.lock().unwrap().pop_front() else {
                break;
            };
            if codex.send_user_message(text.clone()).is_err() {
                self.queued_messages.lock().unwrap().push_front(text);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        }
    }

    fn events(&self, limit: usize) -> Vec<String> {
        let codex = self.codex();
        let mut events = codex.events(limit);
        let session_ids = [codex.session_id(), codex.active_session_id()];
        let mut session_events = Vec::new();
        let mut seen_sessions = std::collections::HashSet::new();
        for session_id in session_ids.into_iter().flatten() {
            if !seen_sessions.insert(session_id.clone()) {
                continue;
            }
            if let Ok(mut next_events) = sessions::read_session_events(&session_id, limit) {
                session_events.append(&mut next_events);
            }
        }
        if !session_events.is_empty() {
            events.retain(|event| {
                !event.starts_with("User: ")
                    && !event.starts_with("Assistant: ")
                    && !event.starts_with("Status: ")
            });
            events.extend(session_events);
        }
        dedupe_events(events, limit)
    }
}

impl WorkerTaskHistoryItem {
    fn from_task(
        task: crate::task_store::Task,
        linked_session_id: Option<String>,
        linked_at: Option<String>,
    ) -> Self {
        Self {
            id: task.id,
            brief: task.brief,
            status: task.status,
            detail: task.detail,
            worker_id: task.worker_id,
            session_id: linked_session_id.or(task.session_id),
            work_dir: task.work_dir,
            updated_at: task.updated_at,
            linked_at,
        }
    }
}

fn dedupe_events(events: Vec<String>, limit: usize) -> Vec<String> {
    let mut deduped = Vec::new();
    for event in events {
        if deduped.last() != Some(&event) {
            deduped.push(event);
        }
    }
    if limit == 0 {
        return deduped;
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
   - 示例: Invoke-RestMethod -Method Patch -Uri "{api_base}/api/tasks/{task_id}" -ContentType "application/json" -Body '{{"status":"待审核"}}'
   - 示例: Invoke-RestMethod -Method Patch -Uri "{api_base}/api/tasks/{task_id}" -ContentType "application/json" -Body '{{"status":"计划待确认","detail":"这里写计划"}}'
3. 如果计划需要用户确认才能继续，把任务状态更新为 计划待确认，并明确告诉用户正在等待确认；同时把详细计划再输出一份更容易人工阅读的 HTML，上传 R2，并把 HTML 链接更新到任务详情里。
4. 如果这次是在 review 已有任务相关代码，不要创建新任务；把当前任务状态更新为 审核中，并把 review 结果写回当前任务。
5. 不要自行把任务设为 已完成，只有用户明确要求时才允许。
6. 实现和自测完成后，把任务状态更新为 待审核，并汇报验证结果。
7. 所有改动保持在当前工作目录内。
"#,
        detail = detail.unwrap_or("-")
    )
}

fn build_transfer_prompt(task: &Task, old_task: &Task, description: &str) -> String {
    let detail = [
        format!("转交说明:\n{description}"),
        format!(
            "任务原工作目录: {}",
            old_task.work_dir.as_deref().unwrap_or("-")
        ),
        format!(
            "任务当前工作目录: {}",
            task.work_dir.as_deref().unwrap_or("-")
        ),
        format!(
            "原 worker: {}",
            old_task.worker_id.as_deref().unwrap_or("-")
        ),
        format!("当前 worker: {}", task.worker_id.as_deref().unwrap_or("-")),
        format!("原任务详情:\n{}", task.detail.as_deref().unwrap_or("-")),
    ]
    .join("\n\n");
    build_assignment_prompt(&task.brief, Some(&detail), task.id)
}

fn worker_link_changed(old_task: &Task, new_task: &Task) -> bool {
    old_task.worker_id != new_task.worker_id
        || old_task.session_id != new_task.session_id
        || old_task.work_dir != new_task.work_dir
}

fn task_api_base_url() -> String {
    let addr = std::env::var("TASK_BOARD_ADDR").unwrap_or_else(|_| "127.0.0.1:8788".to_string());
    format!("http://{addr}")
}

fn normalize_model(model: Option<String>) -> String {
    model
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "gpt-5.5".to_string())
}

fn normalize_effort(effort: Option<String>) -> String {
    match effort.as_deref().map(str::trim) {
        Some("medium" | "high" | "xhigh") => effort.unwrap().trim().to_string(),
        _ => "high".to_string(),
    }
}

fn classify_worker_status(
    running: bool,
    working_since_ms: Option<u128>,
    events: &[String],
) -> WorkerStatus {
    if !running {
        return WorkerStatus::Offline;
    }
    if working_since_ms.is_some() {
        return WorkerStatus::Working;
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
            classify_worker_status(true, None, &events),
            WorkerStatus::Working
        ));

        let events = vec![
            "Status: started".to_string(),
            "Assistant: done".to_string(),
            "Status: completed".to_string(),
        ];
        assert!(matches!(
            classify_worker_status(true, None, &events),
            WorkerStatus::Idle
        ));
    }

    #[test]
    fn worker_status_marks_aborted_or_approval_as_attention() {
        assert!(matches!(
            classify_worker_status(true, None, &["Status: aborted".to_string()]),
            WorkerStatus::Attention
        ));
        assert!(matches!(
            classify_worker_status(true, None, &["Approval: command".to_string()]),
            WorkerStatus::Attention
        ));
    }

    #[test]
    fn worker_status_prefers_active_turn_timer() {
        assert!(matches!(
            classify_worker_status(true, Some(1200), &["Status: completed".to_string()]),
            WorkerStatus::Working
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
