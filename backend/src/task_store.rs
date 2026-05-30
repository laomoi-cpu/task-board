use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{fmt, path::PathBuf, sync::Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum TaskStatus {
    #[serde(rename = "草稿")]
    Draft,
    #[serde(rename = "待领取")]
    Todo,
    #[serde(rename = "进行中")]
    InProgress,
    #[serde(rename = "待审核")]
    ReviewPending,
    #[serde(rename = "审核中")]
    ReviewInProgress,
    #[serde(rename = "计划待确认")]
    PlanReview,
    #[serde(rename = "待合并")]
    MergePending,
    #[serde(rename = "已合并")]
    Merged,
    #[serde(rename = "已完成")]
    Completed,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Draft => "草稿",
            TaskStatus::Todo => "待领取",
            TaskStatus::InProgress => "进行中",
            TaskStatus::ReviewPending => "待审核",
            TaskStatus::ReviewInProgress => "审核中",
            TaskStatus::PlanReview => "计划待确认",
            TaskStatus::MergePending => "待合并",
            TaskStatus::Merged => "已合并",
            TaskStatus::Completed => "已完成",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "草稿" => Ok(TaskStatus::Draft),
            "头脑风暴中" => Ok(TaskStatus::Draft),
            "待领取" => Ok(TaskStatus::Todo),
            "进行中" => Ok(TaskStatus::InProgress),
            "待审核" => Ok(TaskStatus::ReviewPending),
            "审核中" => Ok(TaskStatus::ReviewInProgress),
            "review中" => Ok(TaskStatus::ReviewInProgress),
            "计划待确认" => Ok(TaskStatus::PlanReview),
            "待合并" => Ok(TaskStatus::MergePending),
            "已合并" => Ok(TaskStatus::Merged),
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

impl<'de> Deserialize<'de> for TaskStatus {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        TaskStatus::parse(&value).map_err(serde::de::Error::custom)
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
    pub worker_id: Option<String>,
    pub session_id: Option<String>,
    pub work_dir: Option<String>,
    pub git_branch: Option<String>,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskWorkerEvent {
    pub id: i64,
    pub task_id: i64,
    pub event_type: String,
    pub from_worker_id: Option<String>,
    pub to_worker_id: Option<String>,
    pub from_session_id: Option<String>,
    pub to_session_id: Option<String>,
    pub from_work_dir: Option<String>,
    pub to_work_dir: Option<String>,
    pub note: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskCreate {
    pub brief: String,
    pub status: Option<TaskStatus>,
    pub detail: Option<String>,
    pub assignee: Option<String>,
    pub worker_id: Option<String>,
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
    pub worker_id: Option<Option<String>>,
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
                worker_id TEXT,
                session_id TEXT,
                work_dir TEXT,
                git_branch TEXT,
                start_time TEXT,
                end_time TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS task_worker_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                task_id INTEGER NOT NULL,
                event_type TEXT NOT NULL,
                from_worker_id TEXT,
                to_worker_id TEXT,
                from_session_id TEXT,
                to_session_id TEXT,
                from_work_dir TEXT,
                to_work_dir TEXT,
                note TEXT,
                created_at TEXT NOT NULL,
                FOREIGN KEY(task_id) REFERENCES tasks(id) ON DELETE CASCADE
            );
            "#,
        )?;
        ensure_task_column(&conn, "worker_id", "TEXT")?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn list(&self) -> Result<Vec<Task>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, brief, status, detail, assignee, worker_id, session_id, work_dir, git_branch,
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

    pub fn list_completed(&self, limit: usize, offset: usize) -> Result<(Vec<Task>, i64)> {
        let conn = self.conn.lock().unwrap();
        let total = conn.query_row(
            "SELECT COUNT(*) FROM tasks WHERE status = '已完成'",
            [],
            |row| row.get::<_, i64>(0),
        )?;
        let mut stmt = conn.prepare(
            r#"
            SELECT id, brief, status, detail, assignee, worker_id, session_id, work_dir, git_branch,
                   start_time, end_time, created_at, updated_at
            FROM tasks
            WHERE status = '已完成'
            ORDER BY COALESCE(end_time, updated_at) DESC, id DESC
            LIMIT ?1 OFFSET ?2
            "#,
        )?;
        let rows = stmt.query_map(params![limit as i64, offset as i64], task_from_row)?;
        let tasks = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(anyhow::Error::from)?;
        Ok((tasks, total))
    }

    pub fn create(&self, input: TaskCreate) -> Result<Task> {
        let brief = input.brief.trim();
        if brief.is_empty() {
            return Err(anyhow!("brief is required"));
        }
        let status = input.status.unwrap_or(TaskStatus::Todo);
        let now = now();
        let assignee = normalize_assignee(status, input.assignee);
        let start_time = matches!(
            status,
            TaskStatus::InProgress | TaskStatus::ReviewInProgress
        )
        .then(|| now.clone());
        let end_time = (status == TaskStatus::Completed).then(|| now.clone());

        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO tasks (
                brief, status, detail, assignee, worker_id, session_id, work_dir, git_branch,
                start_time, end_time, created_at, updated_at
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
            "#,
            params![
                brief,
                status.as_str(),
                input.detail,
                assignee,
                input.worker_id,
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
        let task = self
            .get_locked(&conn, id)?
            .ok_or_else(|| anyhow!("created task disappeared: {id}"))?;
        if task.worker_id.is_some() {
            insert_worker_event_locked(&conn, "create", None, &task, None)?;
        }
        Ok(task)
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
        if let Some(value) = input.worker_id {
            task.worker_id = value;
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
            SET brief = ?1, status = ?2, detail = ?3, assignee = ?4, worker_id = ?5,
                session_id = ?6, work_dir = ?7, git_branch = ?8, start_time = ?9,
                end_time = ?10, updated_at = ?11
            WHERE id = ?12
            "#,
            params![
                task.brief,
                task.status.as_str(),
                task.detail,
                task.assignee,
                task.worker_id,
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

    pub fn record_worker_event(
        &self,
        event_type: &str,
        old_task: Option<&Task>,
        new_task: &Task,
        note: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        insert_worker_event_locked(&conn, event_type, old_task, new_task, note)
    }

    pub fn worker_events(&self, task_id: i64) -> Result<Vec<TaskWorkerEvent>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, task_id, event_type, from_worker_id, to_worker_id, from_session_id,
                   to_session_id, from_work_dir, to_work_dir, note, created_at
            FROM task_worker_events
            WHERE task_id = ?1
            ORDER BY id ASC
            "#,
        )?;
        let rows = stmt.query_map([task_id], worker_event_from_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn active_task_ids_for_worker(&self, worker_id: &str) -> Result<Vec<i64>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id
            FROM tasks
            WHERE worker_id = ?1 AND status != '已完成'
            ORDER BY updated_at DESC, id DESC
            "#,
        )?;
        let rows = stmt.query_map([worker_id], |row| row.get(0))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn tasks_for_worker(&self, worker_id: &str) -> Result<Vec<Task>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, brief, status, detail, assignee, worker_id, session_id, work_dir, git_branch,
                   start_time, end_time, created_at, updated_at
            FROM tasks
            WHERE worker_id = ?1
            ORDER BY updated_at DESC, id DESC
            "#,
        )?;
        let rows = stmt.query_map([worker_id], task_from_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn attach_worker_by_session(&self, session_id: &str, worker_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            UPDATE tasks
            SET worker_id = ?1, updated_at = ?2
            WHERE session_id = ?3 AND worker_id IS NULL
            "#,
            params![worker_id, now(), session_id],
        )?;
        Ok(())
    }

    fn get_locked(&self, conn: &Connection, id: i64) -> Result<Option<Task>> {
        conn.query_row(
            r#"
            SELECT id, brief, status, detail, assignee, worker_id, session_id, work_dir, git_branch,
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
    if !matches!(
        task.status,
        TaskStatus::InProgress | TaskStatus::ReviewInProgress
    ) && matches!(next, TaskStatus::InProgress | TaskStatus::ReviewInProgress)
    {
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
    if status == TaskStatus::Draft {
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
        worker_id: row.get(5)?,
        session_id: row.get(6)?,
        work_dir: row.get(7)?,
        git_branch: row.get(8)?,
        start_time: row.get(9)?,
        end_time: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_current_status_values() {
        assert_eq!(
            TaskStatus::parse("待审核").unwrap(),
            TaskStatus::ReviewPending
        );
        assert_eq!(
            TaskStatus::parse("审核中").unwrap(),
            TaskStatus::ReviewInProgress
        );
        assert_eq!(
            TaskStatus::parse("待合并").unwrap(),
            TaskStatus::MergePending
        );
    }

    #[test]
    fn accepts_legacy_status_values() {
        assert_eq!(
            TaskStatus::parse("review中").unwrap(),
            TaskStatus::ReviewInProgress
        );
        assert_eq!(TaskStatus::parse("头脑风暴中").unwrap(), TaskStatus::Draft);

        let status: TaskStatus = serde_json::from_str("\"review中\"").unwrap();
        assert_eq!(status, TaskStatus::ReviewInProgress);
    }
}

fn worker_event_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskWorkerEvent> {
    Ok(TaskWorkerEvent {
        id: row.get(0)?,
        task_id: row.get(1)?,
        event_type: row.get(2)?,
        from_worker_id: row.get(3)?,
        to_worker_id: row.get(4)?,
        from_session_id: row.get(5)?,
        to_session_id: row.get(6)?,
        from_work_dir: row.get(7)?,
        to_work_dir: row.get(8)?,
        note: row.get(9)?,
        created_at: row.get(10)?,
    })
}

fn insert_worker_event_locked(
    conn: &Connection,
    event_type: &str,
    old_task: Option<&Task>,
    new_task: &Task,
    note: Option<&str>,
) -> Result<()> {
    conn.execute(
        r#"
        INSERT INTO task_worker_events (
            task_id, event_type, from_worker_id, to_worker_id, from_session_id, to_session_id,
            from_work_dir, to_work_dir, note, created_at
        )
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
        "#,
        params![
            new_task.id,
            event_type,
            old_task.and_then(|task| task.worker_id.as_deref()),
            new_task.worker_id.as_deref(),
            old_task.and_then(|task| task.session_id.as_deref()),
            new_task.session_id.as_deref(),
            old_task.and_then(|task| task.work_dir.as_deref()),
            new_task.work_dir.as_deref(),
            note,
            now(),
        ],
    )?;
    Ok(())
}

fn now() -> String {
    Utc::now().to_rfc3339()
}

fn ensure_task_column(conn: &Connection, name: &str, sql_type: &str) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(tasks)")?;
    let columns = stmt.query_map([], |row| row.get::<_, String>(1))?;
    for column in columns {
        if column? == name {
            return Ok(());
        }
    }
    conn.execute(
        &format!("ALTER TABLE tasks ADD COLUMN {name} {sql_type}"),
        [],
    )?;
    Ok(())
}
