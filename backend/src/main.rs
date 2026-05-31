mod codex;
mod sessions;
mod task_store;
mod worker_store;
mod workers;

use anyhow::{anyhow, Context, Result};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, Path as AxumPath, Query, Request, State,
    },
    http::{header, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::HashMap,
    fs,
    net::{IpAddr, SocketAddr, UdpSocket},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};
use task_store::{Task, TaskCreate, TaskPatch, TaskStatus, TaskStore};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::RwLock,
    time::{sleep, Duration},
};
use tower_http::cors::CorsLayer;
use uuid::Uuid;
use workers::{
    AssignTaskRequest, CreateWorkerRequest, ResumeWorkerSessionRequest, SendWorkerMessage,
    SetWorkerEffortRequest, SetWorkerModelRequest, SetWorkerNameRequest, TransferTaskRequest,
    WorkerManager,
};

const ALLOWED_WORKTREES: &[&str] = &["mgame3", "mgame4", "mgame5", "mgame6"];
const WORKTREE_BRANCH_PREFIX: &str = "worktree/";

#[derive(Clone)]
struct AppState {
    tasks: Arc<TaskStore>,
    workers: WorkerManager,
    assignment_jobs: AssignmentJobs,
    worker_creation_jobs: WorkerCreationJobs,
    api_token: Arc<String>,
    bind_addr: SocketAddr,
    session_snapshot_dir: PathBuf,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Health {
    ok: bool,
    service: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PairingInfo {
    base_url: String,
    urls: Vec<String>,
    token: String,
    token_required_for_remote: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionQuery {
    work_dir: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionEventsQuery {
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompletedTasksQuery {
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Clone, Default)]
struct AssignmentJobs {
    jobs: Arc<RwLock<HashMap<String, AssignmentJobSnapshot>>>,
}

#[derive(Clone, Default)]
struct WorkerCreationJobs {
    jobs: Arc<RwLock<HashMap<String, WorkerCreationJobSnapshot>>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartAssignmentJobRequest {
    worker_id: String,
    task_id: Option<i64>,
    brief: String,
    detail: Option<String>,
    create_worktree: bool,
    #[serde(default)]
    clear_context: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartWorkerCreationJobRequest {
    name: Option<String>,
    work_dir: String,
    session_id: Option<String>,
    session_path: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    create_worktree: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AssignmentJobSnapshot {
    job_id: String,
    worker_id: String,
    target: Option<String>,
    create_worktree: bool,
    clear_context: bool,
    status: AssignmentJobStatus,
    message: String,
    log: Vec<String>,
    result: Option<workers::AssignTaskResult>,
    error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkerCreationJobSnapshot {
    job_id: String,
    target: Option<String>,
    create_worktree: bool,
    status: AssignmentJobStatus,
    message: String,
    log: Vec<String>,
    result: Option<workers::WorkerSnapshot>,
    error: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum AssignmentJobStatus {
    Running,
    Succeeded,
    Failed,
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: message.into(),
        }
    }

    fn internal(err: impl std::fmt::Display) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: err.to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({
                "ok": false,
                "error": self.message,
            })),
        )
            .into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(value: anyhow::Error) -> Self {
        ApiError::internal(value)
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let addr: SocketAddr = std::env::var("TASK_BOARD_ADDR")
        .unwrap_or_else(|_| "0.0.0.0:8788".to_string())
        .parse()?;
    let data_dir = std::env::var_os("TASK_BOARD_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("data"));
    std::fs::create_dir_all(&data_dir)?;

    let tasks = Arc::new(TaskStore::open(data_dir.join("task_board.db"))?);
    let api_token = Arc::new(Uuid::new_v4().to_string());
    let state = AppState {
        tasks: Arc::clone(&tasks),
        workers: WorkerManager::open(data_dir.join("workers.db"), tasks).await?,
        assignment_jobs: AssignmentJobs::default(),
        worker_creation_jobs: WorkerCreationJobs::default(),
        api_token: Arc::clone(&api_token),
        bind_addr: addr,
        session_snapshot_dir: data_dir.join("session_snapshots"),
    };

    let app = Router::new()
        .route("/api/health", get(health))
        .route("/api/pairing", get(pairing))
        .route("/api/task-api", get(task_api))
        .route("/api/tasks", get(list_tasks).post(create_task))
        .route("/api/tasks/completed", get(list_completed_tasks))
        .route(
            "/api/tasks/:id",
            get(get_task).patch(update_task).delete(delete_task),
        )
        .route("/api/tasks/:id/worker-events", get(task_worker_events))
        .route("/api/tasks/:id/session-events", get(task_session_events))
        .route(
            "/api/tasks/:id/session-snapshot",
            get(task_session_snapshot),
        )
        .route("/api/tasks/:id/transfer", post(transfer_task))
        .route("/api/tasks/:id/merge", post(merge_task))
        .route("/api/assignment-jobs", post(start_assignment_job))
        .route("/api/assignment-jobs/:id", get(get_assignment_job))
        .route("/api/worker-creation-jobs", post(start_worker_creation_job))
        .route(
            "/api/worker-creation-jobs/:id",
            get(get_worker_creation_job),
        )
        .route("/api/codex-sessions", get(list_codex_sessions))
        .route("/api/workers", get(list_workers).post(create_worker))
        .route("/api/workers/:id", get(get_worker).delete(delete_worker))
        .route("/api/workers/:id/events", get(worker_events))
        .route("/api/workers/:id/events/ws", get(worker_events_ws))
        .route("/api/workers/:id/user-inputs", get(worker_user_inputs))
        .route("/api/workers/:id/tasks", get(worker_tasks))
        .route("/api/workers/:id/send", post(send_worker_message))
        .route("/api/workers/:id/interrupt", post(interrupt_worker))
        .route("/api/workers/:id/name", post(set_worker_name))
        .route("/api/workers/:id/model", post(set_worker_model))
        .route("/api/workers/:id/effort", post(set_worker_effort))
        .route("/api/workers/:id/restart", post(restart_worker))
        .route("/api/workers/:id/open-cmd", post(open_worker_cmd))
        .route(
            "/api/workers/:id/rebuild-worktree",
            post(start_worker_rebuild_job),
        )
        .route(
            "/api/workers/:id/resume-session",
            post(resume_worker_session),
        )
        .route("/api/workers/:id/assign-task", post(assign_task))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_remote_token,
        ))
        .layer(CorsLayer::permissive())
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    eprintln!("task-board-backend listening on http://{addr}");
    eprintln!("task-board-backend remote API token: {}", api_token);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;
    Ok(())
}

async fn health() -> Json<Health> {
    Json(Health {
        ok: true,
        service: "task-board-backend",
    })
}

async fn pairing(State(state): State<AppState>) -> Json<serde_json::Value> {
    let urls = pairing_urls(state.bind_addr);
    let base_url = urls
        .first()
        .cloned()
        .unwrap_or_else(|| format!("http://127.0.0.1:{}/api", state.bind_addr.port()));
    Json(json!({
        "ok": true,
        "data": PairingInfo {
            base_url,
            urls,
            token: state.api_token.as_ref().clone(),
            token_required_for_remote: true,
        },
    }))
}

async fn require_remote_token(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if request.method() == Method::OPTIONS || request_is_loopback(&request) {
        return next.run(request).await;
    }

    if request_has_token(&request, state.api_token.as_ref()) {
        return next.run(request).await;
    }

    (
        StatusCode::UNAUTHORIZED,
        Json(json!({
            "ok": false,
            "error": "missing or invalid Task Board API token",
        })),
    )
        .into_response()
}

fn request_is_loopback(request: &Request) -> bool {
    request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip().is_loopback())
        .unwrap_or(false)
}

fn request_has_token(request: &Request, token: &str) -> bool {
    let header_token = request
        .headers()
        .get("x-task-board-token")
        .and_then(|value| value.to_str().ok());
    if header_token == Some(token) {
        return true;
    }

    request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|value| value == token)
        || request
            .uri()
            .query()
            .is_some_and(|query| query.split('&').any(|part| part == format!("token={token}")))
}

async fn task_api() -> Json<serde_json::Value> {
    let base_url = task_api_base_url();
    Json(json!({
        "ok": true,
        "data": {
            "baseUrl": base_url,
            "statuses": ["草稿", "待领取", "进行中", "待审核", "审核中", "计划待确认", "待合并", "已合并", "已完成"],
            "rules": [
                "Worker 可以创建、更新、删除任务。",
                "Worker 不要把任务设为 已完成；该状态需要 userConfirmedCompleted=true，只给用户确认后使用。",
                "如果计划需要用户确认才能继续，把任务状态更新为 计划待确认，并明确告诉用户正在等待确认；同时把详细计划再输出一份更容易人工阅读的 HTML，上传 R2，并把 HTML 链接更新到任务详情里。",
                "实现和自测完成后，把任务状态更新为 待审核，并汇报验证结果。",
                "对已有任务相关代码做 review 时，不要新建任务；把原任务更新为 审核中，并在该任务记录 review 结果。"
            ],
            "endpoints": {
                "list": { "method": "GET", "url": format!("{base_url}/api/tasks") },
                "listCompleted": { "method": "GET", "url": format!("{base_url}/api/tasks/completed?limit=20&offset=0") },
                "create": { "method": "POST", "url": format!("{base_url}/api/tasks") },
                "get": { "method": "GET", "url": format!("{base_url}/api/tasks/:id") },
                "update": { "method": "PATCH", "url": format!("{base_url}/api/tasks/:id") },
                "delete": { "method": "DELETE", "url": format!("{base_url}/api/tasks/:id") }
            },
            "examples": {
                "create": {
                    "brief": "实现某功能",
                    "status": "待领取",
                    "detail": "详细需求",
                    "assignee": "codex",
                    "workerId": "optional",
                    "sessionId": "optional",
                    "workDir": "optional"
                },
                "updateStatus": {
                    "status": "待审核"
                },
                "completeByUserOnly": {
                    "status": "已完成",
                    "userConfirmedCompleted": true
                }
            }
        }
    }))
}

async fn list_tasks(State(state): State<AppState>) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(json!({
        "ok": true,
        "data": state.tasks.list()?,
    })))
}

async fn list_completed_tasks(
    State(state): State<AppState>,
    Query(query): Query<CompletedTasksQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let offset = query.offset.unwrap_or(0);
    let (tasks, total) = state.tasks.list_completed(limit, offset)?;
    Ok(Json(json!({
        "ok": true,
        "data": {
            "tasks": tasks,
            "total": total,
            "limit": limit,
            "offset": offset,
        },
    })))
}

async fn create_task(
    State(state): State<AppState>,
    Json(mut input): Json<TaskCreate>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if input.worker_id.is_none() {
        if let Some(session_id) = input.session_id.as_deref() {
            input.worker_id = state.workers.worker_for_session(session_id)?;
        }
    }
    Ok(Json(json!({
        "ok": true,
        "data": state.tasks.create(input)?,
    })))
}

async fn get_task(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let task = state
        .tasks
        .get(id)?
        .ok_or_else(|| ApiError::not_found(format!("task {id} not found")))?;
    Ok(Json(json!({ "ok": true, "data": task })))
}

async fn update_task(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(mut input): Json<TaskPatch>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let should_capture_session = input.status == Some(TaskStatus::Completed);
    if let Some(Some(session_id)) = input.session_id.as_ref() {
        attach_worker_id_from_session(&state, &mut input.worker_id, Some(session_id))?;
    }
    let task = state
        .tasks
        .update(id, input)?
        .ok_or_else(|| ApiError::not_found(format!("task {id} not found")))?;
    if should_capture_session {
        capture_task_session_snapshot(&state.session_snapshot_dir, &task)?;
    }
    state.workers.refresh_task_membership(id).await?;
    Ok(Json(json!({ "ok": true, "data": task })))
}

async fn delete_task(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let deleted = state.tasks.delete(id)?;
    if deleted {
        state.workers.refresh_task_membership(id).await?;
    }
    Ok(Json(json!({
        "ok": true,
        "data": { "deleted": deleted },
    })))
}

async fn task_worker_events(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if state.tasks.get(id)?.is_none() {
        return Err(ApiError::not_found(format!("task {id} not found")));
    }
    Ok(Json(json!({
        "ok": true,
        "data": state.tasks.worker_events(id)?,
    })))
}

async fn task_session_events(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Query(query): Query<SessionEventsQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let task = state
        .tasks
        .get(id)?
        .ok_or_else(|| ApiError::not_found(format!("task {id} not found")))?;
    let events = if let Some(session_id) = task.session_id.as_deref() {
        sessions::read_session_events(session_id, query.limit.unwrap_or(5))?
    } else {
        Vec::new()
    };
    Ok(Json(json!({
        "ok": true,
        "data": events,
    })))
}

async fn task_session_snapshot(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if state.tasks.get(id)?.is_none() {
        return Err(ApiError::not_found(format!("task {id} not found")));
    }
    let path = task_session_snapshot_path(&state.session_snapshot_dir, id);
    if !path.exists() {
        return Err(ApiError::not_found(format!(
            "task {id} has no saved session snapshot"
        )));
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read {}", path.display()))
        .map_err(ApiError::internal)?;
    let snapshot = serde_json::from_str::<serde_json::Value>(&raw)
        .with_context(|| format!("failed to parse {}", path.display()))
        .map_err(ApiError::internal)?;
    Ok(Json(json!({
        "ok": true,
        "data": snapshot,
    })))
}

async fn transfer_task(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(input): Json<TransferTaskRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let result = state.workers.transfer_task(id, input).await?;
    Ok(Json(json!({ "ok": true, "data": result })))
}

async fn merge_task(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let task = state
        .tasks
        .get(id)?
        .ok_or_else(|| ApiError::not_found(format!("task {id} not found")))?;
    let worker_id = task
        .worker_id
        .clone()
        .ok_or_else(|| ApiError::bad_request(format!("task {id} has no worker")))?;
    let worker = state.workers.ensure_snapshot(&worker_id).await?;
    let api_base = task_api_base_url();
    let instruction = format!(
        r#"TASK-{task_id} 合并指令。

任务信息:
- TASK-{task_id}: {brief}
- 当前任务状态: {status}
- 当前任务工作目录: {task_work_dir}
- worker 工作目录: {worker_work_dir}
- session: {session_id}
- Task Board API: {api_base}/api/tasks/{task_id}

把本次任务相关修改通过cherry pick方式合并回master, 如果遇到解决不了的冲突,把状态改回计划待确认, 并把你遇到的无法解决的问题用html方式描述,并上传R2, 把html链接更新到任务详情里

执行要求:
1. 先确认本次任务相关修改已经形成可 cherry-pick 的提交；如果还有未提交改动，先整理并提交。
2. 合并目标是本地 master，不要使用远程 master 作为基准。
3. 通过 cherry-pick 把本次任务相关提交合并回 master。
4. 合并成功后，调用 Task Board HTTP API 把 TASK-{task_id} 状态更新为 已合并，并把合并 revision 和简短合并结果写入 detail。
5. 如果遇到解决不了的冲突或其他需要用户确认的问题，把任务状态改回 计划待确认，并把无法解决的问题写成 HTML、上传 R2，然后把 HTML 链接更新到任务详情里。

注意: 这个指令来自任务看板的“合并到 master”按钮，请直接执行，不要新建任务。"#,
        task_id = id,
        brief = task.brief,
        status = task.status,
        task_work_dir = task.work_dir.as_deref().unwrap_or("-"),
        worker_work_dir = worker.work_dir,
        session_id = task.session_id.as_deref().unwrap_or("-"),
        api_base = api_base,
    );
    state.workers.send(&worker_id, instruction).await?;
    Ok(Json(json!({
        "ok": true,
        "data": {
            "sent": true,
            "workerId": worker_id,
            "taskId": id,
        },
    })))
}

async fn start_assignment_job(
    State(state): State<AppState>,
    Json(input): Json<StartAssignmentJobRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if input.brief.trim().is_empty() {
        return Err(ApiError::bad_request("brief is required"));
    }
    let worker = state.workers.ensure_snapshot(&input.worker_id).await?;

    let target = if input.create_worktree {
        Some(worktree_target_name(Path::new(&worker.work_dir))?)
    } else {
        None
    };
    let snapshot = AssignmentJobSnapshot {
        job_id: Uuid::new_v4().to_string(),
        worker_id: input.worker_id.clone(),
        target,
        create_worktree: input.create_worktree,
        clear_context: input.clear_context,
        status: AssignmentJobStatus::Running,
        message: "Queued".to_string(),
        log: Vec::new(),
        result: None,
        error: None,
    };
    state
        .assignment_jobs
        .jobs
        .write()
        .await
        .insert(snapshot.job_id.clone(), snapshot.clone());

    let state_for_job = state.clone();
    let job_id = snapshot.job_id.clone();
    tokio::spawn(async move {
        run_assignment_job(state_for_job, job_id, input).await;
    });

    Ok(Json(json!({ "ok": true, "data": snapshot })))
}

async fn get_assignment_job(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let snapshot = state
        .assignment_jobs
        .jobs
        .read()
        .await
        .get(&id)
        .cloned()
        .ok_or_else(|| ApiError::not_found(format!("assignment job {id} not found")))?;
    Ok(Json(json!({ "ok": true, "data": snapshot })))
}

async fn start_worker_creation_job(
    State(state): State<AppState>,
    Json(input): Json<StartWorkerCreationJobRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if input.work_dir.trim().is_empty() {
        return Err(ApiError::bad_request("workDir is required"));
    }
    let target = if input.create_worktree {
        Some(worktree_target_name(Path::new(&input.work_dir))?)
    } else {
        None
    };
    let snapshot = WorkerCreationJobSnapshot {
        job_id: Uuid::new_v4().to_string(),
        target,
        create_worktree: input.create_worktree,
        status: AssignmentJobStatus::Running,
        message: "Queued".to_string(),
        log: Vec::new(),
        result: None,
        error: None,
    };
    state
        .worker_creation_jobs
        .jobs
        .write()
        .await
        .insert(snapshot.job_id.clone(), snapshot.clone());

    let state_for_job = state.clone();
    let job_id = snapshot.job_id.clone();
    tokio::spawn(async move {
        run_worker_creation_job(state_for_job, job_id, input).await;
    });

    Ok(Json(json!({ "ok": true, "data": snapshot })))
}

async fn get_worker_creation_job(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let snapshot = state
        .worker_creation_jobs
        .jobs
        .read()
        .await
        .get(&id)
        .cloned()
        .ok_or_else(|| ApiError::not_found(format!("worker creation job {id} not found")))?;
    Ok(Json(json!({ "ok": true, "data": snapshot })))
}

async fn list_codex_sessions(
    Query(query): Query<SessionQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let work_dir = query.work_dir.as_deref().map(PathBuf::from);
    Ok(Json(json!({
        "ok": true,
        "data": sessions::list_codex_sessions(work_dir.as_deref())?,
    })))
}

async fn list_workers(State(state): State<AppState>) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(json!({
        "ok": true,
        "data": state.workers.list().await,
    })))
}

