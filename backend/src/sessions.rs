use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexSessionSummary {
    pub session_id: String,
    pub cwd: String,
    pub path: String,
    pub modified_ms: u128,
}

pub fn list_codex_sessions(work_dir: Option<&Path>) -> Result<Vec<CodexSessionSummary>> {
    let root = codex_sessions_root();
    let mut sessions = Vec::new();
    if root.exists() {
        collect_sessions(&root, work_dir, &mut sessions)?;
    }
    sessions.sort_by(|a, b| b.modified_ms.cmp(&a.modified_ms));
    Ok(sessions)
}

fn collect_sessions(
    root: &Path,
    work_dir: Option<&Path>,
    sessions: &mut Vec<CodexSessionSummary>,
) -> Result<()> {
    for entry in fs::read_dir(root).with_context(|| format!("failed to read {}", root.display()))? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_sessions(&path, work_dir, sessions)?;
            continue;
        }
        if !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
        {
            continue;
        }
        let Some((session_id, cwd)) = read_session_meta(&path)? else {
            continue;
        };
        if let Some(work_dir) = work_dir {
            if normalize_path(&cwd) != normalize_path(work_dir) {
                continue;
            }
        }
        let modified_ms = path
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_millis())
            .unwrap_or_default();
        sessions.push(CodexSessionSummary {
            session_id,
            cwd: cwd.display().to_string(),
            path: path.display().to_string(),
            modified_ms,
        });
    }
    Ok(())
}

fn read_session_meta(path: &Path) -> Result<Option<(String, PathBuf)>> {
    let file = fs::File::open(path)?;
    let mut line = String::new();
    BufReader::new(file).read_line(&mut line)?;
    let record = match serde_json::from_str::<Value>(line.trim()) {
        Ok(Value::Object(record)) => record,
        _ => return Ok(None),
    };
    if record.get("type").and_then(Value::as_str) != Some("session_meta") {
        return Ok(None);
    }
    let Some(payload) = record.get("payload").and_then(Value::as_object) else {
        return Ok(None);
    };
    let Some(id) = payload.get("id").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(cwd) = payload.get("cwd").and_then(Value::as_str) else {
        return Ok(None);
    };
    Ok(Some((id.to_string(), PathBuf::from(cwd))))
}

fn codex_sessions_root() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".codex")
        .join("sessions")
}

fn normalize_path(path: &Path) -> String {
    path.display()
        .to_string()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}
