use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{fmt, path::PathBuf, sync::Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskStatus {
    #[serde(rename = "头脑风暴中")]
    Brainstorming,
    #[serde(rename = "待领取")]
    Todo,
    #[serde(rename = "进行中")]
    InProgress,
    #[serde(rename = "计划待确认")]
    PlanReview,
    #[serde(rename = "待合并")]
    Review,
    #[serde(rename = "已完成")]
    Completed,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Brainstorming => "头脑风暴中",
            TaskStatus::Todo => "待领取",
            TaskStatus::InProgress => "进行中",
            TaskStatus::PlanReview => "计划待确认",
            TaskStatus::Review => "待合并",
            TaskStatus::Completed => "已完成",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "头脑风暴中" => Ok(TaskStatus::Brainstorming),
            "待领取" => Ok(TaskStatus::Todo),
            "进行中" => Ok(TaskStatus::InProgress),
            "计划待确认" => Ok(TaskStatus::PlanReview),
            "待合并" => Ok(TaskStatus::Review),
            "已完成" => Ok(TaskStatus::Completed),
            other => Err(anyhow!("invalid task status: {other}")),
        }
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: i64,
    pub brief: String,
    pub status: TaskStatus,
    pub detail: Option<String>,
    pub assignee: Option<String>,
    pub session_id: Option<String>,
    pub work_dir: Option<String>,
    pub git_branch: Option<String>,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskCreate {
    pub brief: String,
    pub status: Option<TaskStatus>,
    pub detail: Option<String>,
    pub assignee: Option<String>,
    pub session_id: Option<String>,
    pub work_dir: Option<String>,
    pub git_branch: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskPatch {
    pub brief: Option<String>,
    pub status: Option<TaskStatus>,
    pub detail: Option<Option<String>>,
    pub assignee: Option<Option<String>>,
    pub session_id: Option<Option<String>>,
    pub work_dir: Option<Option<String>>,
    pub git_branch: Option<Option<String>>,
    #[serde(default)]
    pub user_confirmed_completed: bool,
}

pub struct TaskStore {
    conn: Mutex<Connection>,
}

impl TaskStore {
    pub fn open(path: PathBuf) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS tasks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                brief TEXT NOT NULL,
                status TEXT NOT NULL,
                detail TEXT,
                assignee TEXT,
                session_id TEXT,
                work_dir TEXT,
                git_branch TEXT,
                start_time TEXT,
                end_time TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            "#,
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn list(&self) -> Result<Vec<Task>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, brief, status, detail, assignee, session_id, work_dir, git_branch,
                   start_time, end_time, created_at, updated_at
            FROM tasks
            WHERE status != '已完成'
            ORDER BY updated_at DESC, id DESC
            "#,
        )?;
        let rows = stmt.query_map([], task_from_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn create(&self, input: TaskCreate) -> Result<Task> {
        let brief = input.brief.trim();
        if brief.is_empty() {
            return Err(anyhow!("brief is required"));
        }
        let status = input.status.unwrap_or(TaskStatus::Todo);
        let now = now();
        let assignee = normalize_assignee(status, input.assignee);
        let start_time = (status == TaskStatus::InProgress).then(|| now.clone());
        let end_time = (status == TaskStatus::Completed).then(|| now.clone());

        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO tasks (
                brief, status, detail, assignee, session_id, work_dir, git_branch,
                start_time, end_time, created_at, updated_at
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
            "#,
            params![
                brief,
                status.as_str(),
                input.detail,
                assignee,
                input.session_id,
                input.work_dir,
                input.git_branch,
                start_time,
                end_time,
                now,
                now,
            ],
        )?;
        let id = conn.last_insert_rowid();
        self.get_locked(&conn, id)?
            .ok_or_else(|| anyhow!("created task disappeared: {id}"))
    }

    pub fn update(&self, id: i64, input: TaskPatch) -> Result<Option<Task>> {
        let conn = self.conn.lock().unwrap();
        let Some(mut task) = self.get_locked(&conn, id)? else {
            return Ok(None);
        };

        if let Some(brief) = input.brief {
            let brief = brief.trim();
            if brief.is_empty() {
                return Err(anyhow!("brief cannot be empty"));
            }
            task.brief = brief.to_string();
        }
        if let Some(status) = input.status {
            if status == TaskStatus::Completed && !input.user_confirmed_completed {
                return Err(anyhow!(
                    "setting 已完成 requires userConfirmedCompleted=true"
                ));
            }
            apply_status_transition(&mut task, status);
        }
        if let Some(value) = input.detail {
            task.detail = value;
        }
        if let Some(value) = input.assignee {
            task.assignee = normalize_assignee(task.status, value);
        } else {
            task.assignee = normalize_assignee(task.status, task.assignee);
        }
        if let Some(value) = input.session_id {
            task.session_id = value;
        }
        if let Some(value) = input.work_dir {
            task.work_dir = value;
        }
        if let Some(value) = input.git_branch {
            task.git_branch = value;
        }
        task.updated_at = now();

        conn.execute(
            r#"
            UPDATE tasks
            SET brief = ?1, status = ?2, detail = ?3, assignee = ?4, session_id = ?5,
                work_dir = ?6, git_branch = ?7, start_time = ?8, end_time = ?9, updated_at = ?10
            WHERE id = ?11
            "#,
            params![
                task.brief,
                task.status.as_str(),
                task.detail,
                task.assignee,
                task.session_id,
                task.work_dir,
                task.git_branch,
                task.start_time,
                task.end_time,
                task.updated_at,
                id,
            ],
        )?;
        self.get_locked(&conn, id)
    }

    pub fn delete(&self, id: i64) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute("DELETE FROM tasks WHERE id = ?1", [id])? > 0)
    }

    pub fn get(&self, id: i64) -> Result<Option<Task>> {
        let conn = self.conn.lock().unwrap();
        self.get_locked(&conn, id)
    }

    fn get_locked(&self, conn: &Connection, id: i64) -> Result<Option<Task>> {
        conn.query_row(
            r#"
            SELECT id, brief, status, detail, assignee, session_id, work_dir, git_branch,
                   start_time, end_time, created_at, updated_at
            FROM tasks
            WHERE id = ?1
            "#,
            [id],
            task_from_row,
        )
        .optional()
        .map_err(Into::into)
    }
}

fn apply_status_transition(task: &mut Task, next: TaskStatus) {
    let now = now();
    if task.status != TaskStatus::InProgress && next == TaskStatus::InProgress {
        task.start_time = Some(now.clone());
    }
    if next == TaskStatus::Completed {
        task.end_time = Some(now.clone());
    } else if task.status == TaskStatus::Completed {
        task.end_time = None;
    }
    task.status = next;
}

fn normalize_assignee(status: TaskStatus, assignee: Option<String>) -> Option<String> {
    if status == TaskStatus::Brainstorming {
        None
    } else {
        assignee.filter(|value| !value.trim().is_empty())
    }
}

fn task_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    let status: String = row.get(2)?;
    Ok(Task {
        id: row.get(0)?,
        brief: row.get(1)?,
        status: TaskStatus::parse(&status).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    err.to_string(),
                )),
            )
        })?,
        detail: row.get(3)?,
        assignee: row.get(4)?,
        session_id: row.get(5)?,
        work_dir: row.get(6)?,
        git_branch: row.get(7)?,
        start_time: row.get(8)?,
        end_time: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
}

fn now() -> String {
    Utc::now().to_rfc3339()
}