async fn get_worker(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let worker = state
        .workers
        .get(&id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("worker {id} not found")))?;
    Ok(Json(json!({ "ok": true, "data": worker })))
}

async fn create_worker(
    State(state): State<AppState>,
    Json(input): Json<CreateWorkerRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(json!({
        "ok": true,
        "data": state.workers.create(input).await?,
    })))
}

async fn delete_worker(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(json!({
        "ok": true,
        "data": { "deleted": state.workers.stop(&id).await? },
    })))
}

async fn worker_events(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<SessionEventsQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let limit = query.limit.unwrap_or(50);
    Ok(Json(json!({
        "ok": true,
        "data": state.workers.events(&id, limit).await.ok_or_else(|| ApiError::not_found(format!("worker {id} not found")))?,
    })))
}

async fn worker_events_ws(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<SessionEventsQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let limit = query.limit.unwrap_or(50);
    let receiver = state.workers.subscribe_events(&id).await?;
    Ok(ws.on_upgrade(move |socket| worker_events_socket(socket, state, id, limit, receiver)))
}

async fn worker_events_socket(
    mut socket: WebSocket,
    state: AppState,
    id: String,
    limit: usize,
    mut receiver: tokio::sync::broadcast::Receiver<()>,
) {
    if send_worker_event_snapshot(&mut socket, &state, &id, limit).await.is_err() {
        return;
    }

    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = receiver.recv() => {}
            _ = ticker.tick() => {}
        }
        if send_worker_event_snapshot(&mut socket, &state, &id, limit).await.is_err() {
            break;
        }
    }
}

