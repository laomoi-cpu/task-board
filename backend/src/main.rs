mod codex;
mod sessions;
mod task_store;
mod worker_store;
mod workers;

use anyhow::Result;
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{net::SocketAddr, path::PathBuf, sync::Arc};
use task_store::{TaskCreate, TaskPatch, TaskStore};
use tower_http::cors::CorsLayer;
use workers::{
    AssignTaskRequest, CreateWorkerRequest, ResumeWorkerSessionRequest, SendWorkerMessage,
    SetWorkerEffortRequest, SetWorkerModelRequest, TransferTaskRequest, WorkerManager,
};

#[derive(Clone)]
struct AppState {
    tasks: Arc<TaskStore>,
    workers: WorkerManager,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Health {
    ok: bool,
    service: &'static str,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionQuery {
    work_dir: Option<String>,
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
    let data_dir = std::env::var_os("TASK_BOARD_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("data"));
    std::fs::create_dir_all(&data_dir)?;

    let tasks = Arc::new(TaskStore::open(data_dir.join("task_board.db"))?);
    let state = AppState {
        tasks: Arc::clone(&tasks),
        workers: WorkerManager::open(data_dir.join("workers.db"), tasks).await?,
    };

    let app = Router::new()
        .route("/api/health", get(health))
        .route("/api/task-api", get(task_api))
        .route("/api/tasks", get(list_tasks).post(create_task))
        .route(
            "/api/tasks/:id",
            get(get_task).patch(update_task).delete(delete_task),
        )
        .route("/api/tasks/:id/worker-events", get(task_worker_events))
        .route("/api/tasks/:id/transfer", post(transfer_task))
        .route("/api/codex-sessions", get(list_codex_sessions))
        .route("/api/workers", get(list_workers).post(create_worker))
        .route("/api/workers/:id", get(get_worker).delete(delete_worker))
        .route("/api/workers/:id/events", get(worker_events))
        .route("/api/workers/:id/tasks", get(worker_tasks))
        .route("/api/workers/:id/send", post(send_worker_message))
        .route("/api/workers/:id/interrupt", post(interrupt_worker))
        .route("/api/workers/:id/model", post(set_worker_model))
        .route("/api/workers/:id/effort", post(set_worker_effort))
        .route("/api/workers/:id/open-cmd", post(open_worker_cmd))
        .route(
            "/api/workers/:id/resume-session",
            post(resume_worker_session),
        )
        .route("/api/workers/:id/assign-task", post(assign_task))
        .layer(CorsLayer::permissive())
        .with_state(state);

    let addr: SocketAddr = std::env::var("TASK_BOARD_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8788".to_string())
        .parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    eprintln!("task-board-backend listening on http://{addr}");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn health() -> Json<Health> {
    Json(Health {
        ok: true,
        service: "task-board-backend",
    })
}

async fn task_api() -> Json<serde_json::Value> {
    let base_url = task_api_base_url();
    Json(json!({
        "ok": true,
        "data": {
            "baseUrl": base_url,
            "statuses": ["草稿", "头脑风暴中", "待领取", "进行中", "review中", "计划待确认", "待合并", "已完成"],
            "rules": [
                "Worker 可以创建、更新、删除任务。",
                "Worker 不要把任务设为 已完成；该状态需要 userConfirmedCompleted=true，只给用户确认后使用。",
                "开发完成并自测后，把任务更新为 待合并。需要用户确认计划时，把任务更新为 计划待确认。",
                "对已有任务相关代码做 review 时，不要新建任务；把原任务更新为 review中，并在该任务记录 review 结果。"
            ],
            "endpoints": {
                "list": { "method": "GET", "url": format!("{base_url}/api/tasks") },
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
                    "status": "待合并"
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
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let task = state
        .tasks
        .get(id)?
        .ok_or_else(|| ApiError::not_found(format!("task {id} not found")))?;
    Ok(Json(json!({ "ok": true, "data": task })))
}

async fn update_task(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(mut input): Json<TaskPatch>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if let Some(Some(session_id)) = input.session_id.as_ref() {
        attach_worker_id_from_session(&state, &mut input.worker_id, Some(session_id))?;
    }
    let task = state
        .tasks
        .update(id, input)?
        .ok_or_else(|| ApiError::not_found(format!("task {id} not found")))?;
    state.workers.refresh_task_membership(id).await?;
    Ok(Json(json!({ "ok": true, "data": task })))
}

async fn delete_task(
    State(state): State<AppState>,
    Path(id): Path<i64>,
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
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if state.tasks.get(id)?.is_none() {
        return Err(ApiError::not_found(format!("task {id} not found")));
    }
    Ok(Json(json!({
        "ok": true,
        "data": state.tasks.worker_events(id)?,
    })))
}

async fn transfer_task(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(input): Json<TransferTaskRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let result = state.workers.transfer_task(id, input).await?;
    Ok(Json(json!({ "ok": true, "data": result })))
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
    Path(id): Path<String>,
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
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(json!({
        "ok": true,
        "data": { "deleted": state.workers.stop(&id).await? },
    })))
}

async fn worker_events(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(json!({
        "ok": true,
        "data": state.workers.events(&id).await.ok_or_else(|| ApiError::not_found(format!("worker {id} not found")))?,
    })))
}

async fn worker_tasks(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(json!({
        "ok": true,
        "data": state.workers.task_history(&id).await?,
    })))
}

async fn send_worker_message(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<SendWorkerMessage>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.workers.send(&id, input.text).await?;
    Ok(Json(json!({ "ok": true, "data": { "sent": true } })))
}

async fn interrupt_worker(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let worker = state.workers.interrupt(&id).await?;
    Ok(Json(json!({ "ok": true, "data": worker })))
}

async fn set_worker_model(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<SetWorkerModelRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let worker = state.workers.set_model(&id, input.model).await?;
    Ok(Json(json!({ "ok": true, "data": worker })))
}

async fn set_worker_effort(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<SetWorkerEffortRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let worker = state.workers.set_effort(&id, input.effort).await?;
    Ok(Json(json!({ "ok": true, "data": worker })))
}

async fn resume_worker_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ResumeWorkerSessionRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let worker = state.workers.resume_session(&id, input.session_id).await?;
    Ok(Json(json!({ "ok": true, "data": worker })))
}

async fn open_worker_cmd(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let result = state.workers.open_cmd(&id).await?;
    Ok(Json(json!({ "ok": true, "data": result })))
}

async fn assign_task(
    State(state): State<AppState>,
    Path(worker_id): Path<String>,
    Json(input): Json<AssignTaskRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if input.create_worktree {
        return Err(ApiError::bad_request(
            "createWorktree is reserved for the Rust worktree backend and no longer calls git_tools",
        ));
    }
    let result = state.workers.assign_task(&worker_id, input).await?;
    Ok(Json(json!({ "ok": true, "data": result })))
}

fn task_api_base_url() -> String {
    let addr = std::env::var("TASK_BOARD_ADDR").unwrap_or_else(|_| "127.0.0.1:8788".to_string());
    format!("http://{addr}")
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
