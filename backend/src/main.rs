mod codex;
mod sessions;
mod task_store;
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
use workers::{AssignTaskRequest, CreateWorkerRequest, SendWorkerMessage, WorkerManager};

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

    let state = AppState {
        tasks: Arc::new(TaskStore::open(data_dir.join("task_board.db"))?),
        workers: WorkerManager::new(),
    };

    let app = Router::new()
        .route("/api/health", get(health))
        .route("/api/tasks", get(list_tasks).post(create_task))
        .route(
            "/api/tasks/:id",
            get(get_task).patch(update_task).delete(delete_task),
        )
        .route("/api/codex-sessions", get(list_codex_sessions))
        .route("/api/workers", get(list_workers).post(create_worker))
        .route("/api/workers/:id", get(get_worker).delete(delete_worker))
        .route("/api/workers/:id/events", get(worker_events))
        .route("/api/workers/:id/send", post(send_worker_message))
        .route("/api/workers/:id/open-cmd", post(open_worker_cmd))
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

async fn list_tasks(State(state): State<AppState>) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(json!({
        "ok": true,
        "data": state.tasks.list()?,
    })))
}

async fn create_task(
    State(state): State<AppState>,
    Json(input): Json<TaskCreate>,
) -> Result<Json<serde_json::Value>, ApiError> {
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
    Json(input): Json<TaskPatch>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let task = state
        .tasks
        .update(id, input)?
        .ok_or_else(|| ApiError::not_found(format!("task {id} not found")))?;
    Ok(Json(json!({ "ok": true, "data": task })))
}

async fn delete_task(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(json!({
        "ok": true,
        "data": { "deleted": state.tasks.delete(id)? },
    })))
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

async fn send_worker_message(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<SendWorkerMessage>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.workers.send(&id, input.text).await?;
    Ok(Json(json!({ "ok": true, "data": { "sent": true } })))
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
    let result = state
        .workers
        .assign_task(&worker_id, input, &state.tasks)
        .await?;
    Ok(Json(json!({ "ok": true, "data": result })))
}