async fn send_worker_event_snapshot(
    socket: &mut WebSocket,
    state: &AppState,
    id: &str,
    limit: usize,
) -> Result<(), axum::Error> {
    let events = state.workers.events(id, limit).await.unwrap_or_default();
    let worker = state.workers.get(id).await;
    let session_id = worker
        .as_ref()
        .and_then(|item| item.session_id.clone());
    let active_session_id = worker
        .as_ref()
        .and_then(|item| item.active_session_id.clone());
    let payload = json!({
        "ok": true,
        "data": {
            "workerId": id,
            "sessionId": session_id,
            "activeSessionId": active_session_id,
            "events": events,
            "worker": worker,
        },
    });
    socket.send(Message::Text(payload.to_string())).await
}

async fn worker_user_inputs(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let worker = state
        .workers
        .get(&id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("worker {id} not found")))?;
    let session_id = worker
        .active_session_id
        .as_deref()
        .or(worker.session_id.as_deref())
        .ok_or_else(|| ApiError::bad_request(format!("worker {id} has no session")))?;
    let inputs = sessions::read_session_events(session_id, 0)?
        .into_iter()
        .filter_map(|event| user_input_text(&event))
        .collect::<Vec<_>>();
    Ok(Json(json!({
        "ok": true,
        "data": inputs,
    })))
}

