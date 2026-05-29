use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Mutex};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedWorker {
    pub id: String,
    pub name: String,
    pub work_dir: String,
    pub session_id: Option<String>,
    pub session_path: Option<String>,
    pub model: String,
    pub effort: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerTaskLink {
    pub worker_id: String,
    pub task_id: i64,
    pub session_id: Option<String>,
    pub created_at: String,
}

pub struct WorkerStore {
    conn: Mutex<Connection>,
}

impl WorkerStore {
    pub fn open(path: PathBuf) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS workers (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                work_dir TEXT NOT NULL,
                session_id TEXT,
                session_path TEXT,
                model TEXT NOT NULL DEFAULT 'gpt-5.5',
                effort TEXT NOT NULL DEFAULT 'high',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS worker_sessions (
                session_id TEXT PRIMARY KEY,
                worker_id TEXT NOT NULL,
                created_at TEXT NOT NULL,
                FOREIGN KEY(worker_id) REFERENCES workers(id) ON DELETE CASCADE
            );
            CREATE TABLE IF NOT EXISTS worker_tasks (
                worker_id TEXT NOT NULL,
                task_id INTEGER NOT NULL,
                session_id TEXT,
                created_at TEXT NOT NULL,
                PRIMARY KEY(worker_id, task_id),
                FOREIGN KEY(worker_id) REFERENCES workers(id) ON DELETE CASCADE
            );
            "#,
        )?;
        ensure_column(&conn, "workers", "model", "TEXT NOT NULL DEFAULT 'gpt-5.5'")?;
        ensure_column(&conn, "workers", "session_path", "TEXT")?;
        ensure_column(&conn, "workers", "effort", "TEXT NOT NULL DEFAULT 'high'")?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn list(&self) -> Result<Vec<PersistedWorker>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, name, work_dir, session_id, session_path, model, effort
            FROM workers
            ORDER BY updated_at DESC, created_at DESC
            "#,
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(PersistedWorker {
                id: row.get(0)?,
                name: row.get(1)?,
                work_dir: row.get(2)?,
                session_id: row.get(3)?,
                session_path: row.get(4)?,
                model: row.get(5)?,
                effort: normalize_effort(&row.get::<_, String>(6)?),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn get(&self, id: &str) -> Result<Option<PersistedWorker>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, name, work_dir, session_id, session_path, model, effort
            FROM workers
            WHERE id = ?1
            "#,
        )?;
        let mut rows = stmt.query([id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(PersistedWorker {
                id: row.get(0)?,
                name: row.get(1)?,
                work_dir: row.get(2)?,
                session_id: row.get(3)?,
                session_path: row.get(4)?,
                model: normalize_model(&row.get::<_, String>(5)?),
                effort: normalize_effort(&row.get::<_, String>(6)?),
            }))
        } else {
            Ok(None)
        }
    }

    pub fn upsert(&self, worker: &PersistedWorker) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO workers (id, name, work_dir, session_id, session_path, model, effort, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                work_dir = excluded.work_dir,
                session_id = excluded.session_id,
                session_path = excluded.session_path,
                model = excluded.model,
                effort = excluded.effort,
                updated_at = excluded.updated_at
            "#,
            params![
                worker.id,
                worker.name,
                worker.work_dir,
                worker.session_id,
                worker.session_path,
                normalize_model(&worker.model),
                normalize_effort(&worker.effort),
                now
            ],
        )?;
        if let Some(session_id) = worker.session_id.as_deref() {
            conn.execute(
                r#"
                INSERT OR IGNORE INTO worker_sessions (session_id, worker_id, created_at)
                VALUES (?1, ?2, ?3)
                "#,
                params![session_id, worker.id, now],
            )?;
        }
        Ok(())
    }

    pub fn worker_for_session(&self, session_id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT worker_id
            FROM worker_sessions
            WHERE session_id = ?1
            "#,
        )?;
        let mut rows = stmt.query([session_id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(row.get(0)?))
        } else {
            Ok(None)
        }
    }

    pub fn record_worker_task(
        &self,
        worker_id: &str,
        task_id: i64,
        session_id: Option<&str>,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO worker_tasks (worker_id, task_id, session_id, created_at)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(worker_id, task_id) DO UPDATE SET
                session_id = COALESCE(excluded.session_id, worker_tasks.session_id)
            "#,
            params![worker_id, task_id, session_id, now],
        )?;
        Ok(())
    }

    pub fn list_worker_tasks(&self, worker_id: &str) -> Result<Vec<WorkerTaskLink>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT worker_id, task_id, session_id, created_at
            FROM worker_tasks
            WHERE worker_id = ?1
            ORDER BY created_at DESC, task_id DESC
            "#,
        )?;
        let rows = stmt.query_map([worker_id], |row| {
            Ok(WorkerTaskLink {
                worker_id: row.get(0)?,
                task_id: row.get(1)?,
                session_id: row.get(2)?,
                created_at: row.get(3)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn delete(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM worker_sessions WHERE worker_id = ?1", [id])?;
        conn.execute("DELETE FROM worker_tasks WHERE worker_id = ?1", [id])?;
        Ok(conn.execute("DELETE FROM workers WHERE id = ?1", [id])? > 0)
    }
}

fn normalize_model(model: &str) -> String {
    let model = model.trim();
    if model.is_empty() {
        "gpt-5.5".to_string()
    } else {
        model.to_string()
    }
}

fn normalize_effort(effort: &str) -> String {
    match effort.trim() {
        "medium" | "high" | "xhigh" => effort.trim().to_string(),
        _ => "high".to_string(),
    }
}

fn ensure_column(conn: &Connection, table: &str, name: &str, sql_type: &str) -> Result<()> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let columns = stmt.query_map([], |row| row.get::<_, String>(1))?;
    for column in columns {
        if column? == name {
            return Ok(());
        }
    }
    conn.execute(
        &format!("ALTER TABLE {table} ADD COLUMN {name} {sql_type}"),
        [],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_workers() {
        let path =
            std::env::temp_dir().join(format!("task-board-workers-{}.db", uuid::Uuid::new_v4()));
        let store = WorkerStore::open(path.clone()).expect("store should open");
        store
            .upsert(&PersistedWorker {
                id: "w1".to_string(),
                name: "worker".to_string(),
                work_dir: "C:\\projects\\mgame".to_string(),
                session_id: Some("s1".to_string()),
                session_path: Some("C:\\sessions\\s1.jsonl".to_string()),
                model: "gpt-5.5".to_string(),
                effort: "high".to_string(),
            })
            .expect("worker should save");

        let workers = store.list().expect("workers should list");
        assert_eq!(workers.len(), 1);
        assert_eq!(workers[0].session_id.as_deref(), Some("s1"));
        assert_eq!(
            workers[0].session_path.as_deref(),
            Some("C:\\sessions\\s1.jsonl")
        );
        assert_eq!(workers[0].model, "gpt-5.5");
        assert_eq!(workers[0].effort, "high");
        assert_eq!(
            store
                .worker_for_session("s1")
                .expect("session owner should load")
                .as_deref(),
            Some("w1")
        );
        store
            .record_worker_task("w1", 7, Some("s1"))
            .expect("task link should save");
        let links = store
            .list_worker_tasks("w1")
            .expect("task links should list");
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].task_id, 7);
        assert_eq!(links[0].session_id.as_deref(), Some("s1"));

        store
            .upsert(&PersistedWorker {
                id: "w2".to_string(),
                name: "worker 2".to_string(),
                work_dir: "C:\\projects\\mgame2".to_string(),
                session_id: Some("s1".to_string()),
                session_path: None,
                model: "gpt-5.1".to_string(),
                effort: "xhigh".to_string(),
            })
            .expect("second worker should save");
        assert_eq!(
            store
                .worker_for_session("s1")
                .expect("first session owner should remain")
                .as_deref(),
            Some("w1")
        );

        assert!(store.delete("w1").expect("worker should delete"));
        assert!(store
            .worker_for_session("s1")
            .expect("session owner should be deleted")
            .is_none());
        assert!(store.delete("w2").expect("second worker should delete"));
        assert!(store.list().expect("workers should list").is_empty());
        let _ = std::fs::remove_file(path);
    }
}