fn user_input_text(event: &str) -> Option<String> {
    event
        .strip_prefix("User:")
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
}

async fn worker_tasks(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(json!({
        "ok": true,
        "data": state.workers.task_history(&id).await?,
    })))
}

async fn send_worker_message(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(input): Json<SendWorkerMessage>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.workers.send(&id, input.text).await?;
    Ok(Json(json!({ "ok": true, "data": { "sent": true } })))
}

async fn interrupt_worker(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let worker = state.workers.interrupt(&id).await?;
    Ok(Json(json!({ "ok": true, "data": worker })))
}

async fn restart_worker(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let worker = state.workers.restart_worker_keep_session(&id).await?;
    Ok(Json(json!({ "ok": true, "data": worker })))
}

async fn set_worker_model(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(input): Json<SetWorkerModelRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let worker = state.workers.set_model(&id, input.model).await?;
    Ok(Json(json!({ "ok": true, "data": worker })))
}

async fn set_worker_name(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(input): Json<SetWorkerNameRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let worker = state.workers.set_name(&id, input.name).await?;
    Ok(Json(json!({ "ok": true, "data": worker })))
}

async fn set_worker_effort(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(input): Json<SetWorkerEffortRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let worker = state.workers.set_effort(&id, input.effort).await?;
    Ok(Json(json!({ "ok": true, "data": worker })))
}

async fn resume_worker_session(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(input): Json<ResumeWorkerSessionRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let worker = state.workers.resume_session(&id, input.session_id).await?;
    Ok(Json(json!({ "ok": true, "data": worker })))
}

async fn open_worker_cmd(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let result = state.workers.open_cmd(&id).await?;
    Ok(Json(json!({ "ok": true, "data": result })))
}

async fn start_worker_rebuild_job(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let worker = state
        .workers
        .get(&id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("worker {id} not found")))?;
    let snapshot = WorkerCreationJobSnapshot {
        job_id: Uuid::new_v4().to_string(),
        target: Some(worktree_target_name(Path::new(&worker.work_dir))?),
        create_worktree: true,
        status: AssignmentJobStatus::Running,
        message: "Queued".to_string(),
        log: Vec::new(),
        result: None,
        error: None,
    };
    state
        .worker_creation_jobs
        .jobs
        .write()
        .await
        .insert(snapshot.job_id.clone(), snapshot.clone());

    let state_for_job = state.clone();
    let job_id = snapshot.job_id.clone();
    tokio::spawn(async move {
        run_worker_rebuild_job(state_for_job, job_id, id).await;
    });

    Ok(Json(json!({ "ok": true, "data": snapshot })))
}

async fn assign_task(
    State(state): State<AppState>,
    AxumPath(worker_id): AxumPath<String>,
    Json(input): Json<AssignTaskRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if input.create_worktree {
        return Err(ApiError::bad_request(
            "createWorktree assignments must use POST /api/assignment-jobs",
        ));
    }
    let result = state.workers.assign_task(&worker_id, input).await?;
    Ok(Json(json!({ "ok": true, "data": result })))
}

async fn run_assignment_job(state: AppState, job_id: String, input: StartAssignmentJobRequest) {
    let result = run_assignment_job_inner(&state, &job_id, input).await;
    if let Err(err) = result {
        fail_assignment_job(&state.assignment_jobs, &job_id, err.to_string()).await;
    }
}

async fn run_assignment_job_inner(
    state: &AppState,
    job_id: &str,
    input: StartAssignmentJobRequest,
) -> Result<()> {
    let progress = JobProgress::Assignment(state.assignment_jobs.clone());
    if input.create_worktree {
        set_assignment_job_message(&state.assignment_jobs, job_id, "Stopping worker").await;
        state
            .workers
            .stop_worker_process(&input.worker_id)
            .await
            .context("failed to stop worker before recreating worktree")?;
        sleep(Duration::from_millis(600)).await;

        let worker = state
            .workers
            .get(&input.worker_id)
            .await
            .ok_or_else(|| anyhow!("worker {} not found", input.worker_id))?;
        recreate_worker_worktree(&progress, job_id, Path::new(&worker.work_dir)).await?;

        set_assignment_job_message(&state.assignment_jobs, job_id, "Restarting worker").await;
        state
            .workers
            .restart_worker_new_session(&input.worker_id)
            .await
            .context("failed to restart worker after recreating worktree")?;
    }

    set_assignment_job_message(&state.assignment_jobs, job_id, "Assigning task").await;
    let result = state
        .workers
        .assign_task(
            &input.worker_id,
            AssignTaskRequest {
                task_id: input.task_id,
                brief: input.brief,
                detail: input.detail,
                create_worktree: false,
                clear_context: input.clear_context && !input.create_worktree,
            },
        )
        .await?;
    complete_assignment_job(&state.assignment_jobs, job_id, result).await;
    Ok(())
}

async fn run_worker_creation_job(
    state: AppState,
    job_id: String,
    input: StartWorkerCreationJobRequest,
) {
    let result = run_worker_creation_job_inner(&state, &job_id, input).await;
    if let Err(err) = result {
        fail_worker_creation_job(&state.worker_creation_jobs, &job_id, err.to_string()).await;
    }
}

async fn run_worker_creation_job_inner(
    state: &AppState,
    job_id: &str,
    mut input: StartWorkerCreationJobRequest,
) -> Result<()> {
    let progress = JobProgress::WorkerCreation(state.worker_creation_jobs.clone());
    if input.create_worktree {
        recreate_worker_worktree(&progress, job_id, Path::new(&input.work_dir)).await?;
        input.session_id = None;
        input.session_path = None;
    }

    set_worker_creation_job_message(&state.worker_creation_jobs, job_id, "Starting worker").await;
    let worker = state
        .workers
        .create(CreateWorkerRequest {
            name: input.name,
            work_dir: input.work_dir,
            session_id: input.session_id,
            session_path: input.session_path,
            model: input.model,
            effort: input.effort,
        })
        .await?;
    complete_worker_creation_job(&state.worker_creation_jobs, job_id, worker).await;
    Ok(())
}

async fn run_worker_rebuild_job(state: AppState, job_id: String, worker_id: String) {
    let result = run_worker_rebuild_job_inner(&state, &job_id, &worker_id).await;
    if let Err(err) = result {
        fail_worker_creation_job(&state.worker_creation_jobs, &job_id, err.to_string()).await;
    }
}

async fn run_worker_rebuild_job_inner(
    state: &AppState,
    job_id: &str,
    worker_id: &str,
) -> Result<()> {
    let progress = JobProgress::WorkerCreation(state.worker_creation_jobs.clone());
    set_worker_creation_job_message(&state.worker_creation_jobs, job_id, "Stopping worker").await;
    state
        .workers
        .stop_worker_process(worker_id)
        .await
        .context("failed to stop worker before rebuilding worktree")?;
    sleep(Duration::from_millis(600)).await;

    let worker = state
        .workers
        .get(worker_id)
        .await
        .ok_or_else(|| anyhow!("worker {worker_id} not found"))?;
    recreate_worker_worktree(&progress, job_id, Path::new(&worker.work_dir)).await?;

    set_worker_creation_job_message(&state.worker_creation_jobs, job_id, "Restarting worker").await;
    let worker = state
        .workers
        .restart_worker_new_session(worker_id)
        .await
        .context("failed to restart worker after rebuilding worktree")?;
    complete_worker_creation_job(&state.worker_creation_jobs, job_id, worker).await;
    Ok(())
}

async fn recreate_worker_worktree(jobs: &JobProgress, job_id: &str, work_dir: &Path) -> Result<()> {
    let target = ensure_safe_worktree_target(work_dir)?;
    let repo = projects_root().join("mgame");
    let branch_name = format!("{WORKTREE_BRANCH_PREFIX}{}", target.name);

    run_git(jobs, job_id, &repo, &["rev-parse", "--git-dir"]).await?;
    run_git(
        jobs,
        job_id,
        &repo,
        &["rev-parse", "--verify", "master^{commit}"],
    )
    .await?;

    let worktrees = git_output(&repo, &["worktree", "list", "--porcelain"]).await?;
    let registered = worktree_is_registered(&worktrees, &target.path);

    if registered {
        set_job_message(jobs, job_id, "Resetting registered worktree").await;
        run_git(jobs, job_id, &target.path, &["reset", "--hard"]).await?;
        run_git(jobs, job_id, &target.path, &["clean", "-fdx"]).await?;
        run_git(
            jobs,
            job_id,
            &target.path,
            &["switch", "-C", &branch_name, "master"],
        )
        .await?;
        run_git(jobs, job_id, &target.path, &["reset", "--hard", "master"]).await?;
        run_git(jobs, job_id, &target.path, &["clean", "-fdx"]).await?;
    } else {
        if target.path.exists() {
            set_job_message(jobs, job_id, "Emptying unregistered worktree directory").await;
            empty_directory(&target.path)?;
        }
        set_job_message(jobs, job_id, "Creating worktree from local master").await;
        run_git(jobs, job_id, &repo, &["worktree", "prune"]).await?;
        let target_arg = target.path.display().to_string();
        run_git(
            jobs,
            job_id,
            &repo,
            &["worktree", "add", "-B", &branch_name, &target_arg, "master"],
        )
        .await?;
    }

    set_job_message(jobs, job_id, "Worktree ready").await;
    Ok(())
}

#[derive(Debug)]
struct SafeWorktreeTarget {
    path: PathBuf,
    name: String,
}

fn ensure_safe_worktree_target(work_dir: &Path) -> Result<SafeWorktreeTarget> {
    let projects = projects_root();
    let path = strip_windows_extended_prefix(
        &work_dir
            .canonicalize()
            .unwrap_or_else(|_| work_dir.to_path_buf()),
    );
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| anyhow!("invalid worktree path: {}", work_dir.display()))?
        .to_string();
    if !ALLOWED_WORKTREES.contains(&name.as_str()) {
        return Err(anyhow!(
            "refusing worktree target {name}; allowed targets are {}",
            ALLOWED_WORKTREES.join(", ")
        ));
    }
    let parent = path.parent().ok_or_else(|| {
        anyhow!(
            "worktree target has no parent directory: {}",
            path.display()
        )
    })?;
    if normalize_path(parent) != normalize_path(&projects) {
        return Err(anyhow!(
            "refusing worktree target outside {}: {}",
            projects.display(),
            path.display()
        ));
    }
    if normalize_path(&path) == normalize_path(&projects.join("mgame")) {
        return Err(anyhow!(
            "refusing to recreate main repo: {}",
            path.display()
        ));
    }
    Ok(SafeWorktreeTarget { path, name })
}

fn worktree_target_name(work_dir: &Path) -> Result<String, ApiError> {
    ensure_safe_worktree_target(work_dir)
        .map(|target| target.name)
        .map_err(|err| ApiError::bad_request(err.to_string()))
}

fn projects_root() -> PathBuf {
    PathBuf::from(r"C:\projects")
}

fn normalize_path(path: &Path) -> String {
    let mut value = path.to_string_lossy().replace('\\', "/");
    if let Some(rest) = value.strip_prefix("//?/UNC/") {
        value = format!("//{rest}");
    } else if let Some(rest) = value.strip_prefix("//?/") {
        value = rest.to_string();
    }
    while value.ends_with('/') && value.len() > 3 {
        value.pop();
    }
    value.to_lowercase()
}

fn strip_windows_extended_prefix(path: &Path) -> PathBuf {
    let value = path.to_string_lossy();
    if let Some(rest) = value.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = value.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn worktree_is_registered(porcelain: &str, target: &Path) -> bool {
    let target = normalize_path(target);
    porcelain.lines().any(|line| {
        line.strip_prefix("worktree ")
            .map(PathBuf::from)
            .is_some_and(|path| normalize_path(&path) == target)
    })
}

fn empty_directory(path: &Path) -> Result<()> {
    if !path.is_dir() {
        return Err(anyhow!(
            "refusing to empty non-directory: {}",
            path.display()
        ));
    }
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let child = entry.path();
        if child.is_dir() && !child.is_symlink() {
            std::fs::remove_dir_all(&child)
                .with_context(|| format!("failed to remove {}", child.display()))?;
        } else {
            std::fs::remove_file(&child)
                .with_context(|| format!("failed to remove {}", child.display()))?;
        }
    }
    Ok(())
}

#[derive(Clone)]
enum JobProgress {
    Assignment(AssignmentJobs),
    WorkerCreation(WorkerCreationJobs),
}

async fn run_git(jobs: &JobProgress, job_id: &str, repo: &Path, args: &[&str]) -> Result<()> {
    append_job_log(
        jobs,
        job_id,
        format!("+ git -C {} {}", repo.display(), args.join(" ")),
    )
    .await;
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(repo)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .with_context(|| format!("failed to spawn git {}", args.join(" ")))?;
    let mut readers = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        readers.push(tokio::spawn(read_process_lines(
            jobs.clone(),
            job_id.to_string(),
            stdout,
        )));
    }
    if let Some(stderr) = child.stderr.take() {
        readers.push(tokio::spawn(read_process_lines(
            jobs.clone(),
            job_id.to_string(),
            stderr,
        )));
    }
    let status = child.wait().await?;
    for reader in readers {
        let _ = reader.await;
    }
    if !status.success() {
        return Err(anyhow!("git {} exited with {status}", args.join(" ")));
    }
    Ok(())
}

async fn git_output(repo: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .await
        .with_context(|| format!("failed to run git {}", args.join(" ")))?;
    if !output.status.success() {
        return Err(anyhow!(
            "git {} exited with {}: {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

async fn read_process_lines(
    jobs: JobProgress,
    job_id: String,
    stream: impl tokio::io::AsyncRead + Unpin + Send + 'static,
) {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        append_job_log(&jobs, &job_id, line).await;
    }
}

async fn set_job_message(jobs: &JobProgress, job_id: &str, message: impl Into<String>) {
    match jobs {
        JobProgress::Assignment(jobs) => set_assignment_job_message(jobs, job_id, message).await,
        JobProgress::WorkerCreation(jobs) => {
            set_worker_creation_job_message(jobs, job_id, message).await
        }
    }
}

async fn append_job_log(jobs: &JobProgress, job_id: &str, line: impl Into<String>) {
    match jobs {
        JobProgress::Assignment(jobs) => append_assignment_job_log(jobs, job_id, line).await,
        JobProgress::WorkerCreation(jobs) => {
            append_worker_creation_job_log(jobs, job_id, line).await
        }
    }
}

async fn set_assignment_job_message(
    jobs: &AssignmentJobs,
    job_id: &str,
    message: impl Into<String>,
) {
    let mut jobs = jobs.jobs.write().await;
    if let Some(job) = jobs.get_mut(job_id) {
        job.message = message.into();
    }
}

async fn append_assignment_job_log(jobs: &AssignmentJobs, job_id: &str, line: impl Into<String>) {
    let mut jobs = jobs.jobs.write().await;
    if let Some(job) = jobs.get_mut(job_id) {
        job.log.push(line.into());
        if job.log.len() > 400 {
            let remove_count = job.log.len() - 400;
            job.log.drain(0..remove_count);
        }
    }
}

async fn set_worker_creation_job_message(
    jobs: &WorkerCreationJobs,
    job_id: &str,
    message: impl Into<String>,
) {
    let mut jobs = jobs.jobs.write().await;
    if let Some(job) = jobs.get_mut(job_id) {
        job.message = message.into();
    }
}

async fn append_worker_creation_job_log(
    jobs: &WorkerCreationJobs,
    job_id: &str,
    line: impl Into<String>,
) {
    let mut jobs = jobs.jobs.write().await;
    if let Some(job) = jobs.get_mut(job_id) {
        job.log.push(line.into());
        if job.log.len() > 400 {
            let remove_count = job.log.len() - 400;
            job.log.drain(0..remove_count);
        }
    }
}

async fn complete_assignment_job(
    jobs: &AssignmentJobs,
    job_id: &str,
    result: workers::AssignTaskResult,
) {
    let mut jobs = jobs.jobs.write().await;
    if let Some(job) = jobs.get_mut(job_id) {
        job.status = AssignmentJobStatus::Succeeded;
        job.message = "Completed".to_string();
        job.result = Some(result);
    }
}

async fn fail_assignment_job(jobs: &AssignmentJobs, job_id: &str, error: String) {
    let mut jobs = jobs.jobs.write().await;
    if let Some(job) = jobs.get_mut(job_id) {
        job.status = AssignmentJobStatus::Failed;
        job.message = "Failed".to_string();
        job.error = Some(error.clone());
        job.log.push(format!("ERROR: {error}"));
    }
}

async fn complete_worker_creation_job(
    jobs: &WorkerCreationJobs,
    job_id: &str,
    result: workers::WorkerSnapshot,
) {
    let mut jobs = jobs.jobs.write().await;
    if let Some(job) = jobs.get_mut(job_id) {
        job.status = AssignmentJobStatus::Succeeded;
        job.message = "Completed".to_string();
        job.result = Some(result);
    }
}

async fn fail_worker_creation_job(jobs: &WorkerCreationJobs, job_id: &str, error: String) {
    let mut jobs = jobs.jobs.write().await;
    if let Some(job) = jobs.get_mut(job_id) {
        job.status = AssignmentJobStatus::Failed;
        job.message = "Failed".to_string();
        job.error = Some(error.clone());
        job.log.push(format!("ERROR: {error}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_path_strips_windows_extended_prefix() {
        assert_eq!(
            normalize_path(Path::new(r"\\?\C:\projects\mgame6")),
            normalize_path(Path::new(r"C:\projects\mgame6"))
        );
    }

    #[test]
    fn safe_worktree_target_accepts_extended_project_path() {
        let target = ensure_safe_worktree_target(Path::new(r"\\?\C:\projects\mgame6")).unwrap();
        assert_eq!(target.name, "mgame6");
        assert_eq!(
            normalize_path(&target.path),
            normalize_path(Path::new(r"C:\projects\mgame6"))
        );
    }
}

fn task_api_base_url() -> String {
    let addr = std::env::var("TASK_BOARD_ADDR").unwrap_or_else(|_| "0.0.0.0:8788".to_string());
    let socket = addr.parse::<SocketAddr>().ok();
    let host = socket
        .and_then(|socket| {
            if socket.ip().is_unspecified() {
                preferred_lan_ip().map(|ip| format!("{ip}:{}", socket.port()))
            } else {
                Some(socket.to_string())
            }
        })
        .unwrap_or(addr);
    format!("http://{host}")
}

fn pairing_urls(bind_addr: SocketAddr) -> Vec<String> {
    let port = bind_addr.port();
    let mut hosts = Vec::new();
    if bind_addr.ip().is_unspecified() {
        if let Some(ip) = preferred_lan_ip() {
            hosts.push(ip);
        }
        hosts.push(IpAddr::from([127, 0, 0, 1]));
    } else {
        hosts.push(bind_addr.ip());
    }
    hosts.dedup();
    hosts
        .into_iter()
        .map(|ip| format!("http://{ip}:{port}/api"))
        .collect()
}

fn capture_task_session_snapshot(root: &Path, task: &Task) -> Result<()> {
    fs::create_dir_all(root)?;
    let events = if let Some(session_id) = task.session_id.as_deref() {
        sessions::read_session_events(session_id, 0)?
    } else {
        Vec::new()
    };
    let snapshot = json!({
        "format": "task-board-session-snapshot-v1",
        "taskId": task.id,
        "brief": task.brief,
        "status": task.status,
        "sessionId": task.session_id,
        "workerId": task.worker_id,
        "workDir": task.work_dir,
        "gitBranch": task.git_branch,
        "capturedAt": chrono::Utc::now().to_rfc3339(),
        "eventCount": events.len(),
        "events": events,
    });
    let path = task_session_snapshot_path(root, task.id);
    let bytes = serde_json::to_vec_pretty(&snapshot)?;
    fs::write(&path, bytes).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

fn task_session_snapshot_path(root: &Path, task_id: i64) -> PathBuf {
    root.join(format!("task-{task_id}.json"))
}

fn preferred_lan_ip() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    if ip.is_loopback() {
        None
    } else {
        Some(ip)
    }
}

fn attach_worker_id_from_session(
    state: &AppState,
    worker_id: &mut Option<Option<String>>,
    session_id: Option<&str>,
) -> Result<(), ApiError> {
    if worker_id.is_some() {
        return Ok(());
    }
    let Some(session_id) = session_id else {
        return Ok(());
    };
    if let Some(owner) = state.workers.worker_for_session(session_id)? {
        *worker_id = Some(Some(owner));
    }
    Ok(())
}
